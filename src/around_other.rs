//! Only Windows needs this, see around_windows.rs.

use socket2::SockRef;
use std::net::SocketAddr;

pub fn set(_: bool) {}
pub fn prepare(_: &SockRef<'_>, _: SocketAddr) {}
