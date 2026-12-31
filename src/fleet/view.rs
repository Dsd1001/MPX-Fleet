//! What is shown.

use super::api::{Account, Download, site};
use super::{Agent, key, status_message, tunnels};
use crate::client::run::{EntryStatus, Refusal};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

fn no(b: &bool) -> bool {
    !b
}
fn zero(n: &f64) -> bool {
    *n == 0.0
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Entry {
    pub route: String,
    pub name: String,
    pub port: u16,
    pub panel_port: u16,
    pub connections: i64,
    pub sent: u64,
    pub received: u64,
    /// Switched off on this device.
    #[serde(skip_serializing_if = "no")]
    pub off: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
}

/// The connection over one relay. Its address stays out of sight.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Line {
    /// For the first time; otherwise it is offline.
    #[serde(skip_serializing_if = "no")]
    pub connecting: bool,
    pub connected: bool,
    pub rtt_ms: f64,
    pub sent: u64,
    pub received: u64,
    pub reconnects: u64,
}

/// For whoever looks into the speed of a tunnel.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Details {
    pub scheduler: String,
    pub connections: i64,
    pub retransmits: u64,
    pub pending_bytes: usize,
    pub reorder_bytes: usize,
    pub reorder_peak: usize,
}

#[derive(Serialize, Deserialize, Clone, Copy, Default, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    #[default]
    Off,
    Connecting,
    Connected,
    Reconnecting,
    Error,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct TunnelView {
    pub id: String,
    pub name: String,
    pub state: TunnelState,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    /// Why the exit refuses this device.
    #[serde(skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub reason: Option<Refusal>,
    /// Relays in use, and how many there are.
    pub paths: usize,
    pub relays: usize,
    #[serde(skip_serializing_if = "zero")]
    pub rtt_ms: f64,
    /// One for every relay, while there is a tunnel.
    pub lines: Vec<Line>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Details>,
    pub entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(default)]
pub struct Snapshot {
    pub version: String,
    pub engine: String,
    pub subscribed: bool,
    /// Of the panel.
    pub name: String,
    /// Its host, never the whole link.
    pub site: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    /// Why the account gets no tunnels.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub notice: String,
    /// The panel cannot be reached, or the link has ended.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
    pub connect: bool,
    pub tunnels: Vec<TunnelView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<Download>,
}

impl Agent {
    pub async fn snapshot(&self) -> Snapshot {
        let mut inner = self.inner.lock().await;
        let state = &inner.state;
        let mut out = Snapshot {
            version: self.version.clone(),
            engine: env!("CARGO_PKG_VERSION").into(),
            subscribed: !state.link.is_empty(),
            site: site(&state.link).into(),
            problem: inner.problem.clone(),
            connect: state.connect,
            update: self.update(state),
            ..Snapshot::default()
        };
        if let Some(c) = &state.config {
            (out.name, out.notice) = (c.name.clone(), status_message(&c.account.status).into());
            out.account = Some(c.account.clone());
        }
        for (c, bad) in tunnels(&inner.state) {
            let relays = c.tunnel.relays.len();
            let mut view = TunnelView { id: c.id.clone(), name: c.name.clone(), relays, ..TunnelView::default() };
            let mut status: HashMap<String, EntryStatus> = HashMap::new();
            if let Some(r) = inner.runners.get(&c.id) {
                let seen = super::lock(&r.seen);
                (view.state, view.message, view.reason) = (seen.state, seen.text.clone(), seen.reason);
                let last = seen.last.as_ref();
                status.extend(last.iter().flat_map(|e| &e.entries).map(|e| (e.route.clone(), e.clone())));
                if let Some(s) = last.and_then(|e| e.stats.as_ref()).filter(|_| seen.state == TunnelState::Connected) {
                    view.paths = s.paths;
                    view.lines = vec![Line { connecting: true, ..Line::default() }; relays];
                    for p in &s.path_stats {
                        if p.rtt_ms > 0.0 && (view.rtt_ms == 0.0 || p.rtt_ms < view.rtt_ms) {
                            view.rtt_ms = p.rtt_ms;
                        }
                        if let Some(l) = view.lines.get_mut((p.id as usize).wrapping_sub(1)) {
                            *l = Line {
                                connecting: p.carrier_connections == 0 && p.errors < 1,
                                connected: p.connected,
                                rtt_ms: p.rtt_ms,
                                sent: p.sent,
                                received: p.received,
                                reconnects: p.carrier_connections.saturating_sub(1),
                            };
                        }
                    }
                    view.details = Some(Details {
                        scheduler: s.scheduler.into(),
                        connections: status.values().map(|e| e.connections).sum(),
                        retransmits: s.retransmits,
                        pending_bytes: s.pending_bytes,
                        reorder_bytes: s.reorder_bytes,
                        reorder_peak: s.reorder_peak,
                    });
                }
            }
            if let Some(message) = bad {
                (view.state, view.message) = (TunnelState::Error, message);
            }
            let own = inner.entries(&c, self.embedded);
            for (e, own) in c.landings.entries.iter().zip(own) {
                let now = status.remove(&e.route).unwrap_or_default();
                let port = own.listen_port;
                view.entries.push(Entry {
                    route: e.route.clone(),
                    name: e.name.clone(),
                    port,
                    panel_port: e.listen_port,
                    connections: now.connections,
                    sent: now.sent,
                    received: now.received,
                    off: inner.state.off.contains(&key(&c.id, &e.route)),
                    problem: if now.port_error.is_empty() { String::new() } else { format!("端口 {port} 被其他程序占用，请换一个") },
                });
            }
            out.tunnels.push(view);
        }
        out
    }
}
