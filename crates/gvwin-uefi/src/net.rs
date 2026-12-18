//! Ethernet through the firmware's Simple Network Protocol: GVWin's NDIS / ODI network on a
//! bare-metal PC. Frames go out and come in whole (Pilot builds the Ethernet header); the
//! workstation's address is its processor ID, so the interface takes that address when it can
//! and receives promiscuously otherwise.
//!
//! The interface is opened EXCLUSIVE: when the firmware's own network stack (MNP, with PXE or
//! HTTP boot on) is bound to it, that is stopped first, so it cannot take our received frames
//! and transmit completions from under us. It is given back when the program ends.
use crate::efi::{self, SimpleNetwork};
use mesa::agents::NetDevice;
use mesa::clock::Instant;
use std::time::Duration;

/// Transmit buffers waiting for the interface to give them back.
const MAX_IN_FLIGHT: usize = 32;
/// A buffer the interface has not given back after this is assumed done with: a transmit
/// takes microseconds, and some drivers never report completions.
const TX_FORGET: Duration = Duration::from_secs(2);

pub struct Snp {
    handle: efi::Handle,
    snp: *mut SimpleNetwork,
    /// opened EXCLUSIVE (closed and the firmware's drivers reconnected on drop)
    exclusive: bool,
    /// transmit buffers the interface has not given back yet, and when they were sent
    in_flight: Vec<(Box<[u8]>, Instant)>,
    forgotten: bool,
    rx: Vec<u8>,
}

fn mac_text(m: &[u8]) -> String {
    m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":")
}

/// The Ethernet interfaces, best first: link up, then link unknown, then link down (several
/// appear on laptops with Wi-Fi, docks and USB adapters).
fn candidates() -> Vec<(efi::Handle, *mut SimpleNetwork)> {
    let mut v: Vec<(u8, efi::Handle, *mut SimpleNetwork)> = Vec::new();
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for h in efi::handles(&efi::SIMPLE_NETWORK_GUID) {
        let Some(p) = efi::protocol::<SimpleNetwork>(h, &efi::SIMPLE_NETWORK_GUID) else { continue };
        let p = p.as_ptr();
        // SAFETY: Mode is valid while the protocol is installed.
        let (if_type, supported, present, mac) = unsafe {
            let m = (*p).mode;
            ((*m).if_type, (*m).media_present_supported, (*m).media_present, (*m).permanent_address)
        };
        if if_type != 1 {
            continue;
        }
        let rank = match (supported, present) {
            (true, true) => 0,
            (false, _) => 1,
            (true, false) => 2,
        };
        // (one card can carry several SNP instances: they are logged once)
        if !seen.iter().any(|m| m[..] == mac[..6]) {
            seen.push(mac[..6].to_vec());
            eprintln!(
                "net: interface {} ({})",
                mac_text(&mac[..6]),
                ["link up", "link unknown", "no link"][rank as usize]
            );
        }
        v.push((rank, h, p));
    }
    v.sort_by_key(|c| c.0);
    v.into_iter().map(|c| (c.1, c.2)).collect()
}

/// The start of EFI_PCI_IO_PROTOCOL, up to configuration-space reads.
#[repr(C)]
struct PciIo {
    _poll_mem: usize,
    _poll_io: usize,
    _mem: [usize; 2],
    _io: [usize; 2],
    pci_read: unsafe extern "efiapi" fn(*mut PciIo, u32, u32, usize, *mut core::ffi::c_void) -> efi::Status,
}

