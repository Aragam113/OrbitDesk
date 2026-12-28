//! One-hop discovery. A reply is only a candidate, never proof of identity.
use anyhow::{Context, Result, ensure};
use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};
use tokio::{
    net::UdpSocket,
    time::{Instant, timeout_at},
};

pub const QUERY_PORT: u16 = 49870;
pub const DATA_PORT: u16 = 49871;
const QUERY: &[u8] = b"ORBIT/DESK/1?";
const RESPONSE: &[u8] = b"ORBIT/DESK/1!";
#[derive(Clone, Copy)]
pub(crate) struct Service {
    pub port: u16,
    pub query: &'static [u8],
    pub response: &'static [u8],
}
const DESK: Service = Service {
    port: QUERY_PORT,
    query: QUERY,
    response: RESPONSE,
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lan {
    pub name: String,
    pub ip: Ipv4Addr,
    pub mask: Ipv4Addr,
}
impl Lan {
    pub fn contains(&self, peer: Ipv4Addr) -> bool {
        let mask = u32::from(self.mask);
        mask != 0
            && (peer.is_private() || peer.is_link_local())
            && peer != self.ip
            && (u32::from(self.ip) & mask) == (u32::from(peer) & mask)
            && peer != self.broadcast()
            && (u32::from(peer) & !mask) != 0
    }
    pub fn broadcast(&self) -> Ipv4Addr {
        (u32::from(self.ip) | !u32::from(self.mask)).into()
    }
}
pub fn networks() -> Vec<Lan> {
    let mut res = Vec::new();
    if let Ok(ifs) = if_addrs::get_if_addrs() {
        for iface in ifs {
            if let if_addrs::IfAddr::V4(a) = iface.addr
                && (a.ip.is_private() || a.ip.is_link_local())
                && (8..=30).contains(&u32::from(a.netmask).count_ones())
            {
                res.push(Lan {
                    name: iface.name,
                    ip: a.ip,
                    mask: a.netmask,
                });
            }
        }
    }
    res.sort_by_key(|i| {
        let name = i.name.to_ascii_lowercase();
        let virtual_nic = [
            "vpn",
            "tun",
            "virtual",
            "vethernet",
            "tap",
            "wsl",
            "wireguard",
            "tailscale",
            "docker",
            "vbox",
            "hyper-v",
        ]
        .iter()
        .any(|s| name.contains(s));
        (virtual_nic, !i.ip.octets().starts_with(&[192, 168]), i.ip)
    });
    res.dedup_by_key(|n| n.ip);
    res
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub ip: Ipv4Addr,
    pub name: String,
    pub cert: Vec<u8>,
}
impl Candidate {
    fn parse(ip: Ipv4Addr, buf: &[u8], service: Service) -> Option<Self> {
        let b = buf.strip_prefix(service.response)?;
        let len = *b.first()? as usize;
        if !(1..=60).contains(&len) {
            return None;
        }
        let name = std::str::from_utf8(b.get(1..=len)?).ok()?;
        if name.chars().any(|c| c.is_control()) {
            return None;
        }
        let cert = b.get(len + 1..)?;
        if !(128..=1024).contains(&cert.len()) {
            return None;
        }
        Some(Self {
            ip,
            name: name.to_string(),
            cert: cert.to_vec(),
        })
    }
}
/// Distinct clients recently asking for this service on the selected LAN.
/// This is only an ambiguity check. It cannot grant local consent or input.
#[derive(Clone, Default)]
pub struct RecentPeers(std::sync::Arc<std::sync::Mutex<Seen>>);
#[derive(Default)]
struct Seen {
    entries: Vec<(Ipv4Addr, Instant)>,
    overflow: Option<Instant>,
}
impl RecentPeers {
    const WINDOW: Duration = Duration::from_secs(8);
    fn observe(&self, ip: Ipv4Addr, now: Instant) {
        let Ok(mut seen) = self.0.lock() else { return };
        seen.entries
            .retain(|(_, t)| now.saturating_duration_since(*t) < Self::WINDOW);
        if let Some((_, time)) = seen.entries.iter_mut().find(|(peer, _)| *peer == ip) {
            *time = now;
        } else if seen.entries.len() < 12 {
            seen.entries.push((ip, now));
        } else {
            seen.overflow = Some(now);
        }
    }
    pub fn only(&self, ip: Ipv4Addr) -> bool {
        self.only_at(ip, Instant::now())
    }
    fn only_at(&self, ip: Ipv4Addr, now: Instant) -> bool {
        let Ok(seen) = self.0.lock() else {
            return false;
        };
        if seen
            .overflow
            .is_some_and(|t| now.saturating_duration_since(t) < Self::WINDOW)
        {
            return false;
        }
        let mut active = seen
            .entries
            .iter()
            .filter(|(_, t)| now.saturating_duration_since(*t) < Self::WINDOW);
        active.next().is_some_and(|&(addr, t)| {
            addr == ip && now.saturating_duration_since(t) < Duration::from_secs(5)
        }) && active.next().is_none()
    }
}
pub struct Announcer {
    pub peers: RecentPeers,
    socket: UdpSocket,
    reply: Vec<u8>,
    lan: Lan,
    query: &'static [u8],
}
impl Announcer {
    pub async fn bind(lan: Lan, name: &str, cert: &[u8]) -> Result<Self> {
        Self::bind_for(lan, name, cert, DESK).await
    }
    pub(crate) async fn bind_for(
        lan: Lan,
        name: &str,
        cert: &[u8],
        service: Service,
    ) -> Result<Self> {
        ensure!(
            (1..=60).contains(&name.len()) && cert.len() <= 1024,
            "invalid discovery record"
        );
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, service.port))
            .await
            .with_context(|| format!("UDP discovery port {}", service.port))?;
        let mut reply = service.response.to_vec();
        reply.push(name.len() as u8);
        reply.extend_from_slice(name.as_bytes());
        reply.extend_from_slice(cert);
        Ok(Self {
            peers: RecentPeers::default(),
            socket,
            reply,
            lan,
            query: service.query,
        })
    }
    pub async fn serve(&self) -> Result<()> {
        let mut buf = [0; 64];
        let mut window = Instant::now();
        let mut count = 0;
        loop {
            let (n, peer) = self.socket.recv_from(&mut buf).await?;
            let SocketAddr::V4(from) = peer else { continue };
            if &buf[..n] != self.query || !self.lan.contains(*from.ip()) {
                continue;
            }
            self.peers.observe(*from.ip(), Instant::now());
            if window.elapsed() >= Duration::from_secs(1) {
                window = Instant::now();
                count = 0
            }
            if count >= 24 {
                continue;
            }
            count += 1;
            let _ = self.socket.send_to(&self.reply, peer).await;
        }
    }
}
/// Manual IP uses the same certificate exchange on networks with blocked broadcast.
pub async fn scan(target: Option<Ipv4Addr>) -> Result<Vec<Candidate>> {
    scan_for(target, DESK).await
}
pub(crate) async fn scan_for(target: Option<Ipv4Addr>, service: Service) -> Result<Vec<Candidate>> {
    if let Some(ip) = target {
        ensure!(
            ip.is_private() || ip.is_link_local(),
            "only private IPv4 addresses allowed"
        )
    }
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let mut dests = vec![];
    if let Some(ip) = target {
        dests.push(ip)
    } else {
        dests.extend(
            networks()
                .iter()
                .filter(|n| !n.name.to_ascii_lowercase().contains("tun"))
                .map(Lan::broadcast),
        );
        dests.push(Ipv4Addr::BROADCAST);
    }
    let mut result = Vec::new();
    let mut buf = [0; 1200];
    for _ in 0..2 {
        for &ip in &dests {
            let _ = socket
                .send_to(service.query, SocketAddrV4::new(ip, service.port))
                .await;
        }
        let deadline = Instant::now() + Duration::from_millis(450);
        while let Ok(Ok((n, SocketAddr::V4(from)))) =
            timeout_at(deadline, socket.recv_from(&mut buf)).await
        {
            let ip = *from.ip();
            if from.port() != service.port
                || !(ip.is_private() || ip.is_link_local())
                || target.is_some_and(|t| t != ip)
            {
                continue;
            }
            if let Some(c) = Candidate::parse(ip, &buf[..n], service)
                && !result.iter().any(|p: &Candidate| p.ip == ip)
            {
                result.push(c)
            }
            if result.len() >= 12 || (!result.is_empty() && target.is_some()) {
                return Ok(result);
            }
        }
        // For a single result finish both rounds. A slower second peer
        // must not be hidden by the fastest response.
        if result.len() > 1 {
            break;
        }
    }
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_choice_needs_one_fresh_matching_requester() {
        let peers = RecentPeers::default();
        let a = Ipv4Addr::new(192, 168, 0, 4);
        let b = Ipv4Addr::new(192, 168, 0, 5);
        let time = Instant::now();
        assert!(!peers.only_at(a, time));
        peers.observe(a, time);
        peers.observe(a, time);
        assert!(peers.only_at(a, time));
        assert!(!peers.only_at(b, time));
        assert!(!peers.only_at(a, time + Duration::from_secs(5)));
        peers.observe(b, time);
        assert!(!peers.only_at(a, time));
        assert!(!peers.only_at(b, time));
        let next = time + Duration::from_secs(9);
        peers.observe(b, next);
        assert!(peers.only_at(b, next));
        for n in 10..29 {
            peers.observe(Ipv4Addr::new(192, 168, 0, n), next);
        }
        assert!(!peers.only_at(b, next));
    }
    #[test]
    fn subnet_gate() {
        let lan = Lan {
            name: "WiFi".into(),
            ip: Ipv4Addr::new(192, 168, 0, 42),
            mask: Ipv4Addr::new(255, 255, 255, 0),
        };
        assert!(lan.contains(Ipv4Addr::new(192, 168, 0, 41)));
        for ip in [
            "192.168.0.42",
            "192.168.0.0",
            "192.168.0.255",
            "192.168.1.40",
            "10.3.2.1",
            "1.1.1.1",
        ] {
            assert!(!lan.contains(ip.parse().unwrap()));
        }
    }
    #[test]
    fn truncated_discovery_is_ignored() {
        for i in 0..=255 {
            let mut data = RESPONSE.to_vec();
            data.push(i);
            data.extend_from_slice(b"Desk");
            assert!(Candidate::parse(Ipv4Addr::LOCALHOST, &data, DESK).is_none());
        }
    }
}
