//! A tunnel on a device, without a panel: the configuration comes from a file or
//! from standard input, and every event is one line of JSON.

use mpx::client::config::Config;
use mpx::client::run::{Emit, Event, Kind, run};
use mpx::handshake::MAX_STREAMS;
use mpx::net::raise_file_limit;
use serde_json::{Value, json};
use std::io::{BufReader, Read, Write};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const USAGE: &str = "usage: mpx-client version | doctor | run [--config FILE] | validate [--config FILE] (without --config: JSON on standard input; every further document replaces the one before)";

fn say(v: &impl serde::Serialize) {
    let mut line = serde_json::to_vec(v).unwrap();
    line.push(b'\n');
    let _ = std::io::stdout().lock().write_all(&line);
}

/// It holds the key of the tunnel, so nobody else may read it.
fn open(path: &str) -> Result<Box<dyn Read + Send>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{path}：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if f.metadata().map_err(|e| e.to_string())?.permissions().mode() & 0o077 != 0 {
            return Err(format!("配置包含隧道密钥，权限需要是 0600：{path}"));
        }
    }
    Ok(Box::new(f))
}

fn read(v: Result<Value, serde_json::Error>) -> Result<Config, String> {
    let c = Config::read(&v.map_err(|e| format!("配置不是有效的 JSON：{e}"))?.to_string())?;
    c.check()?;
    Ok(c)
}

async fn execute(args: &[&str]) -> Result<(), String> {
    let (command, input) = match args {
        ["version"] => {
            say(&json!({"kind": "ready", "version": env!("CARGO_PKG_VERSION"), "wire_protocol": 4}));
            return Ok(());
        }
        ["doctor"] => {
            let need = MAX_STREAMS as u64 + 512;
            let files = match raise_file_limit() {
                Some(n) if n < need => return Err(format!("这个系统只允许同时打开 {n} 个文件，至少需要 {need}")),
                Some(n) => format!("最多同时打开 {n} 个文件，"),
                None => String::new(),
            };
            say(&json!({"kind": "ready", "message": format!("引擎可用；{files}可承载 {MAX_STREAMS} 条连接；尚未检查中转机、出口密钥和端口")}));
            return Ok(());
        }
        [c @ ("run" | "validate")] => (*c, Box::new(std::io::stdin()) as Box<dyn Read + Send>),
        [c @ ("run" | "validate"), "--config", path] => (*c, open(path)?),
        _ => return Err(USAGE.into()),
    };
    let mut documents = serde_json::Deserializer::from_reader(BufReader::new(input)).into_iter::<Value>();
    let config = read(documents.next().ok_or("没有配置")?)?;
    if command == "validate" {
        say(&json!({"kind": "valid", "message": "隧道配置有效"}));
        return Ok(());
    }
    raise_file_limit();
    let (tx, rx) = mpsc::channel(1);
    std::thread::spawn(move || {
        for d in documents {
            let broken = d.is_err();
            match read(d) {
                Ok(c) => drop(tx.blocking_send(c)),
                Err(e) => say(&json!({"kind": "config_rejected", "message": e})),
            }
            if broken {
                return; // the input can no longer be followed
            }
        }
    });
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
    let emit: Emit = Arc::new(|e: Event| {
        if e.kind != Kind::Stats || std::env::var_os("MPX_QUIET").is_none() {
            say(&e)
        }
    });
    run(config, rx, stop, emit).await;
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = execute(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
    if let Err(e) = &result {
        say(&json!({"kind": "error", "message": e}));
    }
    std::process::exit(result.is_err().into()); // a thread may still wait for input
}
