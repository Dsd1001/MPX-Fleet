#!/usr/bin/env bash
# MPX Fleet 隧道出口：一键安装、更新和卸载。MPX Provision 和 Xboard 都用它。
#   bash install-exit.sh                        打开菜单
#   bash install-exit.sh install --sync 地址    安装，地址在后台的隧道页面复制
#   bash install-exit.sh info                   查看状态
#   bash install-exit.sh sync --sync 地址       换成新的同步地址
#   bash install-exit.sh update                 更新到最新版
#   bash install-exit.sh uninstall              卸载
#
set -euo pipefail

SHA256_amd64=@@SHA256_amd64@@
SHA256_arm64=@@SHA256_arm64@@
NAME=mpx-exit SCRIPT=install-exit.sh SERVICE=mpx-exit.service
BIN=/usr/local/bin/mpx-exit
UNIT=/etc/systemd/system/mpx-exit.service
CONFIG=/etc/mpx-exit/config.json
@@COMMON@@

write_unit() {
    cat >"$UNIT" <<'U'
[Unit]
Description=MPX Fleet tunnel exit
Wants=network-online.target
After=network-online.target

[Service]
Type=notify
NotifyAccess=main
TimeoutStartSec=45
ExecStart=/usr/local/bin/mpx-exit run --status /run/mpx-exit/status.json
# systemd opens the file as root; the service itself cannot read it.
StandardInput=file:/etc/mpx-exit/config.json
StandardOutput=journal
DynamicUser=yes
StateDirectory=mpx-exit
StateDirectoryMode=0700
RuntimeDirectory=mpx-exit
RuntimeDirectoryMode=0700
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
RestrictRealtime=yes
LockPersonality=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
CapabilityBoundingSet=
AmbientCapabilities=
LimitNOFILE=65536
TasksMax=4096
MemoryMax=2G
Restart=always
RestartSec=3
TimeoutStopSec=15
SyslogIdentifier=mpx-exit

[Install]
WantedBy=multi-user.target
U
    chmod 644 "$UNIT"
    systemctl daemon-reload
}
before_update() { :; }

