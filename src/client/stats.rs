use super::Link;
use super::run::{LineStatus, Stats};
use std::sync::atomic::Ordering::Relaxed;

impl Link {
    pub fn stats(&self) -> Stats {
        self.session.with(|core, _| {
            let mut lines: Vec<LineStatus> = core
                .carriers
                .iter()
                .map(|c| LineStatus {
                    id: c.id,
                    connected: c.active,
                    sent: c.sent,
                    received: c.received,
                    rtt_ms: if c.active { 1000.0 * c.rtt } else { 0.0 },
                    goodput_bps: 8.0 * c.goodput,
                    errors: c.errors,
                    last_error: c.last_error.clone(),
                    carrier_connections: c.connects,
                })
                .collect();
            lines.sort_by_key(|l| l.id);
            let reorder = core.streams.values().map(|s| s.ahead_bytes()).sum();
            Stats {
                paths: lines.iter().filter(|l| l.connected).count(),
                scheduler: core.effective.name(),
                sent: core.sent,
                received: core.received,
                retransmits: core.retransmits,
                pending_bytes: core.carriers.iter().map(|c| c.outstanding).sum(),
                reorder_bytes: reorder,
                reorder_peak: self.reorder_peak.fetch_max(reorder, Relaxed).max(reorder),
                path_stats: lines,
            }
        })
    }
}