/// Connect the firmware's drivers to every PCI network controller (class 02h): a fast boot
/// connects only what it boots from, so a network card can be there without an interface.
/// Returns how many controllers there are.
fn connect_network_controllers() -> usize {
    let mut n = 0;
    for h in efi::handles(&efi::PCI_IO_GUID) {
        let Some(io) = efi::protocol::<PciIo>(h, &efi::PCI_IO_GUID) else { continue };
        let mut class = [0u8; 4];
        // SAFETY: a configuration-space read of 4 bytes (revision, interface, subclass, class)
        // into a buffer of that size.
        let s = unsafe { ((*io.as_ptr()).pci_read)(io.as_ptr(), 0, 8, 4, class.as_mut_ptr().cast()) };
        if efi::is_error(s) || class[3] != 0x02 {
            continue;
        }
        n += 1;
        // SAFETY: ConnectController, recursively, with all drivers.
        unsafe {
            (efi::boot_services().connect_controller)(h, core::ptr::null_mut(), core::ptr::null_mut(), true);
        }
    }
    n
}

/// The best Ethernet interface and its permanent MAC address.
pub fn open(station: Option<[u8; 6]>) -> Result<(Snp, [u8; 6]), String> {
    let mut found = candidates();
    if found.is_empty() {
        let n = connect_network_controllers();
        if n > 0 {
            eprintln!("net: no interface yet; the firmware's drivers connected to {n} network controller(s)");
            found = candidates();
        }
    }
    let (handle, mut snp) = found.into_iter().next().ok_or("no Ethernet interface")?;
    // the firmware's network stack off this interface
    let mut exclusive = false;
    let mut p: *mut core::ffi::c_void = core::ptr::null_mut();
    // SAFETY: OpenProtocol EXCLUSIVE by this image; closed in Drop.
    let s = unsafe {
        (efi::boot_services().open_protocol)(
            handle,
            &efi::SIMPLE_NETWORK_GUID,
            &mut p,
            efi::image_handle(),
            core::ptr::null_mut(),
            efi::OPEN_PROTOCOL_EXCLUSIVE,
        )
    };
    if efi::is_error(s) || p.is_null() {
        eprintln!("net: the interface could not be opened exclusively ({s:#x}); the firmware's network stack may share it");
    } else {
        exclusive = true;
        snp = p.cast();
    }
    let mut dev = Snp {
        handle,
        snp,
        exclusive,
        in_flight: Vec::new(),
        forgotten: false,
        rx: vec![0; 1600],
    };
    let mut mac = [0u8; 6];
    // SAFETY: SNP calls on an interface the firmware installed; buffers outlive the calls.
    // Mode is read through the pointer each time: the calls change it.
    unsafe {
        let mode = (*snp).mode;
        if (*mode).state == efi::SNP_STOPPED && efi::is_error(((*snp).start)(snp)) {
            return Err("cannot start the interface".into());
        }
        if (*mode).state == efi::SNP_STARTED && efi::is_error(((*snp).initialize)(snp, 0, 0)) {
            return Err("cannot initialise the interface".into());
        }
        let permanent = (*mode).permanent_address;
        mac.copy_from_slice(&permanent[..6]);
        let mut own_address = false;
        if let Some(s) = station {
            if (*mode).mac_address_changeable {
                let mut a = [0u8; 32];
                a[..6].copy_from_slice(&s);
                own_address = !efi::is_error(((*snp).station_address)(snp, false, &a));
            }
        }
        // unicast and broadcast; multicast (XNS uses it) promiscuously, as RECEIVE_MULTICAST
        // needs a filter list; promiscuous when the station address could not be set. Drivers
        // that refuse a combination are asked for less.
        let supported = (*mode).receive_filter_mask;
        let base = efi::RECEIVE_UNICAST | efi::RECEIVE_BROADCAST;
        let extra = if own_address { 0 } else { efi::RECEIVE_PROMISCUOUS };
        let mut set = None;
        for want in [
            base | efi::RECEIVE_PROMISCUOUS_MULTICAST | extra,
            base | efi::RECEIVE_PROMISCUOUS | efi::RECEIVE_PROMISCUOUS_MULTICAST,
            base | efi::RECEIVE_PROMISCUOUS,
            base | extra,
            base,
        ] {
            let enable = want & supported;
            let disable = supported & !enable;
            let s = ((*snp).receive_filters)(snp, enable, disable, false, 0, core::ptr::null());
            if !efi::is_error(s) {
                set = Some(enable);
                break;
            }
        }
        let filters = match set {
            Some(f) => format!("filters {f:#x}"),
            None => "the receive filters could not be set".into(),
        };
        let promiscuous = set.is_some_and(|f| f & efi::RECEIVE_PROMISCUOUS != 0);
        eprintln!(
            "net: Ethernet {} ({}, {filters}){}",
            mac_text(&mac),
            if own_address {
                "station address set"
            } else if promiscuous {
                "promiscuous"
            } else if station.is_some() {
                "the processor ID could not be made its address and it cannot receive promiscuously: only frames to its own address arrive"
            } else {
                "its own address"
            },
            if (*mode).media_present_supported && !(*mode).media_present {
                ", no link"
            } else {
                ""
            }
        );
    }
    dev.snp = snp;
    Ok((dev, mac))
}

