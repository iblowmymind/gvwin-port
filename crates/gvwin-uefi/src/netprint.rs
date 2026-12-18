//! Printing over the network (config.toml `[print] mode = "direct"` with a printer URI), on
//! the program's own TCP/IP stack, so with `network.type = "nethub"`:
//!
//! * `ipp://a.b.c.d[:631]/printers/NAME`: an IPP Print-Job to a print server (CUPS, a Mac or
//!   Linux PC sharing a printer, Windows' IPP service) or to a printer's own IPP service. The
//!   job goes as PDF (converted from GlobalView's LaserJet PCL), which every CUPS queue turns
//!   into what its printer needs; `?format=pcl` sends the PCL itself.
//! * `socket://a.b.c.d[:9100]`: the LaserJet's PCL straight to a printer's raw port (HP
//!   JetDirect / AppSocket), for printers that understand PCL 5 (`?format=pdf`: PDF, for
//!   printers that take it directly). Printers with only a host-based language (the LaserJet
//!   Pro M130 family: PCLm, URF, PWG raster) print nothing this way: share them from a PC
//!   with CUPS and use ipp://.
//!
//! Jobs go out one at a time while GlobalView runs; the main loop pumps them. A job that
//! cannot be delivered is spooled as a PDF instead (print.spool_dir), and said so.
use crate::netstack::{ip_text, Shared, Sock};
use mesa::clock::Instant;
use std::collections::VecDeque;
use std::time::Duration;

/// How long a connection, a stalled transfer and the server's answer may take.
const CONNECT: Duration = Duration::from_secs(30);
const STALL: Duration = Duration::from_secs(90);
const ANSWER: Duration = Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Pdf,
    Pcl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// IPP over HTTP to this path
    Ipp { path: String },
    /// raw (JetDirect / AppSocket)
    Socket,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub host: [u8; 4],
    pub port: u16,
    pub format: Format,
}

impl Target {
    /// `ipp://`, `http://` (IPP as well) or `socket://`, with an IPv4 address (there is no
    /// name lookup on bare metal).
    pub fn parse(uri: &str) -> Result<Target, String> {
        let uri = uri.trim();
        let bad = |why: &str| format!("print.printer = \"{uri}\": {why}");
        let (scheme, rest) = uri.split_once("://").ok_or_else(|| bad("not a printer address like ipp://192.168.1.20/printers/Office or socket://192.168.1.30"))?;
        let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, ""),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse::<u16>().map_err(|_| bad("the port is not a number"))?)),
            None => (hostport, None),
        };
        let host = crate::netstack::parse_ip(host).ok_or_else(|| bad("the printer must be given by its IPv4 address (there is no name lookup)"))?;
        let mut format = None;
        for kv in query.split('&').filter(|s| !s.is_empty()) {
            match kv.split_once('=').unwrap_or((kv, "")) {
                ("format", "pdf") => format = Some(Format::Pdf),
                ("format", "pcl") => format = Some(Format::Pcl),
                _ => return Err(bad(&format!("unknown option \"{kv}\" (format=pdf or format=pcl)"))),
            }
        }
        match scheme.to_ascii_lowercase().as_str() {
            "ipp" | "http" => Ok(Target {
                kind: Kind::Ipp {
                    path: if path.is_empty() { "/ipp/print".into() } else { path.into() },
                },
                host,
                port: port.unwrap_or(631),
                format: format.unwrap_or(Format::Pdf),
            }),
            "socket" | "jetdirect" | "raw" => Ok(Target {
                kind: Kind::Socket,
                host,
                port: port.unwrap_or(9100),
                format: format.unwrap_or(Format::Pcl),
            }),
            "ipps" | "https" => Err(bad("encrypted IPP is not supported: use ipp:// (CUPS accepts it unless the queue requires encryption)")),
            _ => Err(bad("the scheme must be ipp:// or socket://")),
        }
    }

    pub fn describe(&self) -> String {
        let f = match self.format {
            Format::Pdf => "PDF",
            Format::Pcl => "PCL",
        };
        match &self.kind {
            Kind::Ipp { path } => format!("IPP ipp://{}:{}{path} ({f})", ip_text(self.host), self.port),
            Kind::Socket => format!("raw socket://{}:{} ({f})", ip_text(self.host), self.port),
        }
    }
}

// ---------------------------------------------------------------------------------------- IPP

