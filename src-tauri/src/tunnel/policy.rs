//! Destination checks happen on the computer opening the final TCP socket.
//! Resolve once on that host and connect only to the addresses just checked.
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::net::{TcpStream, lookup_host};

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Policy {
    pub all_hosts: bool,
    pub allowed_hosts: Vec<String>,
}

fn canonical(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.len() > 255
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        || raw.contains(['/', '\\', '@', '?', '#', '%', '*'])
    {
        return None;
    }
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Some(ip.to_string());
    }
    let raw = raw.strip_suffix('.').unwrap_or(raw);
    match url::Host::parse(raw).ok()? {
        url::Host::Domain(name) => {
            if name.is_empty()
                || name.len() > 253
                || name.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
            {
                return None;
            }
            Some(name)
        }
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

fn blocked_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            v4.octets()[0] == 0
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.octets()[0] >= 240
                || v4 == Ipv4Addr::new(168, 63, 129, 16)
                || v4 == Ipv4Addr::new(100, 100, 100, 200)
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4() {
                return blocked_address(v4.into());
            }
            let seg = v6.segments();
            if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return blocked_address(
                    Ipv4Addr::from((u32::from(seg[6]) << 16) | u32::from(seg[7])).into(),
                );
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || v6 == Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x254)
        }
    }
}

fn reserved(name: &str) -> bool {
    name == "localhost"
        || name.ends_with(".localhost")
        || name == "metadata.google.internal"
        || name == "metadata.goog"
        || name.parse::<IpAddr>().is_ok_and(blocked_address)
}

impl Policy {
    pub(crate) fn validated(mut self) -> Result<Self, String> {
        const INVALID: &str = "Enter host names like example.com, *.example.com or a network IP without a URL, path or port. Localhost and metadata addresses are unavailable.";
        if self.allowed_hosts.len() > 128 {
            return Err("Choose up to 128 hosts.".into());
        }
        let mut normalized = Vec::new();
        for item in self.allowed_hosts {
            let raw = item.trim();
            if raw.is_empty() {
                continue;
            }
            let wildcard = raw.strip_prefix("*.");
            let mut name = canonical(wildcard.unwrap_or(raw)).ok_or(INVALID)?;
            if reserved(&name) {
                return Err(INVALID.into());
            }
            if wildcard.is_some() {
                if name.parse::<IpAddr>().is_ok() || !name.contains('.') {
                    return Err(INVALID.into());
                }
                name.insert_str(0, "*.");
            }
            if !normalized.contains(&name) {
                normalized.push(name);
            }
        }
        if !self.all_hosts && normalized.is_empty() {
            return Err("Add at least one allowed host or choose All hosts.".into());
        }
        self.allowed_hosts = normalized;
        Ok(self)
    }

    pub(super) fn destination(&self, raw: &str, port: u16, tls: bool) -> Option<String> {
        if !matches!((tls, port), (true, 443 | 8443) | (false, 80 | 8080)) {
            return None;
        }
        let name = canonical(raw)?;
        if reserved(&name) {
            return None;
        }
        let matches = self.all_hosts
            || self.allowed_hosts.iter().any(|allowed| {
                name == *allowed
                    || allowed.strip_prefix("*.").is_some_and(|base| {
                        name.strip_suffix(base)
                            .is_some_and(|prefix| prefix.ends_with('.'))
                    })
            });
        matches.then_some(name)
    }
}

pub(super) async fn connect(name: &str, port: u16) -> std::io::Result<TcpStream> {
    let endpoints: Vec<SocketAddr> = lookup_host((name, port))
        .await?
        .filter(|a| !blocked_address(a.ip()))
        .take(16)
        .collect();
    if endpoints.is_empty() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    TcpStream::connect(endpoints.as_slice()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grants_use_exact_hosts_and_label_boundaries() {
        let policy = Policy {
            all_hosts: false,
            allowed_hosts: vec![
                "Intranet".into(),
                "*.EXAMPLE.com".into(),
                "192.168.1.4".into(),
                "fd12::1".into(),
                "bücher.example".into(),
            ],
        }
        .validated()
        .unwrap();
        for host in [
            "intranet",
            "INTRANET.",
            "a.b.example.com",
            "192.168.1.4",
            "[fd12::1]",
            "xn--bcher-kva.example",
        ] {
            assert!(policy.destination(host, 443, true).is_some(), "{host}");
        }
        for host in [
            "badexample.com",
            "example.com",
            "example.com.bad",
            "user@intranet",
            "a.example.com#bar",
            "192.168.1.40",
        ] {
            assert!(policy.destination(host, 443, true).is_none(), "{host}");
        }
        assert!(Policy::default().validated().is_err());
        for rule in [
            "*",
            "*.net",
            "https://example.com",
            "foo:80",
            "x/y",
            "*.127.0.0.1",
            "foo.*.com",
            "*evil.org",
        ] {
            assert!(
                Policy {
                    all_hosts: false,
                    allowed_hosts: vec![rule.into()]
                }
                .validated()
                .is_err(),
                "{rule}"
            );
        }
    }

    #[test]
    fn even_all_hosts_excludes_special_addresses_and_non_web_ports() {
        let policy = Policy {
            all_hosts: true,
            ..Default::default()
        };
        for host in [
            "localhost",
            "LOCALHOST.",
            "127.1",
            "2130706433",
            "[::ffff:127.0.0.1]",
            "[::1]",
            "::",
            "0.0.0.0",
            "169.254.169.254",
            "fd00:ec2::254",
            "[fe80::1]",
            "metadata.google.internal",
            "224.0.0.1",
        ] {
            assert!(policy.destination(host, 443, true).is_none(), "{host}");
        }
        assert!(policy.destination("host", 22, true).is_none());
        assert!(policy.destination("host", 443, false).is_none());
        assert!(policy.destination("host", 8080, false).is_some());
        assert!(policy.destination("host", 8443, true).is_some());
    }
}
