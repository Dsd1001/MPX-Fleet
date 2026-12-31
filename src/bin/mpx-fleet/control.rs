//! The commands, which reach the running agent through a socket.

use crate::{Options, Result, stop_signal};
use mpx::fleet::{Agent, Command, Reply, Snapshot, TunnelState};
use std::io::{BufRead, ErrorKind, Write};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::time::{Duration, sleep, timeout};

pub fn socket(dir: &Path) -> PathBuf {
    dir.join("agent.sock")
}

fn installed() -> bool {
    #[cfg(target_os = "linux")]
    return crate::service::installed();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Runs the agent in the foreground or as a service. Only its owner and root
/// can open the socket.
pub async fn serve(o: &Options) -> Result {
    let stop = stop_signal();
    let a = Agent::new(&o.dir, &o.platform, &o.version, false, Box::new(|line| println!("{line}"))).map_err(|e| e.to_string())?;
    let path = socket(&o.dir);
    if UnixStream::connect(&path).await.is_ok() {
        return Err("已经在运行了".into());
    }
    let _ = std::fs::remove_file(&path);
    let l = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).map_err(|e| e.to_string())?;
    let commands = {
        let a = a.clone();
        async move {
            loop {
                let Ok((c, _)) = l.accept().await else {
                    sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let a = a.clone();
                tokio::spawn(async move {
                    let mut c = BufReader::new(c);
                    let mut line = String::new();
                    if c.read_line(&mut line).await.is_ok()
                        && let Ok(command) = serde_json::from_str::<Command>(&line)
                    {
                        let reply = serde_json::to_vec(&a.execute(command).await).unwrap();
                        let _ = c.write_all(&reply).await;
                    }
                });
            }
        }
    };
    let commands = tokio::spawn(commands);
    if !a.snapshot().await.subscribed {
        println!("还没有订阅，请运行 mpx-fleet sub 订阅链接");
    }
    a.run(stop).await;
    commands.abort();
    let _ = std::fs::remove_file(path);
    Ok(())
}

async fn send(dir: &Path, c: Command) -> Result<Reply> {
    let mut s = match UnixStream::connect(socket(dir)).await {
        Ok(s) => s,
        // SAFETY: always succeeds.
        Err(e) if e.kind() == ErrorKind::PermissionDenied || installed() && unsafe { libc::geteuid() } != 0 => return Err("请在命令前面加上 sudo".into()),
        Err(_) if installed() => return Err("服务没有运行。请运行 systemctl restart mpx-fleet".into()),
        Err(_) => return Err("还没有运行。请先运行 sudo mpx-fleet install，或在另一个窗口运行 mpx-fleet run".into()),
    };
    let talk = async {
        let mut line = serde_json::to_vec(&c)?;
        line.push(b'\n');
        s.write_all(&line).await?;
        let mut answer = Vec::new();
        s.read_to_end(&mut answer).await?;
        Ok::<Reply, std::io::Error>(serde_json::from_slice(&answer)?)
    };
    let reply = timeout(Duration::from_secs(90), talk).await.map_err(|_| "没有回应")?.map_err(|e| e.to_string())?;
    match reply.error {
        Some(e) if !reply.ok => Err(e.message),
        _ => Ok(reply),
    }
}

async fn order(dir: &Path, what: &str) -> Result {
    send(dir, Command { what: what.into(), ..Command::default() }).await.map(|_| ())
}

pub async fn state(dir: &Path) -> Result<Snapshot> {
    let reply = send(dir, Command { what: "state".into(), ..Command::default() }).await?;
    serde_json::from_value(reply.data.unwrap_or_default()).map_err(|e| e.to_string())
}

fn ask(prompt: &str) -> String {
    print!("{prompt}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
        println!();
        std::process::exit(1);
    }
    line.trim().to_owned()
}

pub async fn control(dir: &Path, command: &str, args: &[String]) -> Result {
    match (command, args) {
        ("status", _) => status(dir).await,
        ("sub", _) => {
            order(dir, "state").await?; // before asking for the link
            let link = args.first().cloned().unwrap_or_else(|| ask("订阅链接："));
            send(dir, Command { what: "subscribe".into(), link, ..Command::default() }).await?;
            connect(dir).await
        }
        ("update", _) => {
            order(dir, "refresh").await?;
            status(dir).await
        }
        ("connect", _) => connect(dir).await,
        ("disconnect" | "remove", _) => {
            order(dir, if command == "remove" { "unsubscribe" } else { command }).await?;
            println!("好了。");
            Ok(())
        }
        ("port", [name, port]) => {
            let port = port.parse().map_err(|_| "端口要是数字")?;
            change(dir, name, Command { what: "port".into(), port, ..Command::default() }).await
        }
        ("port", _) => Err("用法：mpx-fleet port 落地名称 端口".into()),
        ("on" | "off", [name]) => change(dir, name, Command { what: "landing".into(), on: command == "on", ..Command::default() }).await,
        ("on" | "off", _) => Err(format!("用法：mpx-fleet {command} 落地名称")),
        _ => Err(format!("不认识的命令：{command}。运行 mpx-fleet help 查看用法")),
    }
}

/// Changes the landing with this name or local port.
async fn change(dir: &Path, name: &str, mut c: Command) -> Result {
    let s = state(dir).await?;
    let all = s.tunnels.iter().flat_map(|t| t.entries.iter().map(move |e| (t, e)));
    let found: Vec<_> = all.filter(|(_, e)| e.name == name || e.port.to_string() == name).collect();
    match found[..] {
        [] => return Err(format!("没有叫“{name}”的落地")),
        [(t, e)] => (c.tunnel, c.route) = (t.id.clone(), e.route.clone()),
        _ => return Err("有同名的落地，请用它现在的端口代替名称，例如 21001".into()),
    }
    send(dir, c).await?;
    status(dir).await
}

/// Connects and waits a moment, so that what is shown is the result.
async fn connect(dir: &Path) -> Result {
    order(dir, "connect").await?;
    for _ in 0..20 {
        if !state(dir).await?.tunnels.iter().any(|t| t.state == TunnelState::Connecting) {
            break;
        }
        sleep(Duration::from_millis(250)).await;
    }
    status(dir).await
}

pub async fn status(dir: &Path) -> Result {
    print!("{}", describe(&state(dir).await?));
    Ok(())
}

fn describe(s: &Snapshot) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    // Writing to a String cannot fail.
    macro_rules! put { ($($a:tt)*) => { let _ = write!(out, $($a)*); } }
    if !s.subscribed {
        if !s.problem.is_empty() {
            put!("{}\n", s.problem);
        }
        return out + "还没有订阅。请运行 mpx-fleet sub 订阅链接\n";
    }
    put!("面板：{}（{}）\n", s.name, s.site);
    if let Some(a) = &s.account {
        put!("账号：{}    流量：", a.name);
        if a.traffic.limit > 0 {
            put!("{} / {}", size(a.traffic.used), size(a.traffic.limit));
        } else {
            put!("已用 {}", size(a.traffic.used));
        }
        if a.expires_at > 0 {
            put!("    到期：{}", day(a.expires_at));
        }
        out.push('\n');
    }
    for text in [&s.notice, &s.problem].into_iter().filter(|t| !t.is_empty()) {
        put!("注意：{text}\n");
    }
    for t in &s.tunnels {
        let state = match t.state {
            TunnelState::Off => "未连接",
            TunnelState::Connecting => "正在连接",
            TunnelState::Connected => "已连接",
            TunnelState::Reconnecting => "正在重连",
            TunnelState::Error => "出错",
        };
        put!("\n{}：{state}", t.name);
        if t.state == TunnelState::Connected {
            put!("，{}/{} 条线路在线", t.paths, t.relays);
        }
        if !t.message.is_empty() {
            put!("，{}", t.message);
        }
        out.push('\n');
        for (row, four) in t.lines.chunks(4).enumerate() {
            let line = |(i, l): (usize, &_)| -> String {
                let l: &mpx::fleet::LineView = l;
                let state = if l.connected {
                    format!("{:.0} ms", l.rtt_ms)
                } else if l.connecting {
                    "连接中".into()
                } else {
                    "离线".into()
                };
                format!("线路 {}  {state}", 4 * row + i + 1)
            };
            put!("  {}\n", four.iter().enumerate().map(line).collect::<Vec<_>>().join("    "));
        }
        for e in &t.entries {
            put!("  127.0.0.1:{:<5}  {}", e.port, e.name);
            if e.off {
                out.push_str("    已停用");
            }
            if e.sent + e.received > 0 {
                put!("    ↑ {}  ↓ {}", size(e.sent as i64), size(e.received as i64));
            }
            if !e.problem.is_empty() {
                put!("    {}", e.problem);
            }
            out.push('\n');
        }
    }
    if let Some(u) = &s.update {
        put!("\n有新版本 {}：{}\n下载后运行 sudo ./文件名 install 就会更新，订阅不变。\n", u.version, u.url);
    }
    out
}

