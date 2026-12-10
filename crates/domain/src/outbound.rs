// SPDX-License-Identifier: AGPL-3.0-only
//! Outbound requests to addresses someone else chose (alert webhooks, identity providers): which
//! addresses are never connected to. The caller resolves the name itself, checks every address
//! with [`forbidden_address`] and connects to exactly those (no second lookup).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Addresses Apelora never sends a request to when someone else chose the address (alert
/// webhooks, identity-provider discovery): this computer (loopback, and `0.0.0.0/8`, which reaches
/// it), link-local (`169.254.0.0/16`, `fe80::/10`: cloud metadata services), unspecified,
/// multicast and broadcast. An IPv6 address that carries an IPv4 address counts as that IPv4
/// address ([`embedded_ipv4`]). Private ranges stay allowed.
pub fn forbidden_address(ip: IpAddr) -> bool {
    let ip = match ip {
        IpAddr::V6(v6) => embedded_ipv4(v6).map_or(ip, IpAddr::V4),
        v4 => v4,
    };
    match ip {
        IpAddr::V4(a) => {
            a.is_loopback()
                || a.is_link_local()
                || a.octets()[0] == 0
                || a.is_multicast()
                || a.is_broadcast()
        }
        IpAddr::V6(a) => {
            a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (a.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The IPv4 address an IPv6 address stands for, in the forms that reach an IPv4 host:
/// IPv4-mapped (`::ffff:a.b.c.d`), IPv4-compatible (`::a.b.c.d`, deprecated but still routed by
/// some stacks), NAT64 with the well-known prefix (`64:ff9b::/96`, RFC 6052) and 6to4
/// (`2002:AABB:CCDD::/48`, RFC 3056). Without this, `64:ff9b::a9fe:a9fe` would reach
/// `169.254.169.254` through a NAT64 gateway.
pub fn embedded_ipv4(a: Ipv6Addr) -> Option<Ipv4Addr> {
    if let Some(v4) = a.to_ipv4_mapped() {
        return Some(v4);
    }
    let s = a.segments();
    let o = a.octets();
    let last = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6].iter().all(|x| *x == 0) {
        return Some(last);
    }
    if s[0] == 0x2002 {
        return Some(Ipv4Addr::new(o[2], o[3], o[4], o[5]));
    }
    // `::` and `::1` are themselves unspecified and loopback; their IPv4 readings (0.0.0.0 and
    // 0.0.0.1) are refused all the same.
    if s[..6].iter().all(|x| *x == 0) {
        return Some(last);
    }
    None
}
