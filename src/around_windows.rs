//! A proxy client with a TUN device takes the traffic of all programs. The
//! tunnels must not go through it again, so their connections are bound to the
//! network the computer really has.

use socket2::SockRef;
use std::net::{IpAddr, SocketAddr};
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfEntry2, GetIpForwardTable2, GetIpInterfaceEntry, MIB_IF_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW,
};
use windows_sys::Win32::Networking::WinSock::{AF_INET, IP_UNICAST_IF, IPPROTO_IP, setsockopt};

static ON: AtomicBool = AtomicBool::new(false);
/// IF_TYPE_PROP_VIRTUAL: Wintun.
const VIRTUAL: u32 = 53;

/// Makes new connections to relays pass a TUN device, or not any more.
pub fn set(on: bool) {
    ON.store(on, Relaxed);
}

pub fn prepare(s: &SockRef<'_>, to: SocketAddr) {
    let IpAddr::V4(ip) = to.ip() else { return };
    // What proxy cores answer when they look up names themselves, 198.18.0.0/15:
    // only they know the way there.
    let fake = ip.octets()[0] == 198 && ip.octets()[1] & 0xfe == 18;
    if !ON.load(Relaxed) || ip.is_loopback() || fake {
        return;
    }
    if let Some(index) = network() {
        let value = index.to_be();
        // SAFETY: value lives long enough. If this fails, the connection goes
        // the usual way.
        unsafe { setsockopt(s.as_raw_socket() as _, IPPROTO_IP, IP_UNICAST_IF, (&raw const value).cast(), 4) };
    }
}

/// The interface with the best way to the internet that is not a virtual one.
fn network() -> Option<u32> {
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: the table is ours until FreeMibTable and holds NumEntries rows.
    unsafe {
        if GetIpForwardTable2(AF_INET, &mut table) != 0 {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let real = |index| {
            let mut i: MIB_IF_ROW2 = std::mem::zeroed();
            i.InterfaceIndex = index;
            (GetIfEntry2(&mut i) == 0 && i.Type != VIRTUAL && i.OperStatus == 1).then_some(())
        };
        // The metric of a route counts on top of the one of its interface.
        let metric = |index| {
            let mut i: MIB_IPINTERFACE_ROW = std::mem::zeroed();
            (i.Family, i.InterfaceIndex) = (AF_INET, index);
            if GetIpInterfaceEntry(&mut i) == 0 { i.Metric } else { 0 }
        };
        let ways = rows.iter().filter(|r| r.DestinationPrefix.PrefixLength == 0);
        let best = ways.filter(|r| real(r.InterfaceIndex).is_some()).min_by_key(|r| r.Metric + metric(r.InterfaceIndex)).map(|r| r.InterfaceIndex);
        FreeMibTable(table.cast());
        best
    }
}
