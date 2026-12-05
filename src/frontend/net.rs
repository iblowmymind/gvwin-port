//! Host networks for the Ethernet agent (mesa::agents::NetworkAgent), in place of GVWMAIN's
//! EVD.386 driver over NDIS or ODI:
//!
//! * **NetHub** (Dodo, github.com/devhawala/dodo): a TCP connection to the hub (default
//!   localhost:3333) carrying every frame as a 2-byte big-endian length followed by the raw
//!   Ethernet frame; the hub passes each frame to all other attached machines (Dodo XNS
//!   servers, other emulators).
//! * **PCap**: a real network interface through libpcap (Linux, macOS) or Npcap (Windows),
//!   loaded when the network is opened; the interface is put in promiscuous mode because the
//!   workstation's Ethernet address is its processor ID, not the interface's own address.
//!
//! GVWIN.INI `[Network]`: `Network_Type=None|NetHub|PCap` (GVWin's NDIS, ODI and XNS mean
//! PCap), `NetHubHost`, `NetHubPort`, `Device` (a pcap interface name; default the first
//! interface that is up and not a loopback).
use mesa::agents::NetDevice;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::mpsc;

/// Open the network GVWIN.INI asks for; None for no network.
pub fn open(ini: &super::ini::Ini) -> Result<Option<Box<dyn NetDevice>>, String> {
    let kind = ini.get_or("Network", "Network_Type", "None").trim().to_ascii_lowercase();
    match kind.as_str() {
        "" | "none" => Ok(None),
        "nethub" => {
            let host = ini.get_or("Network", "NetHubHost", "localhost").trim().to_string();
            let port = ini.get_int("Network", "NetHubPort", 3333) as u16;
            Ok(Some(Box::new(NetHub::connect(&host, port)?)))
        }
        "pcap" | "ndis" | "odi" | "xns" => {
            let dev = ini.get("Network", "Device").map(|d| d.trim().to_string()).filter(|d| !d.is_empty());
            Ok(Some(Box::new(Pcap::open(dev.as_deref())?)))
        }
        other => Err(format!("[Network] Network_Type={other}: not None, NetHub or PCap")),
    }
}

// ----------------------------------------------------------------------------------- NetHub

pub struct NetHub {
    out: TcpStream,
    rx: mpsc::Receiver<Vec<u8>>,
}

impl NetHub {
    pub fn connect(host: &str, port: u16) -> Result<NetHub, String> {
        let s = TcpStream::connect((host, port)).map_err(|e| format!("NetHub {host}:{port}: {e}"))?;
        let _ = s.set_nodelay(true);
        let mut inp = s.try_clone().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut len = [0u8; 2];
            while inp.read_exact(&mut len).is_ok() {
                let mut f = vec![0u8; u16::from_be_bytes(len) as usize];
                if inp.read_exact(&mut f).is_err() || tx.send(f).is_err() {
                    break;
                }
            }
        });
        Ok(NetHub { out: s, rx })
    }
}

impl NetDevice for NetHub {
    fn send(&mut self, frame: &[u8]) -> bool {
        let mut b = Vec::with_capacity(frame.len() + 2);
        b.extend_from_slice(&(frame.len() as u16).to_be_bytes());
        b.extend_from_slice(frame);
        self.out.write_all(&b).is_ok()
    }
    fn recv(&mut self) -> Option<Vec<u8>> {
        self.rx.try_recv().ok()
    }
}

// ------------------------------------------------------------------------------------- PCap

#[repr(C)]
struct PcapPkthdr {
    ts: [std::os::raw::c_long; 2],
    caplen: u32,
    len: u32,
}

#[repr(C)]
struct PcapIf {
    next: *mut PcapIf,
    name: *const std::os::raw::c_char,
    description: *const std::os::raw::c_char,
    addresses: *mut std::ffi::c_void,
    flags: u32,
}
const PCAP_IF_LOOPBACK: u32 = 1;
const PCAP_IF_UP: u32 = 2;

type Handle = *mut std::ffi::c_void;

pub struct Pcap {
    _lib: libloading::Library,
    handle: Handle,
    next_ex: unsafe extern "C" fn(Handle, *mut *mut PcapPkthdr, *mut *const u8) -> i32,
    sendpacket: unsafe extern "C" fn(Handle, *const u8, i32) -> i32,
    close: unsafe extern "C" fn(Handle),
}

fn library() -> Result<libloading::Library, String> {
    let names: &[&str] = if cfg!(windows) {
        // Npcap installs its DLLs in System32\Npcap (WinPcap compatible mode: System32)
        &["C:\\Windows\\System32\\Npcap\\wpcap.dll", "wpcap.dll"]
    } else if cfg!(target_os = "macos") {
        &["libpcap.A.dylib", "/usr/lib/libpcap.A.dylib", "libpcap.dylib"]
    } else {
        &["libpcap.so.1", "libpcap.so.0.8", "libpcap.so"]
    };
    let mut err = String::new();
    for n in names {
        match unsafe { libloading::Library::new(n) } {
            Ok(l) => return Ok(l),
            Err(e) => err = e.to_string(),
        }
    }
    Err(format!("{} not found ({err}); install {}", names[0], if cfg!(windows) { "Npcap (npcap.com)" } else { "libpcap" }))
}

