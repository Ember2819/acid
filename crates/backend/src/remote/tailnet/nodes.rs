//! Only the local Tailscale daemon supplies destinations. No address ranges,
//! DNS lookups, SSH probes or broadcasts on physical networks.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use socket2::{Domain, Protocol, Socket, TcpKeepalive, Type};
use std::{
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    process::Command,
    time::Duration,
};

pub(super) const PORT: u16 = 47823;
#[derive(Clone, Debug)]
pub(super) struct Node {
    pub id: String,
    pub name: String,
    pub ip: Ipv4Addr,
    pub online: bool,
    pub linux: bool,
}
pub(super) struct Network {
    pub local: Node,
    pub peers: Vec<Node>,
    owner: u64,
}

fn tailscale(args: &[&str]) -> Result<Value> {
    let response = Command::new("/usr/bin/timeout")
        .args(["-k", "1", "3", "tailscale"])
        .args(args)
        .output()?;
    ensure!(
        response.status.success(),
        "Start Tailscale to discover your machines"
    );
    Ok(serde_json::from_slice(&response.stdout)?)
}
pub(super) fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
}
fn untagged(v: &Value) -> bool {
    v["Tags"].is_null() || v["Tags"].as_array().is_some_and(Vec::is_empty)
}
fn node(v: &Value, owner: u64) -> Option<Node> {
    let id = v["ID"].as_str()?;
    if !valid(id)
        || v["UserID"].as_u64() != Some(owner)
        || !untagged(v)
        || v["ShareeNode"] == true
        || v["Expired"] == true
    {
        return None;
    }
    let ip = v["TailscaleIPs"]
        .as_array()?
        .iter()
        .filter_map(|a| a.as_str()?.parse::<Ipv4Addr>().ok())
        .find(|ip| u32::from(*ip) >> 22 == u32::from(Ipv4Addr::new(100, 64, 0, 0)) >> 22)?;
    let name = v["DNSName"]
        .as_str()
        .and_then(|s| s.split('.').next())
        .filter(|s| valid(s))
        .or_else(|| v["HostName"].as_str().filter(|s| valid(s)))
        .unwrap_or(id);
    Some(Node {
        id: id.into(),
        name: name.into(),
        ip,
        online: v["Online"] == true,
        linux: v["OS"] == "linux",
    })
}

