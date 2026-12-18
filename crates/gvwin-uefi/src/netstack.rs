//! A small IPv4 stack over an Ethernet link, enough for Dodo's NetHub and network printers:
//! ARP, DHCP (or a static address), ICMP echo replies and TCP client connections. The firmware's own
//! TCP/IP is often absent (OVMF builds without it, PCs whose "network stack" setup option is
//! off), while the network card's Simple Network Protocol is there.
//!
//! Everything runs when the stack is polled; there are no threads or interrupts.
use mesa::agents::NetDevice;
use mesa::clock::Instant;
use std::time::Duration;

const ETH_IP: u16 = 0x0800;
const ETH_ARP: u16 = 0x0806;
const BROADCAST: [u8; 6] = [0xff; 6];
const MSS: usize = 1460;
const WINDOW: u16 = 65535;
/// Retransmissions of the same data without an acknowledgement before the connection is
/// given up (1 + 2 + 4 + 8 + 8 ... seconds: about a minute).
const MAX_RETRANSMITS: u32 = 10;
/// SYNs, and ARP requests for the next hop, before a connection attempt fails.
const MAX_SYNS: u32 = 6;
const MAX_ARPS: u32 = 10;
/// Data queued for the peer beyond this is refused (the peer is not reading it).
const MAX_QUEUED: usize = 512 * 1024;

const FIN: u8 = 0x01;
const SYN: u8 = 0x02;
const RST: u8 = 0x04;
const PSH: u8 = 0x08;
const ACK: u8 = 0x10;

