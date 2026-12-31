//! The service of systemd on Linux.

use crate::{Result, control};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use tokio::net::UnixStream;
use tokio::time::{Duration, sleep};

pub const STATE: &str = "/var/lib/mpx-fleet";
const PROGRAM: &str = "/usr/local/bin/mpx-fleet";
const UNIT_FILE: &str = "/etc/systemd/system/mpx-fleet.service";

const UNIT: &str = "[Unit]
Description=MPX Fleet client
Wants=network-online.target
After=network-online.target

[Service]
ExecStart=/usr/local/bin/mpx-fleet run --state /var/lib/mpx-fleet
DynamicUser=yes
StateDirectory=mpx-fleet
StateDirectoryMode=0700
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
RestrictSUIDSGID=yes
LockPersonality=yes
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
CapabilityBoundingSet=
LimitNOFILE=65536
Restart=always
RestartSec=3
SyslogIdentifier=mpx-fleet

[Install]
WantedBy=multi-user.target
";

pub fn installed() -> bool {
    Path::new(UNIT_FILE).exists()
}

fn systemctl(args: &[&str]) -> Result {
    let out = Command::new("systemctl").args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(format!("systemctl {}：{}", args[0], String::from_utf8_lossy(&out.stderr).trim())) }
}

fn need_root(command: &str) -> Result {
    // SAFETY: always succeeds.
    if unsafe { libc::geteuid() } == 0 { Ok(()) } else { Err(format!("需要管理员权限，请运行 sudo {command}")) }
}

pub async fn install(dir: &Path) -> Result {
    need_root("./mpx-fleet install")?;
    if !Path::new("/run/systemd/system").exists() {
        return Err("这个系统没有使用 systemd，请用 mpx-fleet run 在前台运行".into());
    }
    let again = installed();
    let own = std::env::current_exe().and_then(|p| p.canonicalize()).map_err(|e| e.to_string())?;
    if own != Path::new(PROGRAM) {
        copy(&own).map_err(|e| e.to_string())?;
    }
    std::fs::write(UNIT_FILE, UNIT).map_err(|e| e.to_string())?;
    for args in [&["daemon-reload"][..], &["enable", "mpx-fleet"], &["restart", "mpx-fleet"]] {
        systemctl(args)?;
    }
    let ready = async {
        for _ in 0..40 {
            if UnixStream::connect(control::socket(dir)).await.is_ok() {
                return true;
            }
            sleep(Duration::from_millis(250)).await;
        }
        false
    };
    if !ready.await {
        return Err("服务没有正常启动，请运行 mpx-fleet logs 查看原因".into());
    }
    println!("{}", if again { "已更新，订阅和设置不变。" } else { "已安装，开机会自动运行。" });
    if control::state(dir).await?.subscribed {
        return control::status(dir).await;
    }
    println!();
    while let Err(e) = control::control(dir, "sub", &[]).await {
        println!("{e}\n");
    }
    Ok(())
}

/// A running program cannot be written to, only replaced.
fn copy(from: &Path) -> std::io::Result<()> {
    let next = format!("{PROGRAM}.new");
    let _ = std::fs::remove_file(&next);
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&next)?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut out)?;
    std::fs::set_permissions(&next, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    std::fs::rename(next, PROGRAM)
}

pub fn uninstall() -> Result {
    need_root("mpx-fleet uninstall")?;
    if !installed() {
        return Err("还没有安装".into());
    }
    systemctl(&["disable", "--now", "mpx-fleet"])?;
    for path in [UNIT_FILE, PROGRAM, STATE, "/var/lib/private/mpx-fleet"] {
        let path = Path::new(path);
        let removed = match path.symlink_metadata() {
            Err(_) => Ok(()),
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
            Ok(_) => std::fs::remove_file(path),
        };
        removed.map_err(|e| format!("{}：{e}", path.display()))?;
    }
    systemctl(&["daemon-reload"])?;
    println!("已卸载。");
    Ok(())
}

pub fn logs() -> Result {
    let run = Command::new("journalctl").args(["-u", "mpx-fleet", "-n", "50", "-o", "short-iso", "--no-pager"]).status();
    run.map(|_| ()).map_err(|e| e.to_string())
}