fn attr(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    out.push(tag);
    out.extend_from_slice(&(name.len() as u16).to_be_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
}

/// An IPP/1.1 Print-Job request (RFC 8011), without the document that follows it.
pub fn print_job_request(t: &Target, job_name: &str, request_id: u32) -> Vec<u8> {
    let Kind::Ipp { path } = &t.kind else { return Vec::new() };
    let mut r = vec![1, 1, 0x00, 0x02];
    r.extend_from_slice(&request_id.to_be_bytes());
    r.push(0x01); // operation attributes
    attr(&mut r, 0x47, "attributes-charset", b"utf-8");
    attr(&mut r, 0x48, "attributes-natural-language", b"en");
    let uri = format!("ipp://{}:{}{path}", ip_text(t.host), t.port);
    attr(&mut r, 0x45, "printer-uri", uri.as_bytes());
    attr(&mut r, 0x42, "requesting-user-name", b"gvwin");
    let name: String = job_name.chars().take(200).collect();
    attr(&mut r, 0x42, "job-name", name.as_bytes());
    let mime: &[u8] = match t.format {
        Format::Pdf => b"application/pdf",
        // "let the server work it out": CUPS recognises PCL (as vnd.cups-raw, sent to the printer
        // as it is) and printers sniff it; CUPS has no type named application/vnd.hp-PCL
        Format::Pcl => b"application/octet-stream",
    };
    attr(&mut r, 0x49, "document-format", mime);
    r.push(0x03); // end of attributes
    r
}

/// The HTTP request head for an IPP request of `len` bytes.
pub fn http_head(t: &Target, len: usize) -> Vec<u8> {
    let Kind::Ipp { path } = &t.kind else { return Vec::new() };
    format!(
        "POST {path} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/ipp\r\nContent-Length: {len}\r\nUser-Agent: GVWin\r\nConnection: close\r\n\r\n",
        ip_text(t.host),
        t.port
    )
    .into_bytes()
}

/// The server's answer, once all of it is there (`closed`: the connection has ended, so what
/// arrived is all there is): Ok(job id or a note) or Err(why). None: not complete yet.
pub fn parse_answer(b: &[u8], closed: bool) -> Option<Result<String, String>> {
    let end = b.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&b[..end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let code: u16 = status_line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let body = &b[end + 4..];
    if code == 100 {
        // "100 Continue": the real answer follows
        return parse_answer(body, closed);
    }
    let header = |name: &str| {
        head.split("\r\n")
            .skip(1)
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    };
    let body: Vec<u8> = if header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        match dechunk(body) {
            Some(b) => b,
            None if closed => return Some(Err("the server's answer is incomplete".into())),
            None => return None,
        }
    } else if let Some(n) = header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        if body.len() < n {
            return if closed { Some(Err("the server's answer is incomplete".into())) } else { None };
        }
        body[..n].to_vec()
    } else if closed {
        body.to_vec()
    } else {
        return None;
    };
    match code {
        200 => {}
        401 | 403 => return Some(Err(format!("the print server refused the job ({status_line}): it wants a password, or the queue is not shared"))),
        404 => return Some(Err(format!("no such printer queue ({status_line})"))),
        426 => return Some(Err("the print server requires encryption (not supported); allow plain IPP for this queue".into())),
        _ => return Some(Err(format!("the print server answered {status_line}"))),
    }
    Some(ipp_status(&body))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size_text = String::from_utf8_lossy(&b[..eol]);
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size + 2 {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = &b[size + 2..];
    }
}

/// An IPP response: its status, the job id, the status message.
fn ipp_status(b: &[u8]) -> Result<String, String> {
    if b.len() < 9 {
        return Err("the answer is not IPP".into());
    }
    let status = u16::from_be_bytes([b[2], b[3]]);
    let (mut job, mut message) = (None, None);
    let mut i = 8;
    let mut last_name = String::new();
    while i < b.len() {
        let tag = b[i];
        i += 1;
        if tag == 0x03 {
            break;
        }
        if tag < 0x10 {
            continue; // a group delimiter
        }
        if i + 2 > b.len() {
            break;
        }
        let nl = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        i += 2;
        if i + nl + 2 > b.len() {
            break;
        }
        if nl > 0 {
            last_name = String::from_utf8_lossy(&b[i..i + nl]).into_owned();
        }
        i += nl;
        let vl = u16::from_be_bytes([b[i], b[i + 1]]) as usize;
        i += 2;
        if i + vl > b.len() {
            break;
        }
        let v = &b[i..i + vl];
        i += vl;
        match (tag, last_name.as_str()) {
            (0x21, "job-id") if vl == 4 => job = Some(u32::from_be_bytes([v[0], v[1], v[2], v[3]])),
            (0x41, "status-message") => message = Some(String::from_utf8_lossy(v).into_owned()),
            _ => {}
        }
    }
    if status < 0x0100 {
        Ok(match job {
            Some(j) => format!("job {j}"),
            None => "accepted".into(),
        })
    } else {
        let what = match status {
            0x0400 => "bad request",
            0x0401 => "forbidden",
            0x0402 | 0x0403 => "not authorized",
            0x0406 => "no such printer",
            0x040a => "the printer does not take this document format (try ?format=pdf, or a CUPS queue)",
            0x0500 => "server error",
            0x0506 => "the printer is not accepting jobs",
            0x0507 => "the printer is busy",
            _ => "refused",
        };
        Err(format!("IPP status {status:#06x}, {what}{}", message.map(|m| format!(": {m}")).unwrap_or_default()))
    }
}