pub fn checksum(chunks: &[&[u8]]) -> u16 {
    let mut sum = 0u32;
    let mut odd: Option<u8> = None;
    for c in chunks {
        for &b in c.iter() {
            match odd.take() {
                Some(h) => sum += u16::from_be_bytes([h, b]) as u32,
                None => odd = Some(b),
            }
        }
    }
    if let Some(h) = odd {
        sum += (h as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn be16(b: &[u8], o: usize) -> u16 {
    u16::from_be_bytes([b[o], b[o + 1]])
}
fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn ip4(b: &[u8], o: usize) -> [u8; 4] {
    [b[o], b[o + 1], b[o + 2], b[o + 3]]
}

/// "a.b.c.d".
pub fn parse_ip(s: &str) -> Option<[u8; 4]> {
    let v: Vec<u8> = s.trim().split('.').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    v.try_into().ok()
}

/// A stack shared by its users (the NetHub connection, network printing).
pub type Shared = std::rc::Rc<std::cell::RefCell<Stack>>;

pub fn ip_text(a: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4Config {
    pub address: [u8; 4],
    pub mask: [u8; 4],
    pub gateway: Option<[u8; 4]>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum TcpState {
    /// waiting for the next hop's Ethernet address
    Resolving,
    SynSent,
    Established,
    Closed,
}

struct Tcp {
    remote: [u8; 4],
    hop: [u8; 4],
    remote_mac: [u8; 6],
    lport: u16,
    rport: u16,
    state: TcpState,
    iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    rcv_nxt: u32,
    peer_window: u32,
    peer_mss: usize,
    /// data from snd_una on; the first snd_nxt - snd_una bytes have been sent
    out: Vec<u8>,
    rx: Vec<u8>,
    last_tx: Instant,
    rto: Duration,
    /// retransmissions (or SYNs, ARP requests) since the peer last made progress
    retries: u32,
    why: String,
    /// FIN after the queued data (finish), and the peer's FIN
    fin: bool,
    peer_fin: bool,
}

/// A TCP connection of a stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sock(usize);

impl Tcp {
    fn close(&mut self, why: &str) {
        self.state = TcpState::Closed;
        self.why = why.into();
    }
}

pub struct Stack {
    link: Box<dyn NetDevice>,
    mac: [u8; 6],
    pub config: Option<Ipv4Config>,
    arp: Vec<([u8; 4], [u8; 6])>,
    dhcp: Option<Dhcp>,
    tcp: Vec<Option<Tcp>>,
    ip_id: u16,
    seed: u32,
    /// the DHCP lease: server, when it was granted, its length (renewed at half time)
    lease: Option<([u8; 4], Instant, Duration)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DhcpState {
    Discovering,
    Requesting { offered: [u8; 4], server: [u8; 4] },
    /// extending the lease of the address in use (RFC 2131 4.4.5, broadcast as in REBINDING)
    Renewing { address: [u8; 4] },
}

struct Dhcp {
    xid: u32,
    state: DhcpState,
    mask: [u8; 4],
    router: Option<[u8; 4]>,
    sent: Option<Instant>,
}

impl Stack {
    pub fn new(
        link: Box<dyn NetDevice>,
        mac: [u8; 6],
        config: Option<Ipv4Config>,
        seed: u32,
    ) -> Stack {
        Stack {
            link,
            mac,
            config,
            arp: Vec::new(),
            dhcp: None,
            tcp: Vec::new(),
            ip_id: seed as u16,
            seed: seed | 1,
            lease: None,
        }
    }

    fn random(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        self.seed
    }

    fn eth(&mut self, dst: [u8; 6], kind: u16, payload: &[u8]) {
        let mut f = Vec::with_capacity(14 + payload.len().max(46));
        f.extend_from_slice(&dst);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(&kind.to_be_bytes());
        f.extend_from_slice(payload);
        if f.len() < 60 {
            f.resize(60, 0);
        }
        self.link.send(&f);
    }

    fn my_ip(&self) -> [u8; 4] {
        self.config.map_or([0; 4], |c| c.address)
    }

    fn ipv4(&mut self, dst_mac: [u8; 6], dst: [u8; 4], proto: u8, payload: &[u8]) {
        self.ip_id = self.ip_id.wrapping_add(1);
        let mut h = [0u8; 20];
        h[0] = 0x45;
        h[2..4].copy_from_slice(&((20 + payload.len()) as u16).to_be_bytes());
        h[4..6].copy_from_slice(&self.ip_id.to_be_bytes());
        h[6] = 0x40;
        h[8] = 64;
        h[9] = proto;
        h[12..16].copy_from_slice(&self.my_ip());
        h[16..20].copy_from_slice(&dst);
        let c = checksum(&[&h]);
        h[10..12].copy_from_slice(&c.to_be_bytes());
        let mut p = h.to_vec();
        p.extend_from_slice(payload);
        self.eth(dst_mac, ETH_IP, &p);
    }

    fn arp(&mut self, oper: u16, tha: [u8; 6], tpa: [u8; 4], dst: [u8; 6]) {
        let mut a = Vec::with_capacity(28);
        a.extend_from_slice(&[0, 1, 8, 0, 6, 4]);
        a.extend_from_slice(&oper.to_be_bytes());
        a.extend_from_slice(&self.mac);
        a.extend_from_slice(&self.my_ip());
        a.extend_from_slice(&tha);
        a.extend_from_slice(&tpa);
        self.eth(dst, ETH_ARP, &a);
    }

    /// The next hop for `dst`: itself on the local network, else the gateway.
    fn next_hop(&self, dst: [u8; 4]) -> Option<[u8; 4]> {
        let c = self.config?;
        let local = (0..4).all(|i| dst[i] & c.mask[i] == c.address[i] & c.mask[i]);
        if local {
            Some(dst)
        } else {
            c.gateway
        }
    }

    fn arp_lookup(&self, ip: [u8; 4]) -> Option<[u8; 6]> {
        self.arp.iter().find(|e| e.0 == ip).map(|e| e.1)
    }

    /// Process what arrived and run the timers.
    pub fn poll(&mut self) {
        for _ in 0..64 {
            let Some(f) = self.link.recv() else { break };
            self.frame(&f);
        }
        self.timers();
    }

    fn frame(&mut self, f: &[u8]) {
        if f.len() < 14 {
            return;
        }
        let src_mac: [u8; 6] = f[6..12].try_into().unwrap();
        let p = &f[14..];
        match be16(f, 12) {
            ETH_ARP if p.len() >= 28 => {
                let (oper, spa, tpa) = (be16(p, 6), ip4(p, 14), ip4(p, 24));
                let sha: [u8; 6] = p[8..14].try_into().unwrap();
                if spa != [0; 4] {
                    self.arp.retain(|e| e.0 != spa);
                    self.arp.push((spa, sha));
                    for t in self.tcp.iter_mut().flatten().filter(|t| t.state == TcpState::Resolving && t.hop == spa) {
                        t.last_tx = Instant::now() - Duration::from_secs(10);
                    }
                }
                if oper == 1 && self.config.is_some() && tpa == self.my_ip() {
                    self.arp(2, sha, spa, sha);
                }
            }
            ETH_IP if p.len() >= 20 && p[0] >> 4 == 4 => {
                let ihl = ((p[0] & 15) as usize) * 4;
                let total = (be16(p, 2) as usize).min(p.len());
                if ihl < 20 || total < ihl || be16(p, 6) & 0x3fff != 0 || checksum(&[&p[..ihl]]) != 0 {
                    return; // malformed, damaged or a fragment
                }
                let (src, dst, proto) = (ip4(p, 12), ip4(p, 16), p[9]);
                let body = &p[ihl..total];
                let for_us = self.config.is_some_and(|c| c.address == dst);
                match proto {
                    17 if body.len() >= 8 && be16(body, 2) == 68 => self.dhcp_reply(&body[8..]),
                    1 if for_us && body.len() >= 8 && body[0] == 8 => {
                        // echo request -> echo reply
                        let mut r = body.to_vec();
                        r[0] = 0;
                        r[2..4].fill(0);
                        let c = checksum(&[&r]);
                        r[2..4].copy_from_slice(&c.to_be_bytes());
                        self.ipv4(src_mac, src, 1, &r);
                    }
                    6 if for_us && body.len() >= 20 => {
                        let len = (body.len() as u16).to_be_bytes();
                        if checksum(&[&src, &dst, &[0, 6], &len, body]) == 0 {
                            self.tcp_segment(src, body);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------------------- DHCP

    fn dhcp_send(&mut self) {
        let Some(d) = self.dhcp.as_mut() else { return };
        let mut m = vec![0u8; 240];
        m[0] = 1;
        m[1] = 1;
        m[2] = 6;
        m[4..8].copy_from_slice(&d.xid.to_be_bytes());
        m[10] = 0x80; // replies broadcast: there may be no address yet
        m[28..34].copy_from_slice(&self.mac);
        m[236..240].copy_from_slice(&[99, 130, 83, 99]);
        let renewing = matches!(d.state, DhcpState::Renewing { .. });
        match d.state {
            DhcpState::Discovering => m.extend_from_slice(&[53, 1, 1]),
            DhcpState::Renewing { address } => {
                // ciaddr, and no requested address or server identifier
                m[12..16].copy_from_slice(&address);
                m.extend_from_slice(&[53, 1, 3]);
            }
            DhcpState::Requesting { offered, server } => {
                m.extend_from_slice(&[53, 1, 3, 50, 4]);
                m.extend_from_slice(&offered);
                m.extend_from_slice(&[54, 4]);
                m.extend_from_slice(&server);
            }
        }
        m.extend_from_slice(&[55, 3, 1, 3, 6, 255]);
        d.sent = Some(Instant::now());
        let mut udp = Vec::with_capacity(8 + m.len());
        udp.extend_from_slice(&68u16.to_be_bytes());
        udp.extend_from_slice(&67u16.to_be_bytes());
        udp.extend_from_slice(&((8 + m.len()) as u16).to_be_bytes());
        udp.extend_from_slice(&[0, 0]);
        udp.extend_from_slice(&m);
        if renewing {
            // from the address in use, to everyone
            self.ipv4(BROADCAST, [255; 4], 17, &udp);
        } else {
            // from 0.0.0.0 to everyone
            let saved = self.config.take();
            self.ipv4(BROADCAST, [255; 4], 17, &udp);
            self.config = saved;
        }
    }

    fn dhcp_reply(&mut self, m: &[u8]) {
        let Some(d) = self.dhcp.as_ref() else { return };
        if m.len() < 240 || m[0] != 2 || be32(m, 4) != d.xid || m[236..240] != [99, 130, 83, 99] {
            return;
        }
        let yiaddr = ip4(m, 16);
        let (mut kind, mut server, mut mask, mut router, mut lease) = (0u8, None, None, None, None);
        let mut i = 240;
        while i + 1 < m.len() && m[i] != 255 {
            if m[i] == 0 {
                i += 1;
                continue;
            }
            let (code, len) = (m[i], m[i + 1] as usize);
            let v = &m[(i + 2).min(m.len())..(i + 2 + len).min(m.len())];
            match code {
                53 if !v.is_empty() => kind = v[0],
                54 if v.len() >= 4 => server = Some(ip4(v, 0)),
                1 if v.len() >= 4 => mask = Some(ip4(v, 0)),
                3 if v.len() >= 4 => router = Some(ip4(v, 0)),
                51 if v.len() >= 4 => lease = Some(be32(v, 0)),
                _ => {}
            }
            i += 2 + len;
        }
        let d = self.dhcp.as_mut().unwrap();
        match (d.state, kind) {
            (DhcpState::Discovering, 2) => {
                d.state = DhcpState::Requesting {
                    offered: yiaddr,
                    server: server.unwrap_or([0; 4]),
                };
                d.mask = mask.unwrap_or([255, 255, 255, 0]);
                d.router = router;
                self.dhcp_send();
            }
            (DhcpState::Requesting { offered, server: s }, 5) if offered == yiaddr => {
                let (m, r) = (mask.unwrap_or(d.mask), router.or(d.router));
                self.config = Some(Ipv4Config {
                    address: yiaddr,
                    mask: m,
                    gateway: r,
                });
                self.dhcp = None;
                self.set_lease(server.unwrap_or(s), lease);
            }
            (DhcpState::Renewing { address }, 5) if address == yiaddr => {
                self.dhcp = None;
                self.set_lease(server.unwrap_or([0; 4]), lease);
            }
            (DhcpState::Requesting { .. } | DhcpState::Renewing { .. }, 6) => {
                // refused: a new address (the old one is used until there is one)
                eprintln!("net: DHCP refused the address; asking for a new one");
                d.state = DhcpState::Discovering;
                d.xid = d.xid.wrapping_add(0x9e37_79b9);
                self.dhcp_send();
            }
            _ => {}
        }
    }

    /// Note the lease just granted (none or 0xffffffff: infinite).
    fn set_lease(&mut self, server: [u8; 4], secs: Option<u32>) {
        self.lease = secs
            .filter(|&s| s != u32::MAX)
            .map(|s| (server, Instant::now(), Duration::from_secs(s.max(60) as u64)));
    }

    /// Ask to extend the lease (at half its time, then every minute until it is extended).
    fn renew(&mut self) {
        let Some(c) = self.config else { return };
        let xid = self.random();
        self.dhcp = Some(Dhcp {
            xid,
            state: DhcpState::Renewing { address: c.address },
            mask: c.mask,
            router: c.gateway,
            sent: None,
        });
        self.dhcp_send();
    }

    /// An address: the static one, or one by DHCP (waiting up to `timeout`).
    pub fn configure(&mut self, timeout: Duration) -> Result<Ipv4Config, String> {
        if let Some(c) = self.config {
            // announce it (gratuitous ARP)
            self.arp(1, [0; 6], c.address, BROADCAST);
            return Ok(c);
        }
        let xid = self.random();
        self.dhcp = Some(Dhcp {
            xid,
            state: DhcpState::Discovering,
            mask: [255, 255, 255, 0],
            router: None,
            sent: None,
        });
        self.dhcp_send();
        let t = Instant::now();
        while t.elapsed() < timeout {
            self.poll();
            if let Some(c) = self.config {
                return Ok(c);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        self.dhcp = None;
        Err("no answer from a DHCP server".into())
    }

    // -------------------------------------------------------------------------------- TCP

    fn tcp_send(&mut self, sock: Sock, flags: u8, seq: u32, data: &[u8], mss_option: bool) {
        let Some(t) = self.tcp.get(sock.0).and_then(|t| t.as_ref()) else { return };
        let (remote, rmac, lport, rport, ack) =
            (t.remote, t.remote_mac, t.lport, t.rport, t.rcv_nxt);
        let hl = if mss_option { 24 } else { 20 };
        let mut s = vec![0u8; hl];
        s[0..2].copy_from_slice(&lport.to_be_bytes());
        s[2..4].copy_from_slice(&rport.to_be_bytes());
        s[4..8].copy_from_slice(&seq.to_be_bytes());
        s[8..12].copy_from_slice(&(if flags & ACK != 0 { ack } else { 0 }).to_be_bytes());
        s[12] = ((hl / 4) as u8) << 4;
        s[13] = flags;
        s[14..16].copy_from_slice(&WINDOW.to_be_bytes());
        if mss_option {
            s[20..24].copy_from_slice(&[2, 4, (MSS >> 8) as u8, MSS as u8]);
        }
        s.extend_from_slice(data);
        let me = self.my_ip();
        let len = (s.len() as u16).to_be_bytes();
        let c = checksum(&[&me, &remote, &[0, 6], &len, &s]);
        s[16..18].copy_from_slice(&c.to_be_bytes());
        self.ipv4(rmac, remote, 6, &s);
    }

    fn sock(&self, sock: Sock) -> Option<&Tcp> {
        self.tcp.get(sock.0).and_then(|t| t.as_ref())
    }

    fn sock_mut(&mut self, sock: Sock) -> Option<&mut Tcp> {
        self.tcp.get_mut(sock.0).and_then(|t| t.as_mut())
    }

    /// Start opening a TCP connection (ARP, then SYN, as the stack is polled).
    pub fn open(&mut self, remote: [u8; 4], port: u16) -> Result<Sock, String> {
        let hop = self.next_hop(remote).ok_or("no route (no gateway for that address)")?;
        let iss = self.random();
        let lport = loop {
            let p = 49152 + (self.random() % 16000) as u16;
            if !self.tcp.iter().flatten().any(|t| t.lport == p) {
                break p;
            }
        };
        let t = Tcp {
            remote,
            hop,
            remote_mac: [0; 6],
            lport,
            rport: port,
            state: TcpState::Resolving,
            iss,
            snd_una: iss,
            snd_nxt: iss.wrapping_add(1),
            rcv_nxt: 0,
            peer_window: 0,
            peer_mss: 536,
            out: Vec::new(),
            rx: Vec::new(),
            last_tx: Instant::now() - Duration::from_secs(10),
            rto: Duration::from_secs(1),
            retries: 0,
            why: String::new(),
            fin: false,
            peer_fin: false,
        };
        let sock = match self.tcp.iter().position(|t| t.is_none()) {
            Some(i) => {
                self.tcp[i] = Some(t);
                Sock(i)
            }
            None => {
                self.tcp.push(Some(t));
                Sock(self.tcp.len() - 1)
            }
        };
        self.timers();
        Ok(sock)
    }

    /// Open a TCP connection, waiting up to `timeout`.
    pub fn connect(&mut self, remote: [u8; 4], port: u16, timeout: Duration) -> Result<Sock, String> {
        let sock = self.open(remote, port)?;
        let t = Instant::now();
        while t.elapsed() < timeout {
            self.poll();
            if self.established(sock) {
                return Ok(sock);
            }
            if let Some(why) = self.closed(sock) {
                self.release(sock);
                return Err(why);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let what = self.pending(sock).unwrap_or_else(|| "no answer to the connection request".into());
        self.release(sock);
        Err(what)
    }

    /// What an unfinished connection attempt is waiting for.
    pub fn pending(&self, sock: Sock) -> Option<String> {
        match self.sock(sock) {
            Some(t) if t.state == TcpState::Resolving => Some(format!("{} does not answer ARP", ip_text(t.hop))),
            Some(t) if t.state == TcpState::SynSent => Some("no answer to the connection request".into()),
            _ => None,
        }
    }

    fn tcp_segment(&mut self, src: [u8; 4], s: &[u8]) {
        let Some(i) = self
            .tcp
            .iter()
            .position(|t| t.as_ref().is_some_and(|t| src == t.remote && be16(s, 0) == t.rport && be16(s, 2) == t.lport))
        else {
            return;
        };
        let sock = Sock(i);
        let t = self.tcp[i].as_mut().unwrap();
        let (seq, ack, flags) = (be32(s, 4), be32(s, 8), s[13]);
        let off = ((s[12] >> 4) as usize * 4).min(s.len());
        let data = &s[off..];
        if flags & RST != 0 {
            // only a reset that belongs to this connection (RFC 793 / 5961): in SYN-SENT it
            // acknowledges our SYN, later it is in the receive window
            let valid = match t.state {
                TcpState::SynSent => flags & ACK != 0 && ack == t.iss.wrapping_add(1),
                TcpState::Established => seq.wrapping_sub(t.rcv_nxt) < WINDOW as u32,
                _ => false,
            };
            if valid {
                t.close("refused or reset by the peer");
            }
            return;
        }
        match t.state {
            TcpState::SynSent => {
                if flags & (SYN | ACK) == SYN | ACK && ack == t.iss.wrapping_add(1) {
                    t.rcv_nxt = seq.wrapping_add(1);
                    t.snd_una = ack;
                    t.snd_nxt = ack;
                    t.peer_window = be16(s, 14) as u32;
                    // the MSS option
                    let mut i = 20;
                    while i + 1 < off {
                        match s[i] {
                            0 => break,
                            1 => i += 1,
                            2 if i + 3 < off => {
                                t.peer_mss = (be16(s, i + 2) as usize).clamp(64, MSS);
                                i += 4;
                            }
                            _ => i += (s[i + 1] as usize).max(2),
                        }
                    }
                    t.state = TcpState::Established;
                    let n = t.snd_nxt;
                    self.tcp_send(sock, ACK, n, &[], false);
                    self.tcp_output(sock);
                }
            }
            TcpState::Established => {
                if flags & ACK != 0 {
                    let acked = ack.wrapping_sub(t.snd_una);
                    let in_flight = t.snd_nxt.wrapping_sub(t.snd_una);
                    if acked > 0 && acked <= in_flight {
                        // (the last byte may be our FIN, which is not in `out`)
                        let n = (acked as usize).min(t.out.len());
                        t.out.drain(..n);
                        t.snd_una = ack;
                        t.rto = Duration::from_secs(1);
                        t.retries = 0;
                        t.last_tx = Instant::now();
                    }
                    t.peer_window = be16(s, 14) as u32;
                }
                let mut reply = false;
                if !data.is_empty() {
                    if seq == t.rcv_nxt {
                        t.rx.extend_from_slice(data);
                        t.rcv_nxt = t.rcv_nxt.wrapping_add(data.len() as u32);
                    }
                    reply = true;
                }
                if flags & FIN != 0 && seq.wrapping_add(data.len() as u32) == t.rcv_nxt {
                    t.rcv_nxt = t.rcv_nxt.wrapping_add(1);
                    t.peer_fin = true;
                    reply = true;
                }
                // closed: by the peer, or both ways after our own FIN was acknowledged
                let delivered = t.fin && t.out.is_empty() && t.snd_una == t.snd_nxt;
                if t.peer_fin && (!t.fin || delivered) {
                    t.close(if t.fin { "finished" } else { "closed by the peer" });
                }
                if reply {
                    let n = t.snd_nxt;
                    self.tcp_send(sock, ACK, n, &[], false);
                }
                self.tcp_output(sock);
            }
            TcpState::Resolving | TcpState::Closed => {}
        }
    }

    /// Send what the peer's window allows, then our FIN once everything is out.
    fn tcp_output(&mut self, sock: Sock) {
        loop {
            let Some(t) = self.sock_mut(sock) else { return };
            if t.state != TcpState::Established {
                return;
            }
            let sent = t.snd_nxt.wrapping_sub(t.snd_una) as usize;
            let window = (t.peer_window as usize).max(1).min(64 * 1024);
            if sent >= t.out.len() {
                if t.fin && sent == t.out.len() {
                    let seq = t.snd_nxt;
                    if sent == 0 {
                        t.last_tx = Instant::now();
                    }
                    t.snd_nxt = t.snd_nxt.wrapping_add(1);
                    self.tcp_send(sock, FIN | ACK, seq, &[], false);
                }
                return;
            }
            if sent >= window {
                return;
            }
            let n = (t.out.len() - sent).min(t.peer_mss).min(window - sent);
            let chunk = t.out[sent..sent + n].to_vec();
            let seq = t.snd_nxt;
            if sent == 0 {
                t.last_tx = Instant::now();
            }
            t.snd_nxt = t.snd_nxt.wrapping_add(n as u32);
            self.tcp_send(sock, ACK | PSH, seq, &chunk, false);
        }
    }

    fn timers(&mut self) {
        if self
            .dhcp
            .as_ref()
            .is_some_and(|d| d.sent.is_some_and(|s| s.elapsed() > Duration::from_secs(4)))
        {
            self.dhcp_send();
        }
        // the lease: renewal from half its time, every minute until it is extended (a server
        // that does not answer leaves the address in use: there is nothing better to do)
        if self.dhcp.is_none() {
            if let Some((server, t, len)) = self.lease {
                if t.elapsed() >= len / 2 {
                    eprintln!("net: renewing the DHCP lease ({})", ip_text(server));
                    self.lease = Some((server, t + Duration::from_secs(60).min(len / 2), len));
                    self.renew();
                }
            }
        }
        for i in 0..self.tcp.len() {
            self.tcp_timer(Sock(i));
        }
    }

    fn tcp_timer(&mut self, sock: Sock) {
        let Some(t) = self.sock_mut(sock) else { return };
        if t.last_tx.elapsed() < t.rto {
            return;
        }
        match t.state {
            TcpState::Resolving => {
                t.last_tx = Instant::now();
                t.rto = Duration::from_secs(1);
                t.retries += 1;
                if t.retries > MAX_ARPS {
                    let why = format!("{} does not answer ARP", ip_text(t.hop));
                    t.close(&why);
                    return;
                }
                let hop = t.hop;
                match self.arp_lookup(hop) {
                    Some(mac) => {
                        let t = self.sock_mut(sock).unwrap();
                        t.remote_mac = mac;
                        t.state = TcpState::SynSent;
                        t.retries = 0;
                        let iss = t.iss;
                        self.tcp_send(sock, SYN, iss, &[], true);
                    }
                    None => self.arp(1, [0; 6], hop, BROADCAST),
                }
            }
            TcpState::SynSent => {
                t.last_tx = Instant::now();
                t.rto = (t.rto * 2).min(Duration::from_secs(8));
                t.retries += 1;
                if t.retries > MAX_SYNS {
                    t.close("no answer to the connection request");
                    return;
                }
                let iss = t.iss;
                self.tcp_send(sock, SYN, iss, &[], true);
            }
            TcpState::Established if t.snd_nxt != t.snd_una => {
                t.retries += 1;
                if t.retries > MAX_RETRANSMITS {
                    t.close("lost (the peer stopped answering)");
                    return;
                }
                // go back to the first unacknowledged byte
                t.snd_nxt = t.snd_una;
                t.rto = (t.rto * 2).min(Duration::from_secs(8));
                self.tcp_output(sock);
            }
            _ => {}
        }
    }

    /// Queue data on the connection; false when it is closed, or when the peer has left too
    /// much unread (the data is then dropped, as a busy Ethernet drops frames).
    pub fn write(&mut self, sock: Sock, data: &[u8]) -> bool {
        match self.sock_mut(sock) {
            Some(t) if t.state == TcpState::Established && !t.fin && t.out.len() + data.len() <= MAX_QUEUED => {
                t.out.extend_from_slice(data);
                self.tcp_output(sock);
                true
            }
            _ => false,
        }
    }

    /// How much more `write` takes now (0 until the connection is open).
    pub fn room(&self, sock: Sock) -> usize {
        match self.sock(sock) {
            Some(t) if t.state == TcpState::Established && !t.fin => MAX_QUEUED - t.out.len().min(MAX_QUEUED),
            _ => 0,
        }
    }

    /// Data that arrived on the connection (also after it closed).
    pub fn read(&mut self, sock: Sock) -> Vec<u8> {
        self.sock_mut(sock).map(|t| std::mem::take(&mut t.rx)).unwrap_or_default()
    }

    /// The connection is open.
    pub fn established(&self, sock: Sock) -> bool {
        self.sock(sock).is_some_and(|t| t.state == TcpState::Established)
    }

    /// Why the connection is closed, if it is.
    pub fn closed(&self, sock: Sock) -> Option<String> {
        match self.sock(sock) {
            Some(t) if t.state == TcpState::Closed => Some(t.why.clone()),
            None => Some("not connected".into()),
            _ => None,
        }
    }

    /// Send FIN after the queued data (no more is written; the peer may still send).
    pub fn finish(&mut self, sock: Sock) {
        if let Some(t) = self.sock_mut(sock) {
            t.fin = true;
        }
        self.tcp_output(sock);
    }

    /// Everything written, and the FIN after it, has been acknowledged.
    pub fn delivered(&self, sock: Sock) -> bool {
        self.sock(sock).is_some_and(|t| t.fin && t.out.is_empty() && t.snd_una == t.snd_nxt && t.state != TcpState::Resolving && t.state != TcpState::SynSent)
    }

    /// Reset the connection if it is open, and forget it.
    pub fn abort(&mut self, sock: Sock) {
        if self.established(sock) {
            let n = self.sock(sock).unwrap().snd_nxt;
            self.tcp_send(sock, RST | ACK, n, &[], false);
        }
        self.release(sock);
    }

    /// Forget the connection (closed, or given up).
    pub fn release(&mut self, sock: Sock) {
        if let Some(t) = self.tcp.get_mut(sock.0) {
            *t = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Two stacks joined by a wire.
    #[derive(Clone, Default)]
    struct Wire(Rc<RefCell<(Vec<Vec<u8>>, Vec<Vec<u8>>)>>, bool);
    impl NetDevice for Wire {
        fn send(&mut self, f: &[u8]) -> bool {
            let mut w = self.0.borrow_mut();
            if self.1 {
                w.0.push(f.to_vec())
            } else {
                w.1.push(f.to_vec())
            }
            true
        }
        fn recv(&mut self) -> Option<Vec<u8>> {
            let mut w = self.0.borrow_mut();
            let q = if self.1 { &mut w.1 } else { &mut w.0 };
            (!q.is_empty()).then(|| q.remove(0))
        }
    }

    #[test]
    fn checksums() {
        // RFC 1071 example
        assert_eq!(
            checksum(&[&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]]),
            !0xddf2
        );
    }

    /// One connection as the tiny peer sees it (by the stack's local port).
    #[derive(Default)]
    struct Conn {
        my_seq: u32,
        their: u32,
        rx: Vec<u8>,
        fin: bool,
    }

    /// A tiny peer: answers ARP, accepts connections on any port and echoes data; on a FIN it
    /// acknowledges and closes its side too. `rx` gathers what every connection received.
    fn peer(stack_ip: [u8; 4], wire: &mut Wire, rx: &mut Vec<u8>, conns: &mut std::collections::HashMap<u16, Conn>) {
        let me_mac = [2, 0, 0, 0, 0, 2];
        let me_ip = [10, 0, 0, 2];
        while let Some(f) = wire.recv() {
            let src_mac: [u8; 6] = f[6..12].try_into().unwrap();
            let mut out = Vec::new();
            out.extend_from_slice(&src_mac);
            out.extend_from_slice(&me_mac);
            match be16(&f, 12) {
                ETH_ARP if f[14 + 7] == 1 && ip4(&f, 14 + 24) == me_ip => {
                    out.extend_from_slice(&ETH_ARP.to_be_bytes());
                    out.extend_from_slice(&[0, 1, 8, 0, 6, 4, 0, 2]);
                    out.extend_from_slice(&me_mac);
                    out.extend_from_slice(&me_ip);
                    out.extend_from_slice(&src_mac);
                    out.extend_from_slice(&stack_ip);
                    wire.send(&out);
                }
                ETH_IP if f[14 + 9] == 6 => {
                    let s = &f[34..14 + be16(&f, 16) as usize];
                    let (seq, flags, lport, rport) = (be32(s, 4), s[13], be16(s, 0), be16(s, 2));
                    let data = &s[((s[12] >> 4) as usize * 4)..];
                    let c = conns.entry(lport).or_default();
                    let mut reply = |fl: u8, seq: u32, ack: u32, payload: &[u8]| {
                        let mut t = vec![0u8; 20];
                        t[0..2].copy_from_slice(&rport.to_be_bytes());
                        t[2..4].copy_from_slice(&lport.to_be_bytes());
                        t[4..8].copy_from_slice(&seq.to_be_bytes());
                        t[8..12].copy_from_slice(&ack.to_be_bytes());
                        t[12] = 5 << 4;
                        t[13] = fl;
                        t[14..16].copy_from_slice(&1000u16.to_be_bytes());
                        t.extend_from_slice(payload);
                        let len = (t.len() as u16).to_be_bytes();
                        let c = checksum(&[&me_ip, &stack_ip, &[0, 6], &len, &t]);
                        t[16..18].copy_from_slice(&c.to_be_bytes());
                        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 6, 0, 0];
                        ip[2..4].copy_from_slice(&((20 + t.len()) as u16).to_be_bytes());
                        ip.extend_from_slice(&me_ip);
                        ip.extend_from_slice(&stack_ip);
                        let c = checksum(&[&ip]);
                        ip[10..12].copy_from_slice(&c.to_be_bytes());
                        let mut fr = out.clone();
                        fr.extend_from_slice(&ETH_IP.to_be_bytes());
                        fr.extend_from_slice(&ip);
                        fr.extend_from_slice(&t);
                        wire.send(&fr);
                    };
                    if flags & SYN != 0 {
                        c.their = seq.wrapping_add(1);
                        c.my_seq = 5000;
                        reply(SYN | ACK, 4999, c.their, &[]);
                        continue;
                    }
                    if !data.is_empty() && seq == c.their {
                        c.their = c.their.wrapping_add(data.len() as u32);
                        rx.extend_from_slice(data);
                        c.rx.extend_from_slice(data);
                        // acknowledge and echo
                        let echo = data.to_vec();
                        reply(ACK | PSH, c.my_seq, c.their, &echo);
                        c.my_seq = c.my_seq.wrapping_add(echo.len() as u32);
                    }
                    if flags & FIN != 0 && seq.wrapping_add(data.len() as u32) == c.their && !c.fin {
                        // acknowledge the FIN and close this side as well
                        c.fin = true;
                        c.their = c.their.wrapping_add(1);
                        reply(FIN | ACK, c.my_seq, c.their, &[]);
                        c.my_seq = c.my_seq.wrapping_add(1);
                    }
                }
                _ => {}
            }
        }
    }

    #[test]
    fn connect_send_receive() {
        let w = Wire::default();
        let mut far = Wire(w.0.clone(), true);
        let cfg = Ipv4Config { address: [10, 0, 0, 1], mask: [255, 255, 255, 0], gateway: None };
        let mut s = Stack::new(Box::new(w.clone()), [2, 0, 0, 0, 0, 1], Some(cfg), 12345);
        s.configure(Duration::from_millis(10)).unwrap();
        let (mut got, mut st) = (Vec::new(), std::collections::HashMap::new());
        let k = s.open([10, 0, 0, 2], 3333).unwrap();
        for _ in 0..20 {
            peer(cfg.address, &mut far, &mut got, &mut st);
            s.poll();
        }
        assert_eq!(s.closed(k), None);
        assert!(s.write(k, b"\x00\x03abc"));
        for _ in 0..10 {
            peer(cfg.address, &mut far, &mut got, &mut st);
            s.poll();
        }
        assert_eq!(got, b"\x00\x03abc");
        assert_eq!(s.read(k), b"\x00\x03abc");
        // no route off the local network without a gateway
        assert!(s.open([192, 168, 1, 1], 1).is_err());
    }

    #[test]
    fn damaged_frames_and_stray_resets_are_ignored() {
        let w = Wire::default();
        let mut far = Wire(w.0.clone(), true);
        let cfg = Ipv4Config { address: [10, 0, 0, 1], mask: [255, 255, 255, 0], gateway: None };
        let mut s = Stack::new(Box::new(w.clone()), [2, 0, 0, 0, 0, 1], Some(cfg), 777);
        let (mut got, mut st) = (Vec::new(), std::collections::HashMap::new());
        let k = s.open([10, 0, 0, 2], 3333).unwrap();
        for _ in 0..20 {
            peer(cfg.address, &mut far, &mut got, &mut st);
            s.poll();
        }
        assert!(s.established(k));
        let (lport, rcv_nxt) = {
            let t = s.sock(k).unwrap();
            (t.lport, t.rcv_nxt)
        };
        // a reset far outside the window (a stale or forged one) is ignored
        let seg = |seq: u32, flags: u8, fix: bool| {
            let mut t = vec![0u8; 20];
            t[0..2].copy_from_slice(&3333u16.to_be_bytes());
            t[2..4].copy_from_slice(&lport.to_be_bytes());
            t[4..8].copy_from_slice(&seq.to_be_bytes());
            t[12] = 5 << 4;
            t[13] = flags;
            if fix {
                let c = checksum(&[&[10, 0, 0, 2], &[10, 0, 0, 1], &[0, 6], &[0, 20], &t]);
                t[16..18].copy_from_slice(&c.to_be_bytes());
            }
            t
        };
        s.tcp_segment([10, 0, 0, 2], &seg(rcv_nxt.wrapping_add(1 << 20), RST, true));
        assert!(s.established(k));
        // one in the window closes it
        s.tcp_segment([10, 0, 0, 2], &seg(rcv_nxt, RST, true));
        assert!(!s.established(k));
    }

    #[test]
    fn dhcp_lease_is_renewed() {
        let w = Wire::default();
        let mut far = Wire(w.0.clone(), true);
        let cfg = Ipv4Config { address: [10, 0, 0, 9], mask: [255, 255, 255, 0], gateway: None };
        let mut s = Stack::new(Box::new(w.clone()), [2, 0, 0, 0, 0, 1], Some(cfg), 4242);
        // a one-hour lease granted 40 minutes ago
        s.lease = Some(([10, 0, 0, 1], Instant::now() - Duration::from_secs(2400), Duration::from_secs(3600)));
        s.poll();
        let f = far.recv().expect("a renewal request");
        let udp = &f[34..];
        assert_eq!(be16(udp, 2), 67);
        let m = &udp[8..];
        assert_eq!(ip4(m, 12), cfg.address); // ciaddr
        assert_eq!(&m[240..243], &[53, 1, 3]); // DHCPREQUEST
        assert_eq!(ip4(&f, 14 + 12), cfg.address); // sent from the address in use
        // the server acknowledges with a new hour
        let mut ack = m.to_vec();
        ack[0] = 2;
        ack[16..20].copy_from_slice(&cfg.address);
        ack.truncate(240);
        ack.extend_from_slice(&[53, 1, 5, 54, 4, 10, 0, 0, 1, 51, 4, 0, 0, 0x0e, 0x10, 255]);
        let mut u = vec![0, 67, 0, 68, 0, 0, 0, 0];
        u[4..6].copy_from_slice(&((8 + ack.len()) as u16).to_be_bytes());
        u.extend_from_slice(&ack);
        let mut ip = vec![0x45, 0, 0, 0, 0, 0, 0, 0, 64, 17, 0, 0, 10, 0, 0, 1, 255, 255, 255, 255];
        ip[2..4].copy_from_slice(&((20 + u.len()) as u16).to_be_bytes());
        let c = checksum(&[&ip]);
        ip[10..12].copy_from_slice(&c.to_be_bytes());
        let mut fr = vec![0xff; 6];
        fr.extend_from_slice(&[2, 0, 0, 0, 0, 2, 8, 0]);
        fr.extend_from_slice(&ip);
        fr.extend_from_slice(&u);
        far.send(&fr);
        s.poll();
        assert!(s.dhcp.is_none());
        let (_, granted, len) = s.lease.unwrap();
        assert!(granted.elapsed() < Duration::from_secs(5));
        assert_eq!(len, Duration::from_secs(3600));
        assert_eq!(s.config, Some(cfg));
    }

    #[test]
    fn unanswered_data_closes_the_connection() {
        let w = Wire::default();
        let mut far = Wire(w.0.clone(), true);
        let cfg = Ipv4Config { address: [10, 0, 0, 1], mask: [255, 255, 255, 0], gateway: None };
        let mut s = Stack::new(Box::new(w.clone()), [2, 0, 0, 0, 0, 1], Some(cfg), 99);
        let (mut got, mut st) = (Vec::new(), std::collections::HashMap::new());
        let k = s.open([10, 0, 0, 2], 3333).unwrap();
        for _ in 0..20 {
            peer(cfg.address, &mut far, &mut got, &mut st);
            s.poll();
        }
        assert!(s.write(k, b"lost"));
        // the peer is gone: every retransmission times out at once
        for _ in 0..=MAX_RETRANSMITS {
            s.sock_mut(k).unwrap().last_tx = Instant::now() - Duration::from_secs(60);
            s.poll();
        }
        assert!(s.closed(k).is_some_and(|w| w.contains("stopped answering")));
        // and too much unread data is refused rather than queued for ever
        let mut s2 = Stack::new(Box::new(Wire::default()), [2, 0, 0, 0, 0, 1], Some(cfg), 5);
        s2.tcp = std::mem::take(&mut s.tcp);
        let t = s2.sock_mut(k).unwrap();
        t.state = TcpState::Established;
        t.peer_window = 0;
        t.out = vec![0; MAX_QUEUED];
        assert!(!s2.write(k, b"x"));
        assert_eq!(s2.room(k), 0);
    }

    #[test]
    fn two_connections_and_a_graceful_close() {
        let w = Wire::default();
        let mut far = Wire(w.0.clone(), true);
        let cfg = Ipv4Config { address: [10, 0, 0, 1], mask: [255, 255, 255, 0], gateway: None };
        let mut s = Stack::new(Box::new(w.clone()), [2, 0, 0, 0, 0, 1], Some(cfg), 31337);
        let (mut got, mut st) = (Vec::new(), std::collections::HashMap::new());
        let hub = s.open([10, 0, 0, 2], 3333).unwrap();
        let printer = s.open([10, 0, 0, 2], 9100).unwrap();
        assert_ne!(hub, printer);
        let mut pump = |s: &mut Stack| {
            for _ in 0..30 {
                peer(cfg.address, &mut far, &mut got, &mut st);
                s.poll();
            }
        };
        pump(&mut s);
        assert!(s.established(hub) && s.established(printer));
        assert!(s.room(printer) > 100_000);
        // a job larger than the peer's window (1000 bytes) goes out in pieces, then FIN
        let job: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        assert!(s.write(printer, &job));
        assert!(s.write(hub, b"\x00\x02hi"));
        s.finish(printer);
        assert!(!s.write(printer, b"more"));
        for _ in 0..40 {
            pump(&mut s);
        }
        assert!(s.delivered(printer));
        assert_eq!(s.closed(printer).as_deref(), Some("finished"));
        let lp = s.sock(printer).unwrap().lport;
        assert_eq!(st[&lp].rx, job);
        // the other connection is untouched
        assert!(s.established(hub));
        assert_eq!(s.read(hub), b"\x00\x02hi");
        // a released slot is reused
        s.release(printer);
        assert_eq!(s.closed(printer).as_deref(), Some("not connected"));
        let again = s.open([10, 0, 0, 2], 631).unwrap();
        assert_eq!(again, printer);
    }
}