impl Pcap {
    pub fn open(device: Option<&str>) -> Result<Pcap, String> {
        let lib = library()?;
        unsafe {
            let sym = |n: &[u8]| -> Result<*const (), String> {
                lib.get::<*const ()>(n).map(|s| *s).map_err(|e| format!("libpcap: {e}"))
            };
            let open_live: unsafe extern "C" fn(*const std::os::raw::c_char, i32, i32, i32, *mut std::os::raw::c_char) -> Handle = std::mem::transmute(sym(b"pcap_open_live\0")?);
            let setnonblock: unsafe extern "C" fn(Handle, i32, *mut std::os::raw::c_char) -> i32 = std::mem::transmute(sym(b"pcap_setnonblock\0")?);
            let findalldevs: unsafe extern "C" fn(*mut *mut PcapIf, *mut std::os::raw::c_char) -> i32 = std::mem::transmute(sym(b"pcap_findalldevs\0")?);
            let freealldevs: unsafe extern "C" fn(*mut PcapIf) = std::mem::transmute(sym(b"pcap_freealldevs\0")?);
            let mut errbuf = [0 as std::os::raw::c_char; 256];
            let errtext = |b: &[std::os::raw::c_char]| std::ffi::CStr::from_ptr(b.as_ptr()).to_string_lossy().into_owned();
            let name = match device {
                Some(d) => d.to_string(),
                None => {
                    let mut all: *mut PcapIf = std::ptr::null_mut();
                    if findalldevs(&mut all, errbuf.as_mut_ptr()) != 0 {
                        return Err(format!("pcap: {}", errtext(&errbuf)));
                    }
                    let mut found = None;
                    let mut p = all;
                    while !p.is_null() {
                        let d = &*p;
                        if d.flags & PCAP_IF_LOOPBACK == 0 && d.flags & PCAP_IF_UP != 0 && !d.name.is_null() {
                            found = Some(std::ffi::CStr::from_ptr(d.name).to_string_lossy().into_owned());
                            break;
                        }
                        p = d.next;
                    }
                    freealldevs(all);
                    found.ok_or("pcap: no network interface is up (set [Network] Device=)")?
                }
            };
            let cname = std::ffi::CString::new(name.clone()).map_err(|e| e.to_string())?;
            let handle = open_live(cname.as_ptr(), 2048, 1, 1, errbuf.as_mut_ptr());
            if handle.is_null() {
                return Err(format!("pcap {name}: {}", errtext(&errbuf)));
            }
            setnonblock(handle, 1, errbuf.as_mut_ptr());
            Ok(Pcap {
                next_ex: std::mem::transmute(sym(b"pcap_next_ex\0")?),
                sendpacket: std::mem::transmute(sym(b"pcap_sendpacket\0")?),
                close: std::mem::transmute(sym(b"pcap_close\0")?),
                handle,
                _lib: lib,
            })
        }
    }
}

impl NetDevice for Pcap {
    fn send(&mut self, frame: &[u8]) -> bool {
        // Ethernet's minimum frame: 60 bytes before the checksum (the adapter padded these)
        let mut f = frame.to_vec();
        if f.len() < 60 {
            f.resize(60, 0);
        }
        unsafe { (self.sendpacket)(self.handle, f.as_ptr(), f.len() as i32) == 0 }
    }
    fn recv(&mut self) -> Option<Vec<u8>> {
        unsafe {
            let mut h: *mut PcapPkthdr = std::ptr::null_mut();
            let mut d: *const u8 = std::ptr::null();
            if (self.next_ex)(self.handle, &mut h, &mut d) == 1 && !h.is_null() && !d.is_null() {
                Some(std::slice::from_raw_parts(d, (*h).caplen as usize).to_vec())
            } else {
                None
            }
        }
    }
}

impl Drop for Pcap {
    fn drop(&mut self) {
        unsafe { (self.close)(self.handle) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nethub_framing() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut hub = NetHub::connect("127.0.0.1", port).unwrap();
        let (mut peer, _) = l.accept().unwrap();
        assert!(hub.send(&[1, 2, 3]));
        let mut b = [0u8; 5];
        peer.read_exact(&mut b).unwrap();
        assert_eq!(b, [0, 3, 1, 2, 3]);
        peer.write_all(&[0, 2, 9, 8]).unwrap();
        let t = std::time::Instant::now();
        loop {
            if let Some(f) = hub.recv() {
                assert_eq!(f, vec![9, 8]);
                break;
            }
            assert!(t.elapsed().as_secs() < 5);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}