/// PCL for a raw port: the Universal Exit Language around it, so that a printer with several
/// languages starts the job in PCL and ends it cleanly.
pub fn raw_job(t: &Target, pcl: &[u8], pdf: &[u8]) -> Vec<u8> {
    const UEL: &[u8] = b"\x1b%-12345X";
    let mut v = Vec::with_capacity(pcl.len().max(pdf.len()) + 64);
    v.extend_from_slice(UEL);
    match t.format {
        Format::Pcl => {
            v.extend_from_slice(b"@PJL ENTER LANGUAGE = PCL\r\n");
            v.extend_from_slice(pcl);
        }
        Format::Pdf => {
            v.extend_from_slice(b"@PJL ENTER LANGUAGE = PDF\r\n");
            v.extend_from_slice(pdf);
        }
    }
    v.extend_from_slice(UEL);
    v
}

// ----------------------------------------------------------------------------------- the jobs

pub struct Job {
    pub name: String,
    pub pcl: Vec<u8>,
    pub pdf: Vec<u8>,
}

/// How a job ended: Ok(what the server said) or Err(why), with the job (for spooling).
pub struct Outcome {
    pub job: Job,
    pub result: Result<String, String>,
}

enum Phase {
    Connecting,
    Sending { off: usize },
    /// everything sent: the FIN acknowledged (raw), the server's answer (IPP)
    Waiting { answer: Vec<u8> },
}

struct Active {
    job: Job,
    sock: Sock,
    data: Vec<u8>,
    phase: Phase,
    /// when the phase began, or the last progress
    since: Instant,
}

pub struct NetPrinter {
    stack: Shared,
    pub target: Target,
    queue: VecDeque<Job>,
    active: Option<Active>,
    request_id: u32,
}

impl NetPrinter {
    pub fn new(stack: Shared, target: Target) -> NetPrinter {
        NetPrinter { stack, target, queue: VecDeque::new(), active: None, request_id: 1 }
    }

    pub fn submit(&mut self, job: Job) {
        eprintln!("print: {} queued for {}", job.name, self.target.describe());
        self.queue.push_back(job);
    }

