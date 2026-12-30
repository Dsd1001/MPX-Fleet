# 两个安装脚本共用的部分，scripts/build-linux.sh 会把它放进脚本里。
VERSION=@@VERSION@@
RELEASES=https://github.com/Dsd1001/mpx-fleet/releases
SELF=$(readlink -f "$0")
WORK=

say() { printf '%s\n' "$*"; }
good() { printf '\033[32m%s\033[0m\n' "$*"; }
warn() { printf '\033[33m%s\033[0m\n' "$*"; }
die() { printf '\033[31m%s\033[0m\n' "$*" >&2; exit 1; }
make_work() { [[ -n $WORK ]] || { WORK=$(mktemp -d); trap 'rm -rf "$WORK" "$BIN.new"' EXIT; }; }

ask() { # 提示 默认值
    local answer
    read -r -p "$1${2:+ [$2]}：" answer </dev/tty || die "没有可用的输入，已取消。"
    printf '%s' "${answer:-$2}"
}
agree() { [[ -n $YES || $(ask "$1 输入 yes 继续" no) == yes ]]; }

# 短时间内多次重启会被 systemd 拒绝，所以先清掉计数。
restart_service() { systemctl reset-failed "$SERVICE" 2>/dev/null || true; systemctl restart "$SERVICE"; }
installed() { [[ -f $UNIT && -x $BIN ]]; }

check_system() {
    [[ $(uname -s) == Linux ]] || die "只能装在 Linux 服务器上。"
    case $(uname -m) in
        x86_64 | amd64) ARCH=amd64 SHA256=$SHA256_amd64 ;;
        aarch64 | arm64) ARCH=arm64 SHA256=$SHA256_arm64 ;;
        *) die "不支持这种处理器：$(uname -m)。需要 x86_64 或 arm64。" ;;
    esac
    [[ -d /run/systemd/system ]] || die "这个系统没有使用 systemd。建议重装为 Debian 12 或 Ubuntu 22.04 以上。"
    local systemd
    systemd=$(systemctl --version | sed -n '1s/^systemd \([0-9]*\).*/\1/p')
    ((systemd >= 237)) || die "系统版本太旧（systemd $systemd）。建议重装为 Debian 12 或 Ubuntu 22.04 以上。"
}

fetch() { # 网址 文件
    if command -v curl >/dev/null; then
        curl -fL --retry 3 --connect-timeout 15 --progress-bar -o "$2" "$1"
    elif command -v wget >/dev/null; then
        wget -q --tries=3 --timeout=15 -O "$2" "$1"
    else
        die "请先安装 curl。"
    fi || die "下载失败：$1"$'\n'"也可以在自己电脑上下载这个文件，传到 $SELF 所在的文件夹，再运行一次。"
}

# 把校验过的程序放到 $WORK/program。脚本旁边有同名文件时不下载。
get_program() {
    local name=$NAME-linux-$ARCH beside
    beside=$(dirname "$SELF")/$name
    [[ $SHA256 =~ ^[0-9a-f]{64}$ ]] || die "这是源码里的脚本，请使用发布页里的 $SCRIPT。"
    make_work
    if [[ -f $beside ]] && echo "$SHA256  $beside" | sha256sum -c --status; then
        cp "$beside" "$WORK/program"
    else
        say "正在下载 $name $VERSION …"
        fetch "$RELEASES/download/v$VERSION/$name" "$WORK/program"
    fi
    echo "$SHA256  $WORK/program" | sha256sum -c --status || die "文件校验不通过，没有安装。请重新运行。"
    chmod 755 "$WORK/program"
}

port_busy() { command -v ss >/dev/null && [[ -n $(ss -Hltn "sport = :$1") ]]; }

open_firewall() {
    local port
    for port in "$@"; do
        if command -v ufw >/dev/null && ufw status 2>/dev/null | grep -q '^Status: active'; then
            ufw allow "$port/tcp" >/dev/null && say "已在 ufw 里放行 TCP $port。"
        elif command -v firewall-cmd >/dev/null && firewall-cmd --state >/dev/null 2>&1; then
            firewall-cmd -q --add-port="$port/tcp" && firewall-cmd -q --permanent --add-port="$port/tcp" && say "已在 firewalld 里放行 TCP $port。"
        elif command -v iptables >/dev/null && iptables -S INPUT 2>/dev/null | grep -Eq '^-P INPUT DROP|-j (DROP|REJECT)'; then
            warn "这台服务器有自己的 iptables 规则，如果连不上，请放行 TCP $port。"
        fi || warn "防火墙没有自动放行，请手动放行 TCP $port。"
    done
}

public_address() { # 只看本机网卡，不向外部网站查询
    local address
    address=$(ip -4 route get 192.0.2.1 2>/dev/null | sed -n 's/.* src \([0-9.]*\).*/\1/p') || true
    case $address in
        "" | 10.* | 127.* | 192.168.* | 169.254.* | 172.1[6-9].* | 172.2[0-9].* | 172.3[01].* | 100.6[4-9].* | 100.[7-9][0-9].* | 100.1[01][0-9].* | 100.12[0-7].*)
            address="服务器公网IP" ;;
    esac
    printf '%s' "$address"
}

do_update() {
    installed || die "还没有安装。"
    make_work
    say "正在检查新版本…"
    fetch "$RELEASES/latest/download/$SCRIPT" "$WORK/next.sh"
    bash -n "$WORK/next.sh" && grep -q '^SHA256_amd64=[0-9a-f]\{64\}$' "$WORK/next.sh" || die "下载的脚本不完整，没有更新。"
    cat "$WORK/next.sh" >"$SELF"
    rm -rf "$WORK"
    exec bash "$SELF" apply-update
}

apply_update() {
    installed || die "还没有安装。"
    if echo "$SHA256  $BIN" | sha256sum -c --status; then good "已经是最新版（$VERSION）。"; return; fi
    get_program
    cp -p "$BIN" "$BIN.previous"
    before_update
    install -m 755 "$WORK/program" "$BIN.new" && mv -f "$BIN.new" "$BIN"
    write_unit
    if restart_service && sleep 2 && systemctl is-active --quiet "$SERVICE"; then
        rm -f "$BIN.previous"
        good "已更新到 $VERSION，配置不变。"
    else
        mv -f "$BIN.previous" "$BIN"
        restart_service || true
        die "新版本没有正常启动，已换回原来的版本。"
    fi
}

main() { # 命令和参数已经读好
    [[ $COMMAND != help ]] || { sed -n '2,/^# *$/p' "$SELF" | sed 's/^# \{0,1\}//'; exit 0; }
    if ((EUID != 0)); then
        command -v sudo >/dev/null || die "请用 root 用户运行。"
        say "需要管理员权限，可能会要求输入当前用户的密码。"
        exec sudo bash "$SELF" "${ARGS[@]}"
    fi
    check_system
    case $COMMAND in
        menu) menu ;;
        install) do_install ;;
        info) do_info ;;
        update) do_update ;;
        apply-update) apply_update ;;
        uninstall) do_uninstall ;;
        *) extra "$COMMAND" ;;
    esac
}
