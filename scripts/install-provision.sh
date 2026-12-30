#!/usr/bin/env bash
# MPX Provision 管理面板：一键安装、更新、备份和卸载。
#   bash install-provision.sh                       打开菜单
#   bash install-provision.sh install               安装，会问几个问题
#       --domain 域名      用这个域名，自动申请 HTTPS 证书（需要空闲的 80 和 443 端口）
#       --port 端口        不用域名，用 http://IP:端口
#       --proxy 端口       前面已经有 Nginx / Caddy：只在本机监听这个端口
#   bash install-provision.sh info                  查看地址和状态
#   bash install-provision.sh access                换域名、端口或 HTTPS 方式，选项和安装时相同
#   bash install-provision.sh password [账号]       重置管理员密码
#   bash install-provision.sh backup [文件]         备份
#   bash install-provision.sh restore 文件          恢复备份
#   bash install-provision.sh update                更新到最新版
#   bash install-provision.sh uninstall             卸载
#
set -euo pipefail

SHA256_amd64=@@SHA256_amd64@@
SHA256_arm64=@@SHA256_arm64@@
NAME=mpx-provision SCRIPT=install-provision.sh SERVICE=mpx-provision.service
BIN=/usr/local/bin/mpx-provision
UNIT=/etc/systemd/system/mpx-provision.service
SETTINGS=/etc/mpx-provision.conf
DATA=/var/lib/mpx-provision
OWNER=mpx-provision
@@COMMON@@

as_owner() { runuser -u "$OWNER" -- "$@"; }

write_unit() {
    cat >"$UNIT" <<'U'
[Unit]
Description=MPX Provision
Wants=network-online.target
After=network-online.target

[Service]
EnvironmentFile=/etc/mpx-provision.conf
ExecStart=/usr/local/bin/mpx-provision serve --data /var/lib/mpx-provision $OPTIONS
User=mpx-provision
Group=mpx-provision
StateDirectory=mpx-provision
StateDirectoryMode=0700
UMask=0077
AmbientCapabilities=CAP_NET_BIND_SERVICE
CapabilityBoundingSet=CAP_NET_BIND_SERVICE
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
RestrictRealtime=yes
LockPersonality=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
LimitNOFILE=65536
Restart=always
RestartSec=3
SyslogIdentifier=mpx-provision

[Install]
WantedBy=multi-user.target
U
    chmod 644 "$UNIT"
    systemctl daemon-reload
}

setting() { sed -n "s/^$1=\"\{0,1\}\([^\"]*\)\"\{0,1\}$/\1/p" "$SETTINGS" 2>/dev/null; }
valid_port() { [[ $1 =~ ^[1-9][0-9]{1,4}$ ]] && (($1 <= 65535)); }
valid_domain() { [[ $1 =~ ^([A-Za-z0-9]([A-Za-z0-9-]*[A-Za-z0-9])?\.)+[A-Za-z]{2,}$ ]]; }

# 端口被面板以外的程序占用。修改访问方式时，面板自己正在用它的端口。
taken() { command -v ss >/dev/null && ss -Hltnp "sport = :$1" | grep -v '"mpx-provision"' | grep -q .; }

choose() {
    if [[ -z $DOMAIN$PORT$PROXY ]]; then
        say "怎样访问面板？"
        say "  1  有域名，自动申请 HTTPS 证书（推荐）。先把域名解析到这台服务器"
        say "  2  前面已经有 Nginx、Caddy 或宝塔，由它负责 HTTPS"
        say "  3  没有域名，先用 http://IP:端口 试试"
        while true; do
            case $(ask "请输入数字" 1) in
                1) while DOMAIN=$(ask "域名" ""); do valid_domain "$DOMAIN" && break; warn "域名不对，例如 panel.example.com"; done; break ;;
                2) PROXY=$(ask "只在本机监听的端口" 8080); break ;;
                3) PORT=$(ask "端口" 8080); break ;;
                *) warn "没有这个选项。" ;;
            esac
        done
    fi
    if [[ -n $DOMAIN ]]; then
        valid_domain "$DOMAIN" || die "域名不对：$DOMAIN"
        ! taken 80 && ! taken 443 || die "80 或 443 端口已被其他程序占用。已经有网站的服务器请选「前面已经有 Nginx」。"
        MODE=domain URL=https://$DOMAIN OPTIONS="--domain $DOMAIN" OPEN=(80 443) LOCAL=https://$DOMAIN
    else
        local port=${PROXY:-$PORT}
        valid_port "$port" || die "端口不对：$port"
        ! taken "$port" || die "端口 $port 已被其他程序占用，请换一个。"
        if [[ -n $PROXY ]]; then
            MODE=proxy URL="你在 Nginx / Caddy 里设置的网址" OPTIONS="--listen 127.0.0.1:$port --trust-proxy" OPEN=()
        else
            MODE=port URL=http://$(public_address):$port OPTIONS="--listen 0.0.0.0:$port" OPEN=("$port")
        fi
    fi
}