impl Snp {
    /// Take back transmit buffers the interface is done with.
    fn recycle(&mut self) {
        for _ in 0..64 {
            let mut irq = 0u32;
            let mut buf: *mut core::ffi::c_void = core::ptr::null_mut();
            // SAFETY: GetStatus returns a buffer pointer we passed to Transmit, or null.
            if efi::is_error(unsafe { ((*self.snp).get_status)(self.snp, &mut irq, &mut buf) })
                || buf.is_null()
            {
                break;
            }
            self.in_flight
                .retain(|b| b.0.as_ptr() as *mut core::ffi::c_void != buf);
        }
        let before = self.in_flight.len();
        self.in_flight.retain(|b| b.1.elapsed() < TX_FORGET);
        if self.in_flight.len() != before && !self.forgotten {
            self.forgotten = true;
            eprintln!("net: the interface does not report finished transmits; buffers are reused after {TX_FORGET:?}");
        }
    }
}

impl NetDevice for Snp {
    fn send(&mut self, frame: &[u8]) -> bool {
        self.recycle();
        if self.in_flight.len() >= MAX_IN_FLIGHT {
            return false;
        }
        let mut f = frame.to_vec();
        // the minimum Ethernet frame without the CRC
        if f.len() < 60 {
            f.resize(60, 0);
        }
        let b = f.into_boxed_slice();
        // SAFETY: header size 0: the buffer is the whole frame; it is kept until recycled.
        let s = unsafe {
            ((*self.snp).transmit)(
                self.snp,
                0,
                b.len(),
                b.as_ptr().cast(),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
            )
        };
        if efi::is_error(s) {
            return false;
        }
        self.in_flight.push((b, Instant::now()));
        true
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        let mut size = self.rx.len();
        // SAFETY: Receive writes at most `size` bytes into rx.
        let s = unsafe {
            ((*self.snp).receive)(
                self.snp,
                core::ptr::null_mut(),
                &mut size,
                self.rx.as_mut_ptr().cast(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                core::ptr::null_mut(),
            )
        };
        if efi::is_error(s) {
            return None;
        }
        Some(self.rx[..size.min(self.rx.len())].to_vec())
    }
}

impl Drop for Snp {
    /// The interface back to the firmware: the transmit buffers released (Shutdown resets the
    /// card, so none is still being read when they are freed), then the firmware's stack
    /// reconnected.
    fn drop(&mut self) {
        // SAFETY: SNP calls on the interface opened in open().
        unsafe {
            let snp = self.snp;
            if (*(*snp).mode).state == efi::SNP_INITIALIZED {
                // the card's own address again
                ((*snp).station_address)(snp, true, core::ptr::null());
                ((*snp).shutdown)(snp);
            }
            if (*(*snp).mode).state == efi::SNP_STARTED {
                ((*snp).stop)(snp);
            }
            if self.exclusive {
                (efi::boot_services().close_protocol)(
                    self.handle,
                    &efi::SIMPLE_NETWORK_GUID,
                    efi::image_handle(),
                    core::ptr::null_mut(),
                );
                efi::reconnect(self.handle);
            }
        }
        self.in_flight.clear();
    }
}
