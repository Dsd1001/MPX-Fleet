//! Manages tunnels, relays, landings, groups and users, and serves their
//! configuration to devices and exits (api/README.md).

mod admin;
mod exits;
mod portal;
mod seal;
mod server;
mod store;

use axum_server::Handle;
use futures_util::StreamExt;
use server::Server;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use store::{Store, random_hex};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "mpx-provision version
mpx-provision serve  [--data 目录] [--listen 地址:端口] [--domain 域名] [--trust-proxy]
mpx-provision admin  [--data 目录] 账号     新建管理员，或重置他的密码
mpx-provision backup [--data 目录] 文件     备份数据库，不需要停止服务";

type Outcome = Result<(), String>;

fn main() {
    if let Err(e) = execute(std::env::args().skip(1)) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn execute(mut args: impl Iterator<Item = String>) -> Outcome {
    let command = args.next().ok_or(USAGE)?;
    let (mut data, mut listen) = (PathBuf::from("/var/lib/mpx-provision"), "0.0.0.0:8080".to_owned());
    let (mut domain, mut trust, mut rest) = (String::new(), false, Vec::new());
    while let Some(a) = args.next() {
        let Some(name) = a.strip_prefix("--").or_else(|| a.strip_prefix('-')) else {
            rest.push(a);
            continue;
        };
        let (name, given) = name.split_once('=').map_or((name, None), |(n, v)| (n, Some(v.to_owned())));
        let mut value = || given.clone().or_else(|| args.next()).ok_or(USAGE);
        match name {
            "data" => data = value()?.into(),
            "listen" => listen = value()?,
            "domain" => domain = value()?,
            "trust-proxy" => trust = given.as_deref() != Some("false"),
            _ => return Err(USAGE.into()),
        }
    }
    match (command.as_str(), &rest[..]) {
        ("version", _) => {
            println!("mpx-provision {VERSION}");
            Ok(())
        }
        ("serve", _) => tokio::runtime::Runtime::new().map_err(|e| e.to_string())?.block_on(serve(&data, &listen, &domain, trust)),
        ("admin", [name]) => reset_admin(&data, name),
        ("backup", [file]) => Store::open(&data)?.db().execute("VACUUM INTO ?", [file]).map(|_| ()).map_err(|e| e.to_string()),
        _ => Err(USAGE.into()),
    }
}

fn reset_admin(data: &Path, name: &str) -> Outcome {
    if !portal::valid_account(name) {
        return Err(portal::BAD_ACCOUNT.into());
    }
    let s = Store::open(data)?;
    let password = random_hex::<8>();
    let hash = portal::hash_password(&password).map_err(|p| p.message)?;
    let write = || {
        let db = s.db();
        let tx = store::begin(&db)?;
        tx.execute(
            "INSERT INTO users(name,password,group_id,admin,link,created_at) VALUES(?,?,(SELECT MIN(id) FROM groups),1,?,?)
			ON CONFLICT(name) DO UPDATE SET password=excluded.password, admin=1, disabled=0",
            (name, hash, random_hex::<24>(), mpx::fleet::api::now()),
        )?;
        tx.execute("DELETE FROM sessions WHERE user_id=(SELECT id FROM users WHERE name=?)", [name])?;
        tx.commit()
    };
    write().map_err(|e| e.to_string())?;
    println!("account={name}\npassword={password}");
    Ok(())
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
        tokio::select! {
            _ = terminate.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}

/// All addresses of this machine, also without IPv6.
fn everywhere(port: u16) -> std::io::Result<std::net::TcpListener> {
    std::net::TcpListener::bind((Ipv6Addr::UNSPECIFIED, port)).or_else(|_| std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)))
}

macro_rules! patient {
    ($server:expr) => {{
        let mut s = $server;
        s.http_builder().http1().timer(hyper_util::rt::TokioTimer::new()).header_read_timeout(Duration::from_secs(10));
        s
    }};
}

async fn serve(data: &Path, listen: &str, domain: &str, trust: bool) -> Outcome {
    let failed = |e: std::io::Error| e.to_string();
    let v = Arc::new(Server::new(Store::open(data)?, trust, !domain.is_empty()));
    let watching = v.clone();
    tokio::spawn(async move {
        loop {
            watching.check_relays().await;
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    });
    let handle = Handle::<SocketAddr>::new();
    let stopping = handle.clone();
    tokio::spawn(async move {
        stop_signal().await;
        stopping.graceful_shutdown(Some(Duration::from_secs(5)));
    });
    let app = server::router(v).into_make_service_with_connect_info::<SocketAddr>();
    if domain.is_empty() {
        let l = std::net::TcpListener::bind(listen).map_err(failed)?;
        eprintln!("MPX Provision {VERSION}：http://{listen}");
        let plain = axum_server::from_tcp(l).map_err(failed)?.handle(handle);
        return patient!(plain).serve(app).await.map_err(failed);
    }
    let mut state =
        rustls_acme::AcmeConfig::new([domain]).cache(rustls_acme::caches::DirCache::new(data.join("certificates"))).directory_lets_encrypt(true).state();
    let acceptor = state.axum_acceptor(state.default_rustls_config());
    tokio::spawn(async move {
        while let Some(event) = state.next().await {
            match event {
                Ok(e) => eprintln!("证书：{e:?}"),
                Err(e) => eprintln!("证书出错：{e}"),
            }
        }
    });
    let secure = axum_server::from_tcp(everywhere(443).map_err(failed)?).map_err(failed)?.handle(handle.clone()).acceptor(acceptor);
    let plain = axum_server::from_tcp(everywhere(80).map_err(failed)?).map_err(failed)?.handle(handle);
    eprintln!("MPX Provision {VERSION}：https://{domain}");
    let away = server::redirect(domain).into_make_service();
    tokio::try_join!(patient!(secure).serve(app), patient!(plain).serve(away)).map(|_| ()).map_err(failed)
}
