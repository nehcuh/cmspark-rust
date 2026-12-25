//! Shared public-IP classifier (SSRF defense) usable from both the main
//! `cmspark-native` crate (`transport.rs`) and standalone `browser` crate roots
//! (such as the Unix `headed-chrome` example).

use std::net::IpAddr;

/// Returns `true` iff `ip` is a globally routable public unicast address.
/// Rejects loopback, RFC1918 private ranges, link-local / cloud metadata
/// (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`), benchmarking (`198.18.0.0/15`),
/// multicast/unspecified/documentation ranges, and non-global / embedded IPv6.
pub(crate) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_documentation()
                || a == 0
                || a >= 224
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && matches!(b, 18 | 19)))
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            // Accept globally routed unicast only. Exclude mapped, transition
            // and documentation prefixes rather than interpreting embedded IPs.
            (0x2000..0x4000).contains(&a)
                && !(a == 0x2001 && (b < 0x200 || b == 0xdb8))
                && a != 0x2002
                && a != 0x3fff
        }
    }
}
