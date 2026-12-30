//! Addresses and ranges, for the proxies the relay trusts.

use std::net::IpAddr;

/// An IP address or a CIDR range (`10.0.0.0/8`), for the proxies the relay
/// trusts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cidr {
    addr: IpAddr,
    prefix: u8,
}

impl Cidr {
    /// True for `0.0.0.0/0` and `::/0`, which match every address.
    pub fn matches_everything(&self) -> bool {
        self.prefix == 0
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.addr, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(net) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(net), IpAddr::V6(ip)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(net) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

impl std::str::FromStr for Cidr {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let (addr, prefix) = match text.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (text, None),
        };
        let addr: IpAddr = addr
            .trim()
            .parse()
            .map_err(|_| format!("{text:?} is not an IP address or a CIDR range"))?;
        let mapped = matches!(addr, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some());
        let canonical = addr.to_canonical();
        // The prefix counts the 96 bits of `::ffff:0:0/96` for a mapped address.
        let max = if mapped {
            128
        } else if canonical.is_ipv4() {
            32
        } else {
            128
        };
        let prefix = match prefix {
            None => max,
            Some(p) => p
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("{text:?} has a bad prefix length"))?,
        };
        // Peers are matched in their IPv4 form, so a mapped range is written
        // as the IPv4 range it covers: `::ffff:10.0.0.0/104` is `10.0.0.0/8`.
        let prefix = if mapped {
            prefix.checked_sub(96).ok_or_else(|| {
                format!("{text:?} is shorter than /96 and cannot be mapped to IPv4")
            })?
        } else {
            prefix
        };
        Ok(Self {
            addr: canonical,
            prefix,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_trusted_proxy_is_an_address_or_a_range() {
        let range: Cidr = "10.1.0.0/16".parse().unwrap();
        assert!(range.contains("10.1.200.3".parse().unwrap()));
        assert!(!range.contains("10.2.0.1".parse().unwrap()));
        let one: Cidr = "172.18.0.2".parse().unwrap();
        assert!(one.contains("172.18.0.2".parse().unwrap()));
        assert!(!one.contains("172.18.0.3".parse().unwrap()));
        let v6: Cidr = "fd00::/8".parse().unwrap();
        assert!(v6.contains("fd12::1".parse().unwrap()));
        // An IPv4 peer seen through a dual-stack socket still matches.
        assert!(one.contains("::ffff:172.18.0.2".parse().unwrap()));
        let mapped: Cidr = "::ffff:10.1.0.0/112".parse().unwrap();
        assert!(mapped.contains("10.1.200.3".parse().unwrap()));
        assert!(mapped.contains("::ffff:10.1.200.3".parse().unwrap()));
        assert!(!mapped.contains("10.2.0.1".parse().unwrap()));
        let mapped_one: Cidr = "::ffff:172.18.0.2".parse().unwrap();
        assert!(mapped_one.contains("172.18.0.2".parse().unwrap()));
        assert!(!mapped_one.contains("172.18.0.3".parse().unwrap()));
        assert!("::ffff:10.0.0.0/80".parse::<Cidr>().is_err());
        assert!("0.0.0.0/0".parse::<Cidr>().unwrap().matches_everything());
        assert!("::/0".parse::<Cidr>().unwrap().matches_everything());
        assert!(!mapped.matches_everything());
        let all: Cidr = "0.0.0.0/0".parse().unwrap();
        assert!(all.contains("203.0.113.9".parse().unwrap()));
        for bad in ["nope", "10.0.0.0/33", "10.0.0.0/x", "::1/129"] {
            assert!(bad.parse::<Cidr>().is_err(), "{bad}");
        }
    }
}