fn size(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = "B";
    for next in ["KB", "MB", "GB", "TB"] {
        if v < 1024.0 {
            break;
        }
        (v, unit) = (v / 1024.0, next);
    }
    format!("{v:.1} {unit}")
}

/// The date at this place.
fn day(at: i64) -> String {
    let at = at as _;
    // SAFETY: tm is plain data that localtime_r fills in.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&at, &mut t);
        t
    };
    format!("{}-{:02}-{:02}", t.tm_year + 1900, t.tm_mon + 1, t.tm_mday)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!((size(5), size(1536), size(3 << 30)), ("5 B".into(), "1.5 KB".into(), "3.0 GB".into()));
        assert_eq!(day(1_700_000_000).len(), 10);
        let s: Snapshot = serde_json::from_str(
            r#"{"subscribed":true,"name":"P","site":"p.example.com","account":{"name":"a","traffic":{"used":5,"limit":1024}},"tunnels":[{"name":"T","state":"connected","paths":1,"relays":5,
            "lines":[{"connected":true,"rtt_ms":38.2},{"connecting":true},{},{},{}],"entries":[{"name":"A","port":21001,"sent":5}]}]}"#,
        )
        .unwrap();
        let text = describe(&s);
        assert!(
            text.contains("流量：5 B / 1.0 KB")
                && text.contains("1/5 条线路在线")
                && text.contains("线路 1  38 ms    线路 2  连接中    线路 3  离线")
                && text.contains("\n  线路 5  离线\n")
                && text.contains("127.0.0.1:21001  A    ↑ 5 B  ↓ 0 B"),
            "{text}"
        );
    }
}