impl Network {
    pub fn current() -> Result<Self> {
        Self::parse(&tailscale(&["status", "--json"])?)
    }
    fn parse(v: &Value) -> Result<Self> {
        ensure!(
            v["BackendState"] == "Running",
            "Start Tailscale to discover your machines"
        );
        let owner = v["Self"]["UserID"]
            .as_u64()
            .filter(|n| *n != 0)
            .context("Sign in to Tailscale")?;
        let local =
            node(&v["Self"], owner).context("Use an untagged Tailscale device with IPv4")?;
        let peers = v["Peer"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.values())
            .filter_map(|p| node(p, owner))
            .filter(|p| p.id != local.id && p.ip != local.ip)
            .collect();
        Ok(Self {
            local,
            peers,
            owner,
        })
    }
    pub fn find(&self, host: &str) -> Result<&Node> {
        let name = host.strip_prefix("ts:").unwrap_or(host);
        let mut matches = self.peers.iter().filter(|p| p.id == name || p.name == name);
        let peer = matches.next().context("Device not found on your tailnet")?;
        ensure!(
            matches.next().is_none(),
            "Use the unique Tailscale device ID"
        );
        Ok(peer)
    }
    fn verify(&self, addr: SocketAddr, peer: &Node) -> Result<()> {
        ensure!(addr.ip() == peer.ip, "Unexpected Tailscale address");
        let data = tailscale(&["whois", "--json", "--proto", "tcp", &addr.to_string()])?;
        let node = &data["Node"];
        ensure!(
            node["StableID"].as_str() == Some(&peer.id)
                && node["User"].as_u64() == Some(self.owner)
                && data["UserProfile"]["ID"].as_u64() == Some(self.owner)
                && untagged(node),
            "Tailscale device identity did not match"
        );
        Ok(())
    }
    pub fn incoming(&self, stream: &TcpStream) -> Result<&Node> {
        ensure!(
            stream.local_addr()?.ip() == self.local.ip,
            "Tailscale address changed"
        );
        let addr = stream.peer_addr()?;
        let peer = self
            .peers
            .iter()
            .find(|p| p.ip == addr.ip())
            .context("Unknown device")?;
        self.verify(addr, peer)?;
        Ok(peer)
    }
    pub fn listen(&self) -> Result<TcpListener> {
        let sock = self.socket(PORT)?;
        sock.listen(32)?;
        Ok(sock.into())
    }
    pub fn connect(&self, peer: &Node, probe: bool) -> Result<TcpStream> {
        let sock = self.socket(0)?;
        let addr = SocketAddr::new(peer.ip.into(), PORT);
        sock.connect_timeout(
            &addr.into(),
            Duration::from_millis(if probe { 1100 } else { 5000 }),
        )
        .context("Start Acid sharing on the other machine")?;
        self.verify(addr, peer)?;
        Ok(sock.into())
    }
    fn socket(&self, port: u16) -> Result<Socket> {
        let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        #[cfg(target_os = "macos")]
        sock.bind_device_by_index_v4(Some(tunnel(self.local.ip)?))?;
        #[cfg(target_os = "linux")]
        sock.bind_device(Some(b"tailscale0"))
            .context("Need the tailscale0 network interface")?;
        sock.set_reuse_address(true)?;
        sock.set_tcp_keepalive(
            &TcpKeepalive::new()
                .with_time(Duration::from_secs(12))
                .with_interval(Duration::from_secs(5))
                .with_retries(4),
        )?;
        sock.bind(&SocketAddr::new(self.local.ip.into(), port).into())?;
        Ok(sock)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_own_devices_on_tailscale() {
        let own = json!({"ID":"n0","TailscaleIPs":["100.64.8.1"],"UserID":42});
        let mut other = json!({"ID":"n1","DNSName":"studio.example.ts.net.","UserID":42,"TailscaleIPs":["100.70.8.2"],"Online":true,"OS":"linux"});
        let network = |p: &Value| {
            Network::parse(&json!({"Self":own,"BackendState":"Running","Peer":{"key":p}})).unwrap()
        };
        assert_eq!(network(&other).find("ts:studio").unwrap().id, "n1");
        for (field, value) in [
            ("UserID", json!(51)),
            ("Tags", json!(["tag:web"])),
            ("ID", json!("../")),
            ("TailscaleIPs", json!(["192.168.1.20"])),
            ("Expired", json!(true)),
        ] {
            let mut p = other.clone();
            p[field] = value;
            assert!(network(&p).peers.is_empty());
        }
        other["Online"] = json!(false);
        assert!(!network(&other).peers[0].online);
    }
}

/// Unlike Linux, the name of the macOS tunnel changes on each connection.
/// Pin the socket to the utun that owns the daemon's local IPv4 address.
#[cfg(target_os = "macos")]
fn tunnel(ip: Ipv4Addr) -> Result<std::num::NonZeroU32> {
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs initializes the list on success. The interface names
    // and address pointers are valid until the matching freeifaddrs below.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut next = head;
        let mut index = None;
        while let Some(entry) = next.as_ref() {
            next = entry.ifa_next;
            if !entry.ifa_addr.is_null()
                && (*entry.ifa_addr).sa_family as i32 == libc::AF_INET
                && std::ffi::CStr::from_ptr(entry.ifa_name)
                    .to_bytes()
                    .starts_with(b"utun")
                && (*entry.ifa_addr.cast::<libc::sockaddr_in>())
                    .sin_addr
                    .s_addr
                    .to_ne_bytes()
                    == ip.octets()
            {
                index = std::num::NonZeroU32::new(libc::if_nametoindex(entry.ifa_name));
                break;
            }
        }
        libc::freeifaddrs(head);
        index.context("Cannot find the active Tailscale tunnel")
    }
}
