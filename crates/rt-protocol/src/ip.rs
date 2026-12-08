//! IP del cliente y anonimización.
//!
//! `anonymize`, `is_global` y sus pruebas vienen de glitchtip-rust 0.12.0 (`crates/gt-ingest/src/ip.rs`, MIT; ver
//! NOTICE.md), que porta `get_ip_address` de GlitchTip y `anonymizeip.anonymize_ip`. La elección de la IP es propia:
//! se usa la de la conexión y, solo si la conexión viene de un proxy local (loopback o red privada), la de
//! `X-Forwarded-For`, tomando de derecha a izquierda la primera que no sea local.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

fn unmap(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Un proxy de confianza: loopback, red privada, enlace local o CGNAT (lo que no es global).
fn is_local_proxy(ip: &IpAddr) -> bool {
    !is_global(ip)
}

fn parse_entry(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    if let Some(rest) = entry.strip_prefix('[') {
        return rest
            .split(']')
            .next()?
            .parse::<Ipv6Addr>()
            .ok()
            .map(|v6| unmap(IpAddr::V6(v6)));
    }
    if let Ok(ip) = entry.parse::<IpAddr>() {
        return Some(unmap(ip));
    }
    entry.split(':').next()?.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
}

/// IP del cliente para el evento: solo si es globalmente enrutable, y anonimizada si `scrub`.
pub fn client_ip(peer: Option<IpAddr>, forwarded_for: Option<&str>, scrub: bool) -> Option<String> {
    let mut ip = unmap(peer?);
    if is_local_proxy(&ip)
        && let Some(xff) = forwarded_for
    {
        let hops: Option<Vec<IpAddr>> = xff.split(',').map(parse_entry).collect();
        if let Some(hops) = hops.filter(|h| !h.is_empty()) {
            ip = hops
                .iter()
                .rev()
                .find(|h| !is_local_proxy(h))
                .copied()
                .unwrap_or(hops[0]);
        }
    }
    if !is_global(&ip) {
        return None;
    }
    Some(if scrub { anonymize(ip) } else { ip }.to_string())
}

/// `anonymize_ip` with the library defaults: IPv4 keeps /24 (last octet
/// zeroed); IPv6 keeps /64. Output is the canonical (compressed) form.
pub fn anonymize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mut octets = v4.octets();
            octets[3] = 0;
            IpAddr::V4(Ipv4Addr::from(octets))
        }
        IpAddr::V6(v6) => {
            let masked = u128::from(v6) & (u128::MAX << 64);
            IpAddr::V6(Ipv6Addr::from(masked))
        }
    }
}

/// Python `ipaddress.is_global` (the subset that matters for real traffic).
///
/// Behaviors verified against CPython 3.14's `ipaddress` module — notably
/// IPv4 multicast (224/4) and 192.88.99/24 *are* global there, as are
/// 5f00::/16 and IPv6 multicast (ff00::/8).
pub fn is_global(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => ipv4_is_global(*v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            // Python delegates ::ffff:0:0/96 to the embedded IPv4 address.
            Some(v4) => ipv4_is_global(v4),
            None => ipv6_is_global(*v6),
        },
    }
}

fn ipv4_is_global(ip: Ipv4Addr) -> bool {
    // Global exceptions carved out of 192.0.0.0/24 (port control protocol
    // anycast and traversal-using-relays anycast).
    if ip == Ipv4Addr::new(192, 0, 0, 9) || ip == Ipv4Addr::new(192, 0, 0, 10) {
        return true;
    }
    let [a, b, c, _] = ip.octets();
    let not_global = a == 0 // 0.0.0.0/8 "this network"
        || a == 10 // 10.0.0.0/8 private
        || (a == 100 && (b & 0xc0) == 64) // 100.64.0.0/10 shared (CGNAT)
        || a == 127 // 127.0.0.0/8 loopback
        || (a == 169 && b == 254) // 169.254.0.0/16 link-local
        || (a == 172 && (b & 0xf0) == 16) // 172.16.0.0/12 private
        || (a == 192 && b == 0 && (c == 0 || c == 2)) // 192.0.0.0/24 + 192.0.2.0/24 (TEST-NET-1)
        || (a == 192 && b == 168) // 192.168.0.0/16 private
        || (a == 198 && (b & 0xfe) == 18) // 198.18.0.0/15 benchmarking
        || (a == 198 && b == 51 && c == 100) // 198.51.100.0/24 (TEST-NET-2)
        || (a == 203 && b == 0 && c == 113) // 203.0.113.0/24 (TEST-NET-3)
        || a >= 240; // 240.0.0.0/4 reserved, incl. 255.255.255.255/32
    !not_global
}