wait_running() {
    local try listen
    listen=$(setting OPTIONS)
    for try in $(seq 20); do
        if [[ $listen == --domain* ]]; then port_busy 443 && return 0
        else (exec 3<>"/dev/tcp/127.0.0.1/$(sed 's/.*:\([0-9]*\).*/\1/' <<<"$listen")") 2>/dev/null && return 0; fi
        sleep 0.5
    done
    return 1
}

write_settings() { printf 'OPTIONS="%s"\nMODE="%s"\nURL="%s"\n' "$OPTIONS" "$MODE" "$URL" >"$SETTINGS"; }

do_install() {
    installed && { say "已经装好了。"; do_info; return; }
    [[ ! -e $BIN && ! -e $UNIT ]] || die "$BIN 或 $UNIT 已经存在，但不是用这个脚本装的，没有改动。"
    choose
    get_program
    if ! id "$OWNER" >/dev/null 2>&1; then
        useradd --system --no-create-home --home-dir "$DATA" --shell /usr/sbin/nologin "$OWNER"
    fi
    install -d -m 700 -o "$OWNER" -g "$OWNER" "$DATA"
    install -m 755 "$WORK/program" "$BIN"
    write_settings
    write_unit
    local login=""
    if [[ -f $DATA/provision.db ]]; then
        say "找到上次保留的数据，继续使用。"
        chown -R "$OWNER:$OWNER" "$DATA"
    else
        login=$(as_owner "$BIN" admin --data "$DATA" admin) || die "数据库没有建好。"
    fi
    if ! systemctl enable --now "$SERVICE" >/dev/null 2>&1 || ! wait_running; then
        journalctl -u "$SERVICE" -n 10 -o cat --no-pager 2>/dev/null || true
        remove_files
        die "没有正常启动，已撤销安装。数据保留在 $DATA。"
    fi
    ((${#OPEN[@]} == 0)) || open_firewall "${OPEN[@]}"
    say
    good "安装完成，已经在运行，重启服务器后会自动启动。"
    do_info
    if [[ -n $login ]]; then
        say
        good "管理员账号：$(sed -n 's/^account=//p' <<<"$login")"
        good "管理员密码：$(sed -n 's/^password=//p' <<<"$login")"
        warn "密码只显示这一次，请现在保存，登录后可以在用户页面修改。"
    fi
}

do_info() {
    installed || die "还没有安装。"
    local url
    url=$(setting URL)
    say
    say "──────────────── MPX Provision ────────────────"
    systemctl is-active --quiet "$SERVICE" && say "状态：运行中" || warn "状态：没有运行。在菜单里选「重启」，或查看日志。"
    say "用户网页：$url/"
    say "管理后台：$url/admin/"
    say "───────────────────────────────────────────────"
    case $(setting MODE) in
        domain) say "第一次打开时会申请证书，要等几秒。打不开时，请检查域名解析，和安全组里的 80、443 端口。" ;;
        proxy) say "让 Nginx / Caddy 把请求转到 http://$(setting OPTIONS | sed 's/--listen \([^ ]*\).*/\1/')，并传递 Host、X-Forwarded-For 和 X-Forwarded-Proto。" ;;
        port) warn "没有 HTTPS，密码和密钥会明文传输，只适合试用。正式使用请在菜单里选「修改访问方式」，换成域名。" ;;
    esac
}

