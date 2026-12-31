//! A device of MPX Fleet: on Linux a command and a service, and everywhere the
//! core that a graphical client runs as "mpx-fleet agent".

// No console window beside a graphical client.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(unix)]
mod control;
#[cfg(target_os = "linux")]
mod service;

use mpx::fleet::{Agent, Command};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;
use tokio::time::{Duration, timeout};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "MPX Fleet 客户端

  sudo mpx-fleet install      装成开机自动运行的服务，并添加订阅
  mpx-fleet status            查看账号、线路延迟、落地和本地端口
  mpx-fleet sub [订阅链接]    添加或更换订阅
  mpx-fleet update            马上同步一次（平时会自动同步）
  mpx-fleet connect           连接
  mpx-fleet disconnect        断开
  mpx-fleet port 落地 端口    换一个本地端口，端口填 0 恢复面板设置的
  mpx-fleet off 落地          在这台设备上停用一个落地，on 启用
  mpx-fleet logs              查看日志
  mpx-fleet remove            删除订阅
  sudo mpx-fleet uninstall    卸载
  mpx-fleet version

不装成服务：mpx-fleet run 在前台运行，另开一个窗口使用上面的命令。
选项 --state 文件夹：换一个地方保存订阅，写在命令后面。
";

type Result<T = ()> = std::result::Result<T, String>;

struct Options {
    dir: PathBuf,
    embedded: bool,
    platform: String,
    version: String,
    rest: Vec<String>,
}

fn options(args: impl Iterator<Item = String>) -> Result<Options> {
    let platform = std::env::consts::OS.into();
    let mut o = Options { dir: default_state(), embedded: false, platform, version: env!("CARGO_PKG_VERSION").into(), rest: Vec::new() };
    let mut args = args.peekable();
    while let Some(a) = args.next() {
        let Some(name) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')) else {
            o.rest.push(a);
            continue;
        };
        let (name, given) = name.split_once('=').map_or((name, None), |(n, v)| (n, Some(v.to_owned())));
        let mut value = || given.clone().or_else(|| args.next()).ok_or("参数不对。运行 mpx-fleet help 查看用法");
        match name {
            "embedded" => o.embedded = given.as_deref() != Some("false"),
            "state" => o.dir = value()?.into(),
            "platform" => o.platform = value()?,
            "app-version" => o.version = value()?,
            _ => return Err("参数不对。运行 mpx-fleet help 查看用法".into()),
        }
    }
    Ok(o)
}

fn default_state() -> PathBuf {
    #[cfg(target_os = "linux")]
    // SAFETY: always succeeds.
    if unsafe { libc::geteuid() } == 0 {
        return service::STATE.into();
    }
    let home = |rest: &str| std::env::var_os("HOME").map(|h| Path::new(&h).join(rest));
    let base = if cfg!(windows) {
        std::env::var_os("AppData").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home("Library/Application Support")
    } else {
        std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| home(".config"))
    };
    base.unwrap_or_default().join("mpx-fleet")
}

/// Ends with the usual signals.
fn stop_signal() -> CancellationToken {
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate()).unwrap();
            tokio::select! {
                _ = terminate.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        stopping.cancel();
    });
    stop
}

/// Serves one graphical client over standard input and output, one JSON
/// document a line, and ends with it.
async fn agent(o: &Options) -> Result {
    let stop = stop_signal();
    let shown = Arc::new(Notify::new());
    let send = {
        let stop = stop.clone();
        move |v: &Value| {
            let mut out = std::io::stdout().lock();
            if writeln!(out, "{v}").and_then(|_| out.flush()).is_err() {
                stop.cancel();
            }
        }
    };
    let log = {
        let (send, shown) = (send.clone(), shown.clone());
        move |line: &str| {
            send(&json!({"log": {"at": mpx::fleet::api::now(), "text": line}}));
            shown.notify_one(); // something has changed
        }
    };
    let a = Agent::new(&o.dir, &o.platform, &o.version, o.embedded, Box::new(log)).map_err(|e| e.to_string())?;
    let input = {
        let (a, send, shown, stop) = (a.clone(), send.clone(), shown.clone(), stop.clone());
        async move {
            let mut lines = BufReader::new(tokio::io::stdin()).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(c) = serde_json::from_str::<Command>(&line) else { continue };
                let (a, send, shown) = (a.clone(), send.clone(), shown.clone());
                tokio::spawn(async move {
                    send(&serde_json::to_value(a.execute(c).await).unwrap());
                    shown.notify_one();
                });
            }
            stop.cancel();
        }
    };
    tokio::spawn(input);
    let view = {
        let a = a.clone();
        async move {
            let mut last = Value::Null;
            loop {
                let now = serde_json::to_value(a.snapshot().await).unwrap();
                if now != last {
                    send(&json!({ "state": now }));
                    last = now;
                }
                let _ = timeout(Duration::from_secs(1), shown.notified()).await;
            }
        }
    };
    let view = tokio::spawn(view);
    a.run(stop).await;
    view.abort();
    Ok(())
}

async fn execute() -> Result {
    let mut args = std::env::args().skip(1);
    #[cfg(target_os = "linux")]
    let usual = if service::installed() { "status" } else { "help" };
    #[cfg(not(target_os = "linux"))]
    let usual = "help";
    let command = args.next().unwrap_or_else(|| usual.into());
    let o = options(args)?;
    match command.as_str() {
        "agent" => {
            mpx::net::raise_file_limit();
            agent(&o).await
        }
        "version" | "--version" => {
            println!("mpx-fleet {}（MPX/4）", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "help" | "-h" | "--help" => {
            print!("{USAGE}");
            Ok(())
        }
        #[cfg(target_os = "linux")]
        "install" => service::install(&o.dir).await,
        #[cfg(target_os = "linux")]
        "uninstall" => service::uninstall(),
        #[cfg(target_os = "linux")]
        "logs" => service::logs(),
        #[cfg(not(target_os = "linux"))]
        "install" | "uninstall" | "logs" => Err("这个命令只能在 Linux 上使用".into()),
        #[cfg(unix)]
        "run" => {
            mpx::net::raise_file_limit();
            control::serve(&o).await
        }
        #[cfg(unix)]
        other => control::control(&o.dir, other, &o.rest).await,
        #[cfg(not(unix))]
        other => Err(format!("这个系统上没有命令 {other}")),
    }
}

#[tokio::main]
async fn main() {
    let result = execute().await;
    if let Err(e) = &result {
        eprintln!("{e}");
    }
    std::process::exit(result.is_err().into()); // a thread may still wait for input
}
