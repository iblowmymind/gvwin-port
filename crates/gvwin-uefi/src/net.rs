//! Ethernet through the firmware's Simple Network Protocol: GVWin's NDIS / ODI network on a
//! bare-metal PC. Frames go out and come in whole (Pilot builds the Ethernet header); the
//! workstation's address is its processor ID, so the interface takes that address when it can
//! and receives promiscuously otherwise.
use crate::efi::{self, SimpleNetwork};
use mesa::agents::NetDevice;

pub struct Snp {
    snp: *mut SimpleNetwork,
    /// transmit buffers the interface has not given back yet
    in_flight: Vec<Box<[u8]>>,
    rx: Vec<u8>,
}

/// The first network interface and its permanent MAC address.
pub fn open(station: Option<[u8; 6]>) -> Result<(Snp, [u8; 6]), String> {
    let handles = efi::handles(&efi::SIMPLE_NETWORK_GUID);
    let snp = handles
        .iter()
        .filter_map(|&h| efi::protocol::<SimpleNetwork>(h, &efi::SIMPLE_NETWORK_GUID))
        .map(|p| p.as_ptr())
        // SAFETY: Mode is valid while the protocol is installed.
        .find(|&p| unsafe { (*(*p).mode).if_type } == 1)
        .ok_or("no Ethernet interface")?;
    let mut mac = [0u8; 6];
    // SAFETY: SNP calls on an interface the firmware installed; buffers outlive the calls.
    unsafe {
        let mode = &*(*snp).mode;
        if mode.state == efi::SNP_STOPPED && efi::is_error(((*snp).start)(snp)) {
            return Err("cannot start the interface".into());
        }
        if (*(*snp).mode).state == efi::SNP_STARTED && efi::is_error(((*snp).initialize)(snp, 0, 0))
        {
            return Err("cannot initialise the interface".into());
        }
        let mode = &*(*snp).mode;
        mac.copy_from_slice(&mode.permanent_address[..6]);
        let mut own_address = false;
        if let Some(s) = station {
            if mode.mac_address_changeable {
                let mut a = [0u8; 32];
                a[..6].copy_from_slice(&s);
                own_address = !efi::is_error(((*snp).station_address)(snp, false, &a));
            }
        }
        let supported = mode.receive_filter_mask;
        let mut want = efi::RECEIVE_UNICAST
            | efi::RECEIVE_BROADCAST
            | efi::RECEIVE_MULTICAST
            | efi::RECEIVE_PROMISCUOUS_MULTICAST;
        if !own_address {
            want |= efi::RECEIVE_PROMISCUOUS;
        }
        let enable = want & supported;
        let disable = supported & !enable;
        ((*snp).receive_filters)(snp, enable, disable, false, 0, core::ptr::null());
        eprintln!(
            "net: Ethernet {} ({}){}",
            mac.iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(":"),
            if own_address {
                "station address set"
            } else {
                "promiscuous"
            },
            if mode.media_present_supported && !mode.media_present {
                ", no link"
            } else {
                ""
            }
        );
    }
    Ok((
        Snp {
            snp,
            in_flight: Vec::new(),
            rx: vec![0; 1600],
        },
        mac,
    ))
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
                .retain(|b| b.as_ptr() as *mut core::ffi::c_void != buf);
        }
    }
}

impl NetDevice for Snp {
    fn send(&mut self, frame: &[u8]) -> bool {
        self.recycle();
        if self.in_flight.len() > 32 {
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
        self.in_flight.push(b);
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