fn ipv6_is_global(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let n = u128::from(ip);
    if n <= 1 {
        return false; // ::/128 unspecified, ::1/128 loopback
    }
    if s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1 {
        return false; // 64:ff9b:1::/48 local-use NAT64
    }
    if s[0] == 0x100 && s[1] == 0 && s[2] == 0 && s[3] == 0 {
        return false; // 100::/64 discard-only
    }
    if s[0] == 0x2001 && s[1] < 0x200 {
        // 2001::/23 IETF protocol assignments, minus the registry's global
        // exceptions.
        return n == u128::from(Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 1)) // PCP anycast
            || n == u128::from(Ipv6Addr::new(0x2001, 1, 0, 0, 0, 0, 0, 2)) // NAT traversal anycast
            || s[1] == 3 // 2001:3::/32 AMT
            || (s[1] == 4 && s[2] == 0x112) // 2001:4:112::/48 AS112-v6
            || (0x20..=0x3f).contains(&s[1]); // 2001:20::/28 + 2001:30::/28
    }
    if s[0] == 0x2001 && s[1] == 0xdb8 {
        return false; // 2001:db8::/32 documentation (outside 2001::/23)
    }
    if s[0] == 0x2002 {
        return false; // 2002::/16 6to4
    }
    if s[0] == 0x3fff && s[1] < 0x1000 {
        return false; // 3fff::/20 documentation
    }
    if (s[0] & 0xfe00) == 0xfc00 {
        return false; // fc00::/7 unique-local
    }
    if (s[0] & 0xffc0) == 0xfe80 {
        return false; // fe80::/10 link-local
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymize_matches_anonymizeip_defaults() {
        let cases = [
            ("192.168.13.130", "192.168.13.0"),
            ("8.8.8.8", "8.8.8.0"),
            ("2001:db8:85a3:1234:8a2e:370:7334:abcd", "2001:db8:85a3:1234::"),
            ("2600:1f18::1", "2600:1f18::"),
            // Mapped form: the whole prefix is above bit 64, so it zeroes out.
            ("::ffff:1.2.3.4", "::"),
        ];
        for (input, expected) in cases {
            let ip: IpAddr = input.parse().unwrap();
            assert_eq!(anonymize(ip).to_string(), expected, "anonymize({input})");
        }
    }

    #[test]
    fn is_global_ipv4_parity() {
        let global = [
            "8.8.8.8",
            "1.1.1.1",
            "224.0.0.1", // multicast is global in Python
            "239.255.255.255",
            "192.0.0.9",   // exception inside 192.0.0.0/24
            "192.0.0.10",  // exception inside 192.0.0.0/24
            "192.88.99.1", // no longer private in CPython 3.14
            "172.32.0.0",
            "172.15.255.255",
            "100.128.0.0",
            "198.17.255.255",
            "192.169.0.0",
            "11.0.0.0",
            "9.255.255.255",
        ];
        let not_global = [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.255",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.5",
            "192.0.0.170",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "240.0.0.1",
            "255.255.255.255",
        ];
        for a in global {
            assert!(is_global(&a.parse().unwrap()), "{a} should be global");
        }
        for a in not_global {
            assert!(!is_global(&a.parse().unwrap()), "{a} should not be global");
        }
    }

    #[test]
    fn is_global_ipv6_parity() {
        let global = [
            "2600::",
            "2600:1f18::1",
            "fec0::1",      // just past fe80::/10
            "100:0:0:1::1", // just past 100::/64
            "64:ff9b::1",   // NAT64 well-known prefix (only 64:ff9b:1::/48 is local)
            "4000::1",
            "5f00::1", // SRv6 block is global in CPython 3.14
            "5eff::1",
            "2001:1::1", // PCP anycast exception
            "2001:1::2", // NAT traversal exception
            "2001:3::1",
            "2001:4:112::1",
            "2001:20::1",
            "2001:2f::1",
            "2001:30::1",
            "2001:3f::1",
            "2001:200::1", // just past 2001::/23
            "ff02::1",     // multicast is global in Python
            "ff0e::1",
            "6666::1",
            "2620:fe::fe",
            "::ffff:8.8.8.8", // mapped: delegates to the IPv4 rules
        ];
        let not_global = [
            "::",
            "::1",
            "64:ff9b:1::1",
            "100::1",
            "2001::1",
            "2001:1::3",
            "2001:2::1",
            "2001:4:113::1",
            "2001:10::1",
            "2001:40::1",
            "2001:db8::1",
            "2001:1ff::1",
            "2002::1",
            "3fff::1",
            "3fff:fff::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "febf::1",
            "::ffff:10.0.0.1", // mapped private
        ];
        for a in global {
            assert!(is_global(&a.parse().unwrap()), "{a} should be global");
        }
        for a in not_global {
            assert!(!is_global(&a.parse().unwrap()), "{a} should not be global");
        }
    }

    #[test]
    fn forwarded_for_only_from_a_local_proxy() {
        let local: IpAddr = "127.0.0.1".parse().unwrap();
        let docker: IpAddr = "172.18.0.1".parse().unwrap();
        let public: IpAddr = "8.8.8.8".parse().unwrap();
        assert_eq!(
            client_ip(Some(local), Some("9.9.9.9"), false).as_deref(),
            Some("9.9.9.9")
        );
        assert_eq!(
            client_ip(Some(docker), Some("9.9.9.9, 10.0.0.2"), true).as_deref(),
            Some("9.9.9.0")
        );
        // El cliente puede inventar la parte izquierda; se toma la última no local.
        assert_eq!(
            client_ip(Some(local), Some("1.1.1.1, 9.9.9.9"), false).as_deref(),
            Some("9.9.9.9")
        );
        // Un cliente directo no puede falsear su IP.
        assert_eq!(
            client_ip(Some(public), Some("9.9.9.9"), false).as_deref(),
            Some("8.8.8.8")
        );
        assert_eq!(client_ip(Some(local), None, false), None);
        assert_eq!(client_ip(Some(local), Some("banana, 9.9.9.9"), false), None);
        assert_eq!(
            client_ip(Some("::ffff:8.8.4.4".parse().unwrap()), None, false).as_deref(),
            Some("8.8.4.4")
        );
        assert_eq!(
            client_ip(Some(local), Some("[2600:1f18::1]:443"), false).as_deref(),
            Some("2600:1f18::1")
        );
    }
}
