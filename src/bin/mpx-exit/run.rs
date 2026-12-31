//! Keeps one exit running as the panel describes it.

use crate::document::{Document, Report, ReportUser, decode, exchange};
use mpx::crypto::{hex, random};
use mpx::exit::{Exit, Usage};
use mpx::{net, seal};
use serde_json::json;
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

struct Runner {
    sync: String,
    boot: String,
    /// The last good answer, for a start without the panel.
    cache: Option<PathBuf>,
    status: Option<PathBuf>,
    current: Document,
    problem: String,
    exit: Option<Exit>,
    /// Traffic of exits that were replaced.
    earlier: HashMap<String, (u64, u64)>,
}

pub async fn run(sync: String, status: Option<String>, stop: CancellationToken) -> Result<(), String> {
    let secret = seal::Exit::new(sync.split_once('#').map_or("", |(_, s)| s));
    let directory = std::env::var("STATE_DIRECTORY").ok().and_then(|d| d.split(':').next().map(PathBuf::from)).filter(|d| !d.as_os_str().is_empty());
    let mut r = Runner {
        sync,
        boot: hex(&random::<8>()),
        cache: directory.map(|d| d.join("last.bin")),
        status: status.map(PathBuf::from),
        current: Document::default(),
        problem: String::new(),
        exit: None,
        earlier: HashMap::new(),
    };
    // Stay on the last answer until the panel can be asked.
    let kept = r.cache.as_ref().and_then(|c| std::fs::read(c).ok()).and_then(|data| secret.kept(&data));
    if let Some(d) = kept.and_then(|plain| decode(&plain).ok()).filter(|d| !d.unchanged) {
        if let Err(e) = r.apply(d).await {
            println!("上次的配置没有启用：{e}");
        }
        r.current.revision.clear(); // so that the panel sends it again
    }
    tokio::select! {
        _ = stop.cancelled() => return Ok(()),
        _ = r.sync(&secret) => {}
    }
    notify_ready()?;
    loop {
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = sleep(r.interval()) => {}
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = r.sync(&secret) => {}
        }
    }
    // Tell the panel what was used since the last report.
    let _ = timeout(Duration::from_secs(5), exchange(&r.sync, r.report())).await;
    r.close();
    Ok(())
}

impl Runner {
    fn interval(&self) -> Duration {
        Duration::from_secs(if self.current.interval > 0 { self.current.interval.min(300) } else { 10 })
    }

    async fn sync(&mut self, secret: &seal::Exit) {
        let mut result = exchange(&self.sync, self.report()).await.map(|(d, plain)| (!d.unchanged).then_some((d, plain)));
        if let Ok(Some((d, plain))) = &result
            && (d.revision != self.current.revision || self.exit.is_none())
        {
            match self.apply(d.clone()).await {
                Err(e) => result = Err(e),
                Ok(()) => {
                    println!("已应用配置 {}：端口 {}，{} 个落地，{} 个用户。", d.revision, d.listen, d.routes.len(), d.users.len());
                    if let Some(Err(e)) = self.cache.as_ref().map(|c| write_file(c, &secret.keep(plain))) {
                        println!("配置没有保存：{e}");
                    }
                }
            }
        }
        let problem = result.err().unwrap_or_default();
        if problem != self.problem {
            if problem.is_empty() {
                println!("面板同步恢复正常。")
            } else {
                println!("{problem}。会自动重试。")
            }
            self.problem = problem;
        }
        if let Some(Err(e)) = self.status.as_ref().map(|file| write_file(file, self.describe().as_bytes())) {
            println!("状态没有写入：{e}");
        }
    }

    /// Changes the running exit, or starts another if the port or the scheduler
    /// is new. That one is ready before the old one ends, unless it wants the
    /// same port.
    async fn apply(&mut self, d: Document) -> Result<(), String> {
        let configure = |exit: &Exit| exit.set_routes(d.routes()).and_then(|_| exit.set_users(d.users(), d.max_sessions)).map_err(|e| e.to_string());
        if let Some(exit) = self.exit.as_ref().filter(|_| self.current.listen == d.listen && self.current.scheduler == d.scheduler) {
            configure(exit)?;
            self.current = d;
            return Ok(());
        }
        let exit = Exit::new(d.mode());
        let started = async {
            configure(&exit)?;
            if self.current.listen == d.listen {
                self.close();
            }
            net::listen(d.listen).await.map_err(|e| format!("端口 {} 不能使用：{e}", d.listen))
        };
        let listener = match started.await {
            Ok(l) => l,
            Err(e) => {
                exit.close();
                return Err(e);
            }
        };
        self.close();
        let serving = exit.clone();
        tokio::spawn(async move { serving.serve(listener).await });
        self.exit = Some(exit);
        self.current = d;
        Ok(())
    }

    fn close(&mut self) {
        if let Some(exit) = self.exit.take() {
            exit.close();
            for (id, u) in exit.usage() {
                let sum = self.earlier.entry(id).or_default();
                *sum = (sum.0 + u.up, sum.1 + u.down);
            }
        }
    }

    fn usage(&self) -> HashMap<String, Usage> {
        let mut all = self.exit.as_ref().map(Exit::usage).unwrap_or_default();
        for (id, (up, down)) in &self.earlier {
            let u = all.entry(id.clone()).or_default();
            u.up += up;
            u.down += down;
        }
        all
    }

    fn report(&self) -> Report {
        let user = |(id, u): (String, Usage)| ReportUser { id, devices: u.devices, connections: u.connections, up: u.up, down: u.down };
        Report {
            boot: self.boot.clone(),
            revision: self.current.revision.clone(),
            problem: self.problem.clone(),
            users: self.usage().into_iter().map(user).collect(),
            ..Report::default()
        }
    }

    fn describe(&self) -> String {
        let updated = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
        let devices: usize = self.usage().values().map(|u| u.devices).sum();
        let c = &self.current;
        json!({"version": env!("CARGO_PKG_VERSION"), "updated": updated, "running": self.exit.is_some(), "listen": c.listen,
            "routes": c.routes.len(), "users": c.users.len(), "devices": devices, "problem": self.problem})
        .to_string()
            + "\n"
    }
}

fn write_file(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let next = path.with_extension("new");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&next)?;
    file.write_all(data)?;
    std::fs::rename(next, path)
}

/// Tells systemd that the exit runs.
fn notify_ready() -> Result<(), String> {
    let Ok(address) = std::env::var("NOTIFY_SOCKET") else { return Ok(()) };
    let failed = |e: std::io::Error| format!("systemd readiness notification: {e}");
    let socket = std::os::unix::net::UnixDatagram::unbound().map_err(failed)?;
    let message = b"READY=1\nSTATUS=MPX exit running\n";
    #[cfg(target_os = "linux")]
    if let Some(name) = address.strip_prefix('@') {
        use std::os::linux::net::SocketAddrExt;
        let to = std::os::unix::net::SocketAddr::from_abstract_name(name).map_err(failed)?;
        return socket.send_to_addr(message, &to).map(|_| ()).map_err(failed);
    }
    socket.send_to(message, address).map(|_| ()).map_err(failed)
}
