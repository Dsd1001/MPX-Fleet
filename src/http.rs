//! Requests to panels.

use std::io::ErrorKind;
use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use ureq::config::RedirectAuthHeaders;
use ureq::tls::{RootCerts, TlsConfig};

pub struct Answer {
    pub status: u16,
    /// The clock of the panel, in seconds.
    pub date: Option<i64>,
    pub body: Vec<u8>,
}

/// The certificates this system trusts. Android has no way to ask it without
/// Java, but keeps them as files.
fn roots() -> RootCerts {
    #[cfg(target_os = "android")]
    {
        let files = std::fs::read_dir("/system/etc/security/cacerts").into_iter().flatten().flatten();
        let pems: Vec<_> = files.filter_map(|f| std::fs::read(f.path()).ok()).collect();
        let certificates = pems.iter().filter_map(|p| ureq::tls::Certificate::from_pem(p).ok());
        return RootCerts::new_with_certs(&certificates.collect::<Vec<_>>());
    }
    #[cfg(not(target_os = "android"))]
    RootCerts::PlatformVerifier
}

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        // What panels send is sealed besides, so older algorithms are enough here
        // for a program without a second crypto library.
        #[allow(deprecated)]
        let ring = rustls::crypto::ring::default_provider();
        let tls = TlsConfig::builder().unversioned_rustls_crypto_provider(Arc::new(ring)).root_certs(roots()).build();
        let config = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(20))).http_status_as_error(false).tls_config(tls);
        // A panel closes connections that are idle for ten seconds, which is just
        // when an exit asks again.
        config.max_idle_age(Duration::from_secs(3)).build().into()
    })
}

/// Why there is no answer. The address stays out of it: whoever has it can use
/// it.
fn reason(e: ureq::Error) -> String {
    match e {
        ureq::Error::HostNotFound => "找不到这个域名".into(),
        ureq::Error::Timeout(_) => "超时".into(),
        ureq::Error::Io(e) if e.kind() == ErrorKind::ConnectionRefused => "对方拒绝了连接".into(),
        ureq::Error::Io(e) => match e.kind() {
            ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted | ErrorKind::BrokenPipe | ErrorKind::UnexpectedEof => "连接中断".into(),
            _ => e.to_string(),
        },
        ureq::Error::BadUri(_) => "地址不对".into(),
        e => e.to_string(),
    }
}

/// Asks with GET, or with POST if there is something to send. A POST does not
/// follow the panel to another place.
pub async fn ask(address: String, authorization: Option<String>, send: Option<Vec<u8>>, limit: u64) -> Result<Answer, String> {
    let work = move || {
        let response = match send {
            Some(body) => agent().post(&address).config().max_redirects(0).build().content_type("application/octet-stream").send(&body[..]),
            None => {
                let mut r = agent().get(&address).config().redirect_auth_headers(RedirectAuthHeaders::SameHost).build();
                if let Some(a) = authorization {
                    r = r.header("Authorization", a);
                }
                r.call()
            }
        };
        let response = response.map_err(|e| format!("连不上面板：{}", reason(e)))?;
        let status = response.status().as_u16();
        let date = response.headers().get("date").and_then(|d| httpdate::parse_http_date(d.to_str().ok()?).ok());
        let date = date.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|t| t.as_secs() as i64);
        let mut body = Vec::new();
        response.into_body().into_reader().take(limit + 1).read_to_end(&mut body).map_err(|_| "面板的回复不完整")?;
        if body.len() as u64 > limit { Err("面板返回的内容过大".to_owned()) } else { Ok(Answer { status, date, body }) }
    };
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())?
}