# 问同步地址并试一次，得到 $WORK/config.json 和 $PORT
get_sync() {
    make_work
    umask 077
    local answer
    while true; do
        if [[ -z $SYNC ]]; then
            say "同步地址：在后台的「隧道」页面复制，MPX Provision 和 Xboard 都可以。"
            SYNC=$(ask "粘贴同步地址" "")
        fi
        if [[ $SYNC =~ ^https?://[A-Za-z0-9.:_-]+/[A-Za-z0-9/_.-]+#[0-9a-f]{32,}$ ]]; then
            printf '{"sync":"%s"}\n' "$SYNC" >"$WORK/config.json"
            if answer=$("$1" check <"$WORK/config.json" 2>&1); then break; fi
            warn "$answer"
        else
            warn "这不是同步地址，它的样子是 https://面板地址/…#一串字符，# 后面的部分也要复制"
        fi
        [[ -z $GIVEN ]] || die "没有安装。"
        SYNC=
    done
    PORT=$(sed -n 's/^listen=//p' <<<"$answer")
    [[ $SYNC == https://* ]] || warn "注意：面板没有使用 HTTPS。同步的内容是加密的，但登录后台的密码会明文传输。"
}

do_install() {
    installed && { say "已经装好了。"; do_info; return; }
    [[ ! -e $BIN && ! -e $UNIT ]] || die "$BIN 或 $UNIT 已经存在，但不是用这个脚本装的，没有改动。"
    get_program
    # 有些服务器不允许运行 /tmp 里的程序，所以在安装的位置检查同步地址。
    install -m 755 "$WORK/program" "$BIN.new"
    get_sync "$BIN.new"
    ! port_busy "$PORT" || die "端口 $PORT 已被这台服务器上的其他程序占用。请在后台把隧道的出口端口换一个，再运行一次。"
    install -d -m 700 /etc/mpx-exit
    install -m 600 "$WORK/config.json" "$CONFIG"
    mv -f "$BIN.new" "$BIN"
    # 服务自己没有权限加载 BBR，所以在这里加载，并在开机时加载。
    if modprobe tcp_bbr 2>/dev/null; then echo tcp_bbr >/etc/modules-load.d/mpx-exit.conf; chmod 644 /etc/modules-load.d/mpx-exit.conf; fi
    write_unit
    if ! systemctl enable --now "$SERVICE" 2>"$WORK/log" || ! wait_running; then
        cat "$WORK/log"
        journalctl -u "$SERVICE" -n 10 -o cat --no-pager 2>/dev/null || true
        remove_files; rm -rf /etc/mpx-exit
        die "没有正常启动，已撤销安装。"
    fi
    open_firewall "$PORT"
    say
    good "安装完成，已经在运行，重启服务器后会自动启动。"
    do_info
}

status() { sed -n "s/.*\"$1\":\"\{0,1\}\([^\",}]*\).*/\1/p" /run/mpx-exit/status.json 2>/dev/null || true; }
wait_running() {
    for _ in $(seq 20); do [[ $(status running) == true ]] && return 0; sleep 0.5; done
    return 1
}

do_info() {
    installed || die "还没有安装。"
    local port problem
    port=$(status listen)
    problem=$(status problem)
    say
    say "──────────────── 隧道出口 ────────────────"
    systemctl is-active --quiet "$SERVICE" && say "状态：运行中" || warn "状态：没有运行。在菜单里选「重启」，或查看日志。"
    say "隧道端口：${port:-未知}（TCP）"
    say "落地：$(status routes) 个    用户：$(status users) 个    在线设备：$(status devices) 台"
    [[ -z $problem ]] || warn "问题：$problem"
    say "──────────────────────────────────────────"
    say "1. 服务商面板里有「安全组」或「防火墙」的，要放行 TCP $port。"
    say "2. 在每台中转机上，把一个 TCP 端口转发到「$(public_address):$port」。"
    say "3. 端口、中转机、落地和用户都在后台修改，十秒左右自动生效。"
}

change_sync() {
    installed || die "还没有安装。"
    get_sync "$BIN"
    install -m 600 "$WORK/config.json" "$CONFIG"
    restart_service
    wait_running || die "没有正常启动，请查看日志。"
    open_firewall "$PORT"
    good "已换成新的同步地址。"
}

remove_files() {
    systemctl disable --now "$SERVICE" >/dev/null 2>&1 || true
    rm -f "$UNIT" "$BIN" "$BIN.previous" /etc/modules-load.d/mpx-exit.conf
    systemctl daemon-reload
    rm -rf /var/lib/private/mpx-exit
    rm -f /var/lib/mpx-exit
}

do_uninstall() {
    installed || die "还没有安装。"
    local port
    port=$(status listen)
    agree "确定卸载？所有设备都会断开。" || { say "已取消。"; return; }
    remove_files
    rm -rf /etc/mpx-exit
    good "已卸载。"
    say "防火墙里放行的 TCP $port 没有收回，不再需要可以自己删除。后台里的隧道也没有删除。"
}

menu() {
    local state choice
    while true; do
        state="未安装"
        if installed; then state="已停止"; systemctl is-active --quiet "$SERVICE" && state="运行中"; fi
        say
        say "MPX Fleet 隧道出口 $VERSION   当前：$state"
        say "  1  安装"
        say "  2  查看状态"
        say "  3  重启"
        say "  4  查看日志"
        say "  5  换同步地址"
        say "  6  更新"
        say "  7  卸载"
        say "  0  退出"
        choice=$(ask "请输入数字" "$(installed && echo 2 || echo 1)") || return 0
        case $choice in
            1) (do_install) || true ;;
            2) (do_info) || true ;;
            3) restart_service && good "已重启。" || true ;;
            4) journalctl -u "$SERVICE" -n 40 --no-pager || true ;;
            5) (change_sync) || true ;;
            6) (do_update) || true; exec bash "$SELF" ;;
            7) (do_uninstall) || true ;;
            0) return ;;
            *) warn "没有这个选项。" ;;
        esac
    done
}
extra() { [[ $1 == sync ]] && change_sync || die "不认识的命令：$1"; }

COMMAND=menu SYNC= GIVEN= YES= ARGS=("$@")
if [[ $# -gt 0 && $1 != -* ]]; then COMMAND=$1; shift; fi
while (($#)); do
    case $1 in
        --sync) SYNC=${2:-} GIVEN=1; [[ -n $SYNC ]] || die "--sync 后面要写同步地址。"; shift 2 ;;
        --yes) YES=1; shift ;;
        -h | --help) COMMAND=help; shift ;;
        *) die "不认识的参数：$1" ;;
    esac
done
main
