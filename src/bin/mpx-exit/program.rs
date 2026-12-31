//! The commands.

use super::{document, run};
use serde::Deserialize;
use std::io::Read;
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "mpx-exit version
mpx-exit check           检查同步地址（从标准输入读取配置），不启动
mpx-exit run [--status FILE]
                         运行出口，从标准输入读取配置 {\"sync\":\"https://…\"}";

#[derive(Deserialize)]
struct Settings {
    sync: String,
}

fn settings() -> Result<Settings, String> {
    let mut text = String::new();
    std::io::stdin().take(64 << 10).read_to_string(&mut text).map_err(|e| e.to_string())?;
    let s: Settings = serde_json::from_str(&text).map_err(|e| format!("配置不是有效的 JSON：{e}"))?;
    document::check_address(&s.sync)?;
    Ok(s)
}

async fn execute(args: &[&str]) -> Result<(), String> {
    match args {
        ["version"] => {
            println!("mpx-exit {} {}/{} MPX/4", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
            Ok(())
        }
        ["check"] => {
            // Without a boot the panel does not take this for a running exit.
            let (d, _) = document::exchange(&settings()?.sync, document::Report::default()).await?;
            println!("listen={}\nroutes={}\nusers={}", d.listen, d.routes.len(), d.users.len());
            Ok(())
        }
        ["run"] => start(None).await,
        ["run", "--status", file] => start(Some(file.to_string())).await,
        _ => Err(USAGE.into()),
    }
}

async fn start(status: Option<String>) -> Result<(), String> {
    mpx::net::raise_file_limit();
    let stop = CancellationToken::new();
    for kind in [SignalKind::terminate(), SignalKind::interrupt()] {
        let mut s = signal(kind).map_err(|e| e.to_string())?;
        let stop = stop.clone();
        tokio::spawn(async move {
            s.recv().await;
            stop.cancel();
        });
    }
    run::run(settings()?.sync, status, stop).await
}

#[tokio::main]
pub async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = execute(&args.iter().map(String::as_str).collect::<Vec<_>>()).await {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
