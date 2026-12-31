//! What a client gets from its panel for one tunnel.

use crate::client::Line;
use crate::crypto::parse_key;
use crate::handshake::MAX_CARRIERS;
use crate::net::valid_route;
use crate::session::Mode;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};

const MAX_CONFIG: usize = 256 << 10;
const MAX_ENTRIES: usize = 32;

/// Two independent parts: the tunnel every entry shares, and the landings, one
/// local port each. Changing a landing never disturbs the rest.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub schema_version: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub tunnel: Tunnel,
    pub landings: Landings,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Tunnel {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub revision: String,
    pub transport_key: String,
    pub scheduler_mode: String,
    pub relays: Vec<Relay>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Relay {
    pub host: String,
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub download_mbps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_mbps: Option<f64>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Landings {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub revision: String,
    pub entries: Vec<Entry>,
}

/// One local port, for TCP and UDP. The route is the name the exit knows; only
/// the exit has the address behind it.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Entry {
    pub route: String,
    pub name: String,
    pub listen_port: u16,
    /// Of older files; UDP is always on.
    #[serde(skip_serializing)]
    pub udp: bool,
}

impl Entry {
    pub fn label(&self) -> &str {
        if self.name.is_empty() { &self.route } else { &self.name }
    }
}

/// Mbps in steps of 0.1.
fn capacity(mbps: f64) -> Result<u16, String> {
    let units = (mbps * 10.0).round();
    if (1.0..=65535.0).contains(&units) && (units - mbps * 10.0).abs() <= 1e-6 {
        Ok(units as u16)
    } else {
        Err("带宽要在 0.1-6553.5 Mbps 之间，最多一位小数".into())
    }
}

impl Tunnel {
    pub fn mode(&self) -> Result<Mode, String> {
        if self.scheduler_mode.is_empty() { Ok(Mode::Weighted) } else { Mode::parse(&self.scheduler_mode).map_err(|e| e.to_string()) }
    }

    /// Whether a running session may stay as it is.
    pub fn same(&self, other: &Tunnel) -> bool {
        self.transport_key == other.transport_key && self.scheduler_mode == other.scheduler_mode && self.relays == other.relays
    }

    pub fn lines(&self) -> Result<Vec<Line>, String> {
        let weighted = self.mode()? == Mode::Weighted;
        let line = |(i, r): (usize, &Relay)| {
            let bad = |what: &str| format!("Relay {} {what}", i + 1);
            let ip = r.host.parse::<Ipv4Addr>().ok().filter(|ip| !ip.is_unspecified() && !ip.is_multicast() && r.port > 0);
            let address = SocketAddr::from((ip.ok_or_else(|| bad("需要有效的 IPv4 和端口"))?, r.port));
            let (mut download, mut upload) = (None, 0.0);
            if weighted {
                download = Some(capacity(r.download_mbps.ok_or_else(|| bad("需要填写下行 Mbps"))?).map_err(|e| bad(&e))?);
                if let Some(mbps) = r.upload_mbps {
                    capacity(mbps).map_err(|e| bad(&e))?;
                    upload = mbps * 125_000.0;
                }
            }
            Ok(Line { address, download, upload })
        };
        self.relays.iter().enumerate().map(line).collect()
    }
}

impl Config {
    pub fn read(text: &str) -> Result<Config, String> {
        #[derive(Deserialize)]
        struct Header {
            #[serde(default)]
            schema_version: i64,
            #[serde(default)]
            kind: String,
        }
        if text.len() > MAX_CONFIG {
            return Err("配置过大".into());
        }
        let bad = |e| format!("配置不是有效的 JSON：{e}");
        let h: Header = serde_json::from_str(text).map_err(bad)?;
        if h.schema_version != 4 || h.kind != "tunnel" {
            return Err("不是隧道配置（需要 schema_version=4、kind=tunnel）".into());
        }
        serde_json::from_str(text).map_err(bad)
    }

    pub fn check(&self) -> Result<(), String> {
        if [&self.id, &self.name, &self.tunnel.revision, &self.landings.revision].iter().any(|s| s.len() > 128) {
            return Err("隧道标识、名称或版本过长".into());
        }
        parse_key(&self.tunnel.transport_key).map_err(|e| e.to_string())?;
        let lines = self.tunnel.lines()?;
        if lines.is_empty() || lines.len() > MAX_CARRIERS {
            return Err(format!("需要 1-{MAX_CARRIERS} 台 Relay"));
        }
        let relays: HashSet<SocketAddr> = lines.iter().map(|l| l.address).collect();
        if relays.len() < lines.len() {
            return Err("有重复的 Relay".into());
        }
        if self.landings.entries.len() > MAX_ENTRIES {
            return Err(format!("落地最多 {MAX_ENTRIES} 个"));
        }
        let (mut routes, mut ports) = (HashSet::new(), HashSet::new());
        for e in &self.landings.entries {
            if !valid_route(&e.route) || !routes.insert(&e.route) {
                return Err(format!("落地 {:?} 的名称无效或重复", e.route));
            }
            if e.name.len() > 128 {
                return Err(format!("落地 {} 的名称过长", e.route));
            }
            if e.listen_port < 1024 || !ports.insert(e.listen_port) {
                return Err(format!("落地 {} 的本地端口必须为 1024-65535 且不重复", e.label()));
            }
            if relays.contains(&SocketAddr::from((Ipv4Addr::LOCALHOST, e.listen_port))) {
                return Err(format!("Relay 不能指向本地端口 {}", e.listen_port));
            }
        }
        Ok(())
    }
}