change_access() {
    installed || die "还没有安装。"
    say "现在的地址：$(setting URL)"
    choose
    [[ $OPTIONS != "$(setting OPTIONS)" ]] || { say "和现在一样，没有改动。"; return; }
    warn "改了以后，旧地址就不能用了："
    warn "  · 每台出口服务器都要换同步地址，换好之前继续使用最后一次的配置。"
    warn "  · 用户要在客户端里换成新的订阅链接，换好之前也继续使用最后一次的配置。"
    agree "确定修改？" || { say "已取消。"; return; }
    cp -p "$SETTINGS" "$SETTINGS.previous"
    write_settings
    if ! systemctl restart "$SERVICE" || ! wait_running; then
        journalctl -u "$SERVICE" -n 10 -o cat --no-pager 2>/dev/null || true
        mv -f "$SETTINGS.previous" "$SETTINGS"
        systemctl restart "$SERVICE" || true
        die "没有正常启动，已换回原来的访问方式。"
    fi
    rm -f "$SETTINGS.previous"
    ((${#OPEN[@]} == 0)) || open_firewall "${OPEN[@]}"
    good "已修改。"
    do_info
    say "接下来："
    say "  1. 用新地址打开后台，在「隧道」页面复制新的同步地址。"
    say "  2. 在每台出口服务器上运行 bash install-exit.sh，选「换同步地址」。"
    say "  3. 让用户重新复制订阅链接，在客户端的「设置」里更换。"
}

reset_password() {
    installed || die "还没有安装。"
    local name=${NAME_ARG:-} out
    [[ -n $name ]] || name=$(ask "管理员账号" admin)
    out=$(as_owner "$BIN" admin --data "$DATA" "$name") || die "没有重置。"
    good "管理员账号：$(sed -n 's/^account=//p' <<<"$out")"
    good "新密码：$(sed -n 's/^password=//p' <<<"$out")"
}

do_backup() {
    installed || die "还没有安装。"
    local file=${NAME_ARG:-$PWD/mpx-provision-$(date +%Y%m%d-%H%M%S).db}
    [[ ! -e $file ]] || die "$file 已经存在。"
    rm -f "$DATA/backup.tmp"
    as_owner "$BIN" backup --data "$DATA" "$DATA/backup.tmp"
    install -m 600 "$DATA/backup.tmp" "$file"
    rm -f "$DATA/backup.tmp"
    good "已备份到 $file"
    warn "备份里有所有用户的密钥，请妥善保管。"
}

do_restore() {
    installed || die "还没有安装。请先安装，再恢复。"
    local file=${NAME_ARG:-}
    [[ -n $file ]] || file=$(ask "备份文件" "")
    [[ -f $file && $(head -c 15 "$file") == "SQLite format 3" ]] || die "这不是备份文件：$file"
    agree "现在的数据会换成备份里的。" || { say "已取消。"; return; }
    systemctl stop "$SERVICE"
    local kept
    kept=$DATA/before-restore-$(date +%Y%m%d-%H%M%S).db
    as_owner "$BIN" backup --data "$DATA" "$kept"
    rm -f "$DATA"/provision.db-wal "$DATA"/provision.db-shm
    install -m 600 -o "$OWNER" -g "$OWNER" "$file" "$DATA/provision.db"
    systemctl start "$SERVICE"
    wait_running || die "没有正常启动，请查看日志。原来的数据在 $kept"
    good "已恢复。原来的数据在 $kept"
}

before_update() {
    local file
    file=$DATA/before-$VERSION.db
    rm -f "$file"
    as_owner "$BIN" backup --data "$DATA" "$file" && say "更新前的数据已备份到 $file"
}

remove_files() {
    systemctl disable --now "$SERVICE" >/dev/null 2>&1 || true
    rm -f "$UNIT" "$BIN" "$BIN.previous" "$SETTINGS"
    systemctl daemon-reload
}

do_uninstall() {
    installed || die "还没有安装。"
    agree "确定卸载？面板会停止，但出口和已连接的设备仍会用最后一次的配置。" || { say "已取消。"; return; }
    if [[ -n $PURGE || -z $YES && $(ask "同时删除所有用户和配置？输入 yes 删除，回车保留" no) == yes ]]; then PURGE=1; fi
    remove_files
    if [[ -n $PURGE ]]; then
        rm -rf "$DATA"
        userdel "$OWNER" 2>/dev/null || true
        good "已卸载，数据也已删除。"
    else
        good "已卸载，数据保留在 $DATA，再次安装会继续使用。"
    fi
}

menu() {
    local state choice
    while true; do
        state="未安装"
        if installed; then state="已停止"; systemctl is-active --quiet "$SERVICE" && state="运行中"; fi
        say
        say "MPX Provision 管理面板 $VERSION   当前：$state"
        say "  1  安装"
        say "  2  查看地址和状态"
        say "  3  修改访问方式（域名、端口）"
        say "  4  重启"
        say "  5  查看日志"
        say "  6  重置管理员密码"
        say "  7  备份"
        say "  8  恢复备份"
        say "  9  更新"
        say "  10 卸载"
        say "  0  退出"
        choice=$(ask "请输入数字" "$(installed && echo 2 || echo 1)") || return 0
        NAME_ARG=
        case $choice in
            1) (do_install) || true ;;
            2) (do_info) || true ;;
            3) (change_access) || true ;;
            4) systemctl restart "$SERVICE" && good "已重启。" || true ;;
            5) journalctl -u "$SERVICE" -n 40 --no-pager || true ;;
            6) (reset_password) || true ;;
            7) (do_backup) || true ;;
            8) (do_restore) || true ;;
            9) (do_update) || true; exec bash "$SELF" ;;
            10) (do_uninstall) || true ;;
            0) return ;;
            *) warn "没有这个选项。" ;;
        esac
    done
}
extra() {
    case $1 in
        access) change_access ;;
        password) reset_password ;;
        backup) do_backup ;;
        restore) do_restore ;;
        *) die "不认识的命令：$1" ;;
    esac
}

COMMAND=menu DOMAIN= PORT= PROXY= YES= PURGE= NAME_ARG= ARGS=("$@")
if [[ $# -gt 0 && $1 != -* ]]; then COMMAND=$1; shift; fi
if [[ $# -gt 0 && $1 != -* ]]; then NAME_ARG=$1; shift; fi
while (($#)); do
    case $1 in
        --domain) DOMAIN=${2:-}; [[ -n $DOMAIN ]] || die "--domain 后面要写域名。"; shift 2 ;;
        --port) PORT=${2:-}; [[ -n $PORT ]] || die "--port 后面要写端口。"; shift 2 ;;
        --proxy) PROXY=${2:-}; [[ -n $PROXY ]] || die "--proxy 后面要写端口。"; shift 2 ;;
        --yes) YES=1; shift ;;
        --purge) PURGE=1; shift ;;
        -h | --help) COMMAND=help; shift ;;
        *) die "不认识的参数：$1" ;;
    esac
done
main
