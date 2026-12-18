//! Dodo's NetHub (github.com/devhawala/dodo): a TCP connection to the hub carrying each
//! Ethernet frame as a 2-byte big-endian length and the frame, as the desktop builds'
//! `network.type = "nethub"` (src/frontend/net.rs). TCP/IP is the program's own small
//! stack (netstack.rs) on the network card.
//!
//! The address comes from DHCP, or from config.toml `network.address` ("a.b.c.d/n") and
//! `network.gateway`. The host in `network.nethub` must be an IPv4 address here (there is no
//! name lookup).
use crate::netstack::{ip_text, Ipv4Config, Stack};
use mesa::agents::NetDevice;
use mesa::clock::Instant;
use std::time::Duration;

/// The wait between attempts to reach the hub again after the connection was lost.
const RECONNECT: Duration = Duration::from_secs(5);

/// "a.b.c.d/n": the address and its network mask.
pub fn parse_cidr(s: &str) -> Option<([u8; 4], [u8; 4])> {
    let (a, n) = s.trim().split_once('/')?;
    let bits: u32 = n.trim().parse().ok().filter(|&b| b <= 32)?;
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    Some((parse_ip(a)?, mask.to_be_bytes()))
}

pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let v: Vec<u8> = s.trim().split('.').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

pub struct NetHub {
    stack: Stack,
    input: Vec<u8>,
    host: [u8; 4],
    port: u16,
    /// the connection is down: since when (the last attempt to reconnect)
    down: Option<Instant>,
}

/// Different on every boot, so that a new connection after a restart does not look like the
/// old one to the hub (local port, initial sequence number, DHCP transaction).
fn seed(mac: [u8; 6]) -> u32 {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: RDTSC exists on every x86-64 processor.
    let t = unsafe { core::arch::x86_64::_rdtsc() };
    #[cfg(not(target_arch = "x86_64"))]
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    (t ^ t >> 32) as u32 ^ u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]])
}

/// Connect to the hub at `host`:`port` through `link` (whose address is `mac`).
pub fn connect(link: Box<dyn NetDevice>, mac: [u8; 6], ip: Option<Ipv4Config>, host: [u8; 4], port: u16) -> Result<NetHub, String> {
    let mut stack = Stack::new(link, mac, ip, seed(mac));
    let cfg = stack.configure(Duration::from_secs(20)).map_err(|e| format!("{e} (set network.address for a static address)"))?;
    eprintln!(
        "net: IPv4 {} mask {}{} ({})",
        ip_text(cfg.address),
        ip_text(cfg.mask),
        cfg.gateway.map(|g| format!(" gateway {}", ip_text(g))).unwrap_or_default(),
        if ip.is_some() { "static" } else { "DHCP" }
    );
    stack.connect(host, port, Duration::from_secs(15)).map_err(|e| format!("NetHub {}:{port}: {e}", ip_text(host)))?;
    eprintln!("net: connected to NetHub {}:{port}", ip_text(host));
    Ok(NetHub { stack, input: Vec::new(), host, port, down: None })
}

impl NetHub {
    /// Run the stack; when the connection is lost, connect again every few seconds (GlobalView
    /// sees a network that dropped frames meanwhile, as on a real Ethernet).
    fn pump(&mut self) {
        self.stack.poll();
        self.input.extend(self.stack.read());
        let closed = self.stack.closed();
        match (closed, self.down) {
            (Some(why), None) => {
                eprintln!("net: NetHub connection {why}; reconnecting");
                self.down = Some(Instant::now());
                self.input.clear();
            }
            (Some(_), Some(t)) if t.elapsed() >= RECONNECT => {
                self.down = Some(Instant::now());
                self.input.clear();
                if let Err(e) = self.stack.open(self.host, self.port) {
                    eprintln!("net: NetHub: {e}");
                }
            }
            (None, Some(_)) if self.stack.established() => {
                eprintln!("net: reconnected to NetHub {}:{}", ip_text(self.host), self.port);
                self.down = None;
            }
            _ => {}
        }
    }
}

impl NetDevice for NetHub {
    fn send(&mut self, frame: &[u8]) -> bool {
        self.pump();
        let mut b = Vec::with_capacity(frame.len() + 2);
        b.extend_from_slice(&(frame.len() as u16).to_be_bytes());
        b.extend_from_slice(frame);
        self.stack.write(&b)
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        self.pump();
        if self.input.len() < 2 {
            return None;
        }
        let n = u16::from_be_bytes([self.input[0], self.input[1]]) as usize;
        if self.input.len() < 2 + n {
            return None;
        }
        let f = self.input[2..2 + n].to_vec();
        self.input.drain(..2 + n);
        Some(f)
    }
}

impl Drop for NetHub {
    fn drop(&mut self) {
        self.stack.abort();
    }
}
