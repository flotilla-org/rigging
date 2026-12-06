//! Every upstream connection starts here: resolve the name, check each
//! address, and connect to exactly an address that passed, so a name cannot
//! be resolved once for the check and again for the connection.

use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};

use tokio::{net::TcpStream, time::timeout};

use crate::{proxy::Refusal, registry::Target};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Cloud instance metadata, which is never reachable through the proxy.
const METADATA: [IpAddr; 2] =
    [IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)), IpAddr::V6(Ipv6Addr::new(0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254))];

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The client names the destination in its `private` list.
    pub private: bool,
    /// The proxy's configuration lets loopback count as private.
    pub loopback: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Class {
    Public,
    Private,
    Loopback,
    Never,
}

fn classify(address: IpAddr) -> Class {
    let address = address.to_canonical();
    if METADATA.contains(&address) || address.is_unspecified() || address.is_multicast() {
        return Class::Never;
    }
    if address.is_loopback() {
        return Class::Loopback;
    }
    let private = match address {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || v4.is_link_local() || v4.is_broadcast() || (a == 100 && (64..128).contains(&b)) || a == 0
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    };
    if private { Class::Private } else { Class::Public }
}

fn allowed(address: IpAddr, rules: Rules) -> bool {
    match classify(address) {
        Class::Public => true,
        Class::Private => rules.private,
        Class::Loopback => rules.loopback && rules.private,
        Class::Never => false,
    }
}

/// Connects to the first address of `target` that the rules allow and that
/// answers.
pub async fn connect(target: &Target, rules: Rules) -> Result<TcpStream, Refusal> {
    let host = bare(&target.0);
    let resolved: Vec<SocketAddr> = match timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, target.1))).await {
        Ok(Ok(addresses)) => addresses.collect(),
        Ok(Err(_)) => return Err(Refusal::Upstream("dns_error")),
        Err(_) => return Err(Refusal::Upstream("dns_timeout")),
    };
    let candidates: Vec<SocketAddr> = resolved.iter().copied().filter(|address| allowed(address.ip(), rules)).collect();
    if candidates.is_empty() {
        return Err(if resolved.is_empty() { Refusal::Upstream("dns_error") } else { Refusal::Prohibited });
    }
    let mut failure = "destination_unavailable";
    for address in candidates {
        match timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) => failure = connect_error(&error),
            Err(_) => failure = "connection_timeout",
        }
    }
    Err(Refusal::Upstream(failure))
}

fn connect_error(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection_refused",
        io::ErrorKind::TimedOut => "connection_timeout",
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => "destination_ip_unroutable",
        _ => "destination_unavailable",
    }
}

/// An IPv6 literal without its brackets.
pub fn bare(host: &str) -> &str {
    host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_classed_by_what_they_reach() {
        for (address, class) in [
            ("8.8.8.8", Class::Public),
            ("2606:4700::1111", Class::Public),
            ("10.1.2.3", Class::Private),
            ("172.20.0.1", Class::Private),
            ("192.168.1.1", Class::Private),
            ("100.100.1.1", Class::Private),
            ("169.254.1.1", Class::Private),
            ("fd12::1", Class::Private),
            ("fe80::1", Class::Private),
            ("127.0.0.1", Class::Loopback),
            ("::1", Class::Loopback),
            ("::ffff:127.0.0.1", Class::Loopback),
            ("169.254.169.254", Class::Never),
            ("::ffff:169.254.169.254", Class::Never),
            ("fd00:ec2::254", Class::Never),
            ("0.0.0.0", Class::Never),
        ] {
            assert_eq!(classify(address.parse().expect("address")), class, "{address}");
        }
    }
}
