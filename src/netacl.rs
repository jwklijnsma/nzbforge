//! IP allowlist for API keys, `NZBFORGE_API_ALLOWED_IPS` (port of `backend/app/netacl.py`).

use std::net::IpAddr;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Network {
    address: IpAddr,
    prefix: u8,
}

fn bits(address: IpAddr) -> (u128, u8) {
    match address {
        IpAddr::V4(a) => (u32::from(a).into(), 32),
        IpAddr::V6(a) => (a.into(), 128),
    }
}

impl Network {
    /// An address (`192.168.1.10`) or a network (`10.0.0.0/8`).
    pub fn parse(text: &str) -> Option<Self> {
        let (address, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let address: IpAddr = address.parse().ok()?;
        let width = bits(address).1;
        let prefix = match prefix {
            Some(p) => p.parse().ok().filter(|&p| p <= width)?,
            None => width,
        };
        Some(Self { address, prefix })
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let (network, width) = bits(self.address);
        let (ip, ip_width) = bits(ip);
        width == ip_width && (self.prefix == 0 || (network ^ ip) >> (width - self.prefix) == 0)
    }
}

/// The usable entries of a comma or semicolon separated list; the others are logged and skipped.
pub fn parse_list(raw: &str) -> Vec<Network> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .filter_map(|part| {
            let network = Network::parse(part);
            if network.is_none() {
                tracing::warn!("NZBFORGE_API_ALLOWED_IPS: ignoring {part:?}");
            }
            network
        })
        .collect()
}

/// An empty list allows everyone. A list with only unusable entries allows no one.
pub fn allowed(list: &str, ip: &str) -> bool {
    if list.trim().is_empty() {
        return true;
    }
    let Ok(ip) = ip.parse::<IpAddr>() else {
        return false;
    };
    let ip = ip.to_canonical();
    parse_list(list).iter().any(|network| network.contains(ip))
}