    /// Jobs waiting or under way.
    pub fn busy(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    /// Move the jobs on; what finished.
    pub fn pump(&mut self) -> Vec<Outcome> {
        let mut done = Vec::new();
        self.stack.borrow_mut().poll();
        for _ in 0..4 {
            if self.active.is_none() {
                let Some(job) = self.queue.pop_front() else { break };
                match self.start(job) {
                    Ok(a) => self.active = Some(a),
                    Err(o) => {
                        done.push(*o);
                        continue;
                    }
                }
            }
            match self.step() {
                Some(o) => done.push(o),
                None => break,
            }
        }
        done
    }

    fn start(&mut self, job: Job) -> Result<Active, Box<Outcome>> {
        let t = &self.target;
        let data = match &t.kind {
            Kind::Socket => raw_job(t, &job.pcl, &job.pdf),
            Kind::Ipp { .. } => {
                let doc: &[u8] = match t.format {
                    Format::Pdf => &job.pdf,
                    Format::Pcl => &job.pcl,
                };
                let req = print_job_request(t, &job.name, self.request_id);
                self.request_id = self.request_id.wrapping_add(1);
                let mut v = http_head(t, req.len() + doc.len());
                v.extend_from_slice(&req);
                v.extend_from_slice(doc);
                v
            }
        };
        match self.stack.borrow_mut().open(t.host, t.port) {
            Ok(sock) => Ok(Active { job, sock, data, phase: Phase::Connecting, since: Instant::now() }),
            Err(e) => Err(Box::new(Outcome { job, result: Err(e) })),
        }
    }

    /// One step of the active job; Some when it ended.
    fn step(&mut self) -> Option<Outcome> {
        let a = self.active.as_mut()?;
        let mut stack = self.stack.borrow_mut();
        let sock = a.sock;
        let result: Option<Result<String, String>> = match &mut a.phase {
            Phase::Connecting => {
                if stack.established(sock) {
                    a.phase = Phase::Sending { off: 0 };
                    a.since = Instant::now();
                    None
                } else if let Some(why) = stack.closed(sock) {
                    Some(Err(format!("{}: {why}", self.target.describe())))
                } else if a.since.elapsed() > CONNECT {
                    let why = stack.pending(sock).unwrap_or_else(|| "no answer".into());
                    Some(Err(format!("{}: {why}", self.target.describe())))
                } else {
                    None
                }
            }
            Phase::Sending { off } => {
                let room = stack.room(sock);
                if room > 0 && *off < a.data.len() {
                    let n = room.min(a.data.len() - *off).min(64 * 1024);
                    if stack.write(sock, &a.data[*off..*off + n]) {
                        *off += n;
                        a.since = Instant::now();
                    }
                }
                if *off == a.data.len() {
                    if self.target.kind == Kind::Socket {
                        // the end of the job, for a raw port
                        stack.finish(sock);
                    }
                    a.phase = Phase::Waiting { answer: Vec::new() };
                    a.since = Instant::now();
                    None
                } else if let Some(why) = stack.closed(sock) {
                    Some(Err(format!("{}: {why} after {} of {} bytes", self.target.describe(), off, a.data.len())))
                } else if a.since.elapsed() > STALL {
                    Some(Err(format!("{}: the printer stopped taking data after {} of {} bytes", self.target.describe(), off, a.data.len())))
                } else {
                    None
                }
            }
            Phase::Waiting { answer } => {
                answer.extend(stack.read(sock));
                let closed = stack.closed(sock);
                match &self.target.kind {
                    Kind::Socket => {
                        if stack.delivered(sock) {
                            Some(Ok(format!("{} bytes delivered", a.data.len())))
                        } else if let Some(why) = closed {
                            Some(Err(format!("{}: {why} before the job was acknowledged", self.target.describe())))
                        } else if a.since.elapsed() > ANSWER {
                            Some(Err(format!("{}: the printer did not acknowledge the end of the job", self.target.describe())))
                        } else {
                            None
                        }
                    }
                    Kind::Ipp { .. } => match parse_answer(answer, closed.is_some()) {
                        Some(r) => Some(r.map_err(|e| format!("{}: {e}", self.target.describe()))),
                        None if closed.is_some() => Some(Err(format!("{}: the connection ended without an answer", self.target.describe()))),
                        None if a.since.elapsed() > ANSWER => Some(Err(format!("{}: no answer from the print server", self.target.describe()))),
                        None => None,
                    },
                }
            }
        };
        let r = result?;
        let a = self.active.take().unwrap();
        // a raw job that was delivered is closed by its FIN; anything else is reset
        if !(self.target.kind == Kind::Socket && r.is_ok()) {
            stack.abort(a.sock);
        } else {
            stack.release(a.sock);
        }
        Some(Outcome { job: a.job, result: r })
    }

    /// Wait (up to `limit`) for the jobs to go out, polling the stack (at the end of a
    /// session); what finished, and the jobs left over (also as outcomes).
    pub fn drain(&mut self, limit: Duration) -> Vec<Outcome> {
        let t = Instant::now();
        let mut done = Vec::new();
        while self.busy() && t.elapsed() < limit {
            done.extend(self.pump());
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some(a) = self.active.take() {
            self.stack.borrow_mut().abort(a.sock);
            done.push(Outcome { job: a.job, result: Err(format!("{}: not finished in time", self.target.describe())) });
        }
        for job in self.queue.drain(..) {
            done.push(Outcome { job, result: Err(format!("{}: not sent in time", self.target.describe())) });
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printer_addresses() {
        let t = Target::parse("ipp://192.168.1.20/printers/Office").unwrap();
        assert_eq!(t.kind, Kind::Ipp { path: "/printers/Office".into() });
        assert_eq!((t.host, t.port, t.format), ([192, 168, 1, 20], 631, Format::Pdf));
        let t = Target::parse("socket://10.0.0.9").unwrap();
        assert_eq!((t.kind, t.port, t.format), (Kind::Socket, 9100, Format::Pcl));
        let t = Target::parse("socket://10.0.0.9:9101?format=pdf").unwrap();
        assert_eq!((t.port, t.format), (9101, Format::Pdf));
        let t = Target::parse("ipp://10.0.0.9:8631?format=pcl").unwrap();
        assert_eq!((t.kind, t.port, t.format), (Kind::Ipp { path: "/ipp/print".into() }, 8631, Format::Pcl));
        assert!(Target::parse("ipp://printer.local/printers/x").unwrap_err().contains("IPv4"));
        assert!(Target::parse("ipps://10.0.0.1/").unwrap_err().contains("encrypted"));
        assert!(Target::parse("Office").is_err());
        assert!(Target::parse("socket://10.0.0.1?colour=yes").is_err());
    }

    #[test]
    fn ipp_request_encoding() {
        let t = Target::parse("ipp://10.0.0.5/printers/LJ").unwrap();
        let r = print_job_request(&t, "Doc 1", 7);
        assert_eq!(&r[..8], &[1, 1, 0, 2, 0, 0, 0, 7]);
        assert_eq!(r[8], 1);
        // the first attribute: charset
        assert_eq!(r[9], 0x47);
        assert_eq!(&r[10..12], &[0, 18]);
        assert_eq!(&r[12..30], b"attributes-charset");
        assert_eq!(&r[30..32], &[0, 5]);
        assert_eq!(&r[32..37], b"utf-8");
        let text = String::from_utf8_lossy(&r);
        assert!(text.contains("ipp://10.0.0.5:631/printers/LJ"));
        assert!(text.contains("application/pdf"));
        assert_eq!(*r.last().unwrap(), 3);
        let h = String::from_utf8(http_head(&t, 1234)).unwrap();
        assert!(h.starts_with("POST /printers/LJ HTTP/1.1\r\n"));
        assert!(h.contains("Content-Length: 1234\r\n") && h.ends_with("\r\n\r\n"));
    }

    fn ipp_answer(status: u16, job: Option<u32>, msg: Option<&str>) -> Vec<u8> {
        let mut b = vec![1, 1];
        b.extend_from_slice(&status.to_be_bytes());
        b.extend_from_slice(&7u32.to_be_bytes());
        b.push(1);
        attr(&mut b, 0x47, "attributes-charset", b"utf-8");
        if let Some(m) = msg {
            attr(&mut b, 0x41, "status-message", m.as_bytes());
        }
        if let Some(j) = job {
            b.push(2);
            attr(&mut b, 0x21, "job-id", &j.to_be_bytes());
        }
        b.push(3);
        b
    }

    #[test]
    fn answers() {
        let body = ipp_answer(0, Some(42), None);
        let mut a = format!("HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        a.extend_from_slice(&body);
        // incomplete, then complete
        assert!(parse_answer(&a[..a.len() - 3], false).is_none());
        assert_eq!(parse_answer(&a, false), Some(Ok("job 42".into())));
        // chunked, after a 100 Continue
        let mut c = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        c.extend_from_slice(format!("{:x}\r\n", 5).as_bytes());
        c.extend_from_slice(&body[..5]);
        c.extend_from_slice(b"\r\n");
        assert!(parse_answer(&c, false).is_none());
        c.extend_from_slice(format!("{:x}\r\n", body.len() - 5).as_bytes());
        c.extend_from_slice(&body[5..]);
        c.extend_from_slice(b"\r\n0\r\n\r\n");
        assert_eq!(parse_answer(&c, false), Some(Ok("job 42".into())));
        // refusals
        let body = ipp_answer(0x040a, None, Some("Unsupported format"));
        let mut a = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        a.extend_from_slice(&body);
        let e = parse_answer(&a, false).unwrap().unwrap_err();
        assert!(e.contains("0x040a") && e.contains("Unsupported format"), "{e}");
        let e = parse_answer(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n", false).unwrap().unwrap_err();
        assert!(e.contains("password"));
        let e = parse_answer(b"HTTP/1.1 404 Not Found\r\n\r\n", true).unwrap().unwrap_err();
        assert!(e.contains("no such printer"));
    }

    #[test]
    fn raw_jobs_are_wrapped() {
        let t = Target::parse("socket://10.0.0.9").unwrap();
        let v = raw_job(&t, b"\x1bEhello\x0c", b"%PDF");
        assert!(v.starts_with(b"\x1b%-12345X@PJL ENTER LANGUAGE = PCL\r\n\x1bEhello\x0c"));
        assert!(v.ends_with(b"\x1b%-12345X"));
    }
}
