//! USB keyboards and mice in HID boot protocol, read through the firmware's USB I/O protocol:
//! the firmware's keyboard and mouse drivers are disconnected from the interface and its
//! interrupt endpoint is polled by the host controller driver, which hands each report to a
//! callback. The callback runs in the firmware's timer context and only queues the report.
use super::decode::{HidKeyboard, HidMouse};
use super::Event;
use crate::efi::{self, UsbDeviceRequest, UsbEndpointDescriptor, UsbInterfaceDescriptor, UsbIo};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

const SLOTS: usize = 256;
const REPORT: usize = 16;

/// Reports from the callback to the main loop: single producer (the host controller's
/// periodic timer, which does not nest), single consumer.
struct Ring {
    slots: [UnsafeCell<(usize, usize, [u8; REPORT])>; SLOTS],
    head: AtomicUsize,
    tail: AtomicUsize,
}

// SAFETY: slots are handed over through head / tail (single producer, single consumer).
unsafe impl Sync for Ring {}

static RING: Ring = Ring {
    slots: [const { UnsafeCell::new((0, 0, [0; REPORT])) }; SLOTS],
    head: AtomicUsize::new(0),
    tail: AtomicUsize::new(0),
};

unsafe extern "efiapi" fn on_report(
    data: *mut c_void,
    len: usize,
    ctx: *mut c_void,
    status: u32,
) -> efi::Status {
    if status != 0 || data.is_null() || len == 0 {
        return efi::SUCCESS;
    }
    let head = RING.head.load(Ordering::Relaxed);
    if head.wrapping_sub(RING.tail.load(Ordering::Acquire)) >= SLOTS {
        return efi::SUCCESS;
    }
    let n = len.min(REPORT);
    // SAFETY: slot `head` belongs to the producer until head is advanced; data has len bytes.
    unsafe {
        let slot = &mut *RING.slots[head % SLOTS].get();
        slot.0 = ctx as usize;
        slot.1 = n;
        slot.2[..n].copy_from_slice(std::slice::from_raw_parts(data as *const u8, n));
    }
    RING.head.store(head.wrapping_add(1), Ordering::Release);
    efi::SUCCESS
}

enum Kind {
    Keyboard(HidKeyboard),
    Mouse(HidMouse),
}

struct Device {
    handle: efi::Handle,
    io: *mut UsbIo,
    endpoint: u8,
    interface: u8,
    kind: Kind,
}

pub struct Usb {
    devices: Vec<Device>,
}

fn control(
    io: *mut UsbIo,
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    data: &mut [u8],
) -> bool {
    let mut req = UsbDeviceRequest {
        request_type,
        request,
        value,
        index,
        length: data.len() as u16,
    };
    let dir = if data.is_empty() {
        efi::USB_NO_DATA
    } else {
        efi::USB_DATA_OUT
    };
    let mut status = 0u32;
    // SAFETY: a class request on our own interface; data outlives the synchronous call.
    let s = unsafe {
        ((*io).control_transfer)(
            io,
            &mut req,
            dir,
            100,
            data.as_mut_ptr().cast(),
            data.len(),
            &mut status,
        )
    };
    !efi::is_error(s)
}

impl Usb {
    pub fn empty() -> Usb {
        Usb {
            devices: Vec::new(),
        }
    }

    /// Every boot-protocol keyboard and mouse.
    pub fn open() -> Usb {
        let mut devices = Vec::new();
        for h in efi::handles(&efi::USB_IO_GUID) {
            let Some(io) = efi::protocol::<UsbIo>(h, &efi::USB_IO_GUID) else {
                continue;
            };
            let io = io.as_ptr();
            let mut ifd = UsbInterfaceDescriptor::default();
            // SAFETY: UsbIo method calls with valid out pointers.
            if efi::is_error(unsafe { ((*io).get_interface_descriptor)(io, &mut ifd) }) {
                continue;
            }
            if ifd.interface_class != 3
                || ifd.interface_sub_class != 1
                || !matches!(ifd.interface_protocol, 1 | 2)
            {
                continue;
            }
            let mut endpoint = None;
            for i in 0..ifd.num_endpoints {
                let mut ed = UsbEndpointDescriptor::default();
                // SAFETY: as above.
                if efi::is_error(unsafe { ((*io).get_endpoint_descriptor)(io, i, &mut ed) }) {
                    continue;
                }
                if ed.attributes & 3 == 3 && ed.endpoint_address & 0x80 != 0 {
                    endpoint = Some((ed.endpoint_address, ed.max_packet_size, ed.interval));
                    break;
                }
            }
            let Some((ep, max_packet, interval)) = endpoint else {
                continue;
            };
            efi::disconnect(h);
            let iface = ifd.interface_number as u16;
            // SET_PROTOCOL (boot), SET_IDLE (report only on change)
            control(io, 0x21, 0x0b, 0, iface, &mut []);
            control(io, 0x21, 0x0a, 0, iface, &mut []);
            let index = devices.len();
            let len = (max_packet as usize).clamp(3, REPORT);
            // SAFETY: the callback stays valid for the program's life; the transfer is
            // cancelled in close().
            let s = unsafe {
                ((*io).async_interrupt_transfer)(
                    io,
                    ep,
                    true,
                    interval.max(1) as usize,
                    len,
                    Some(on_report),
                    index as *mut c_void,
                )
            };
            if efi::is_error(s) {
                efi::reconnect(h);
                continue;
            }
            let kind = if ifd.interface_protocol == 1 {
                Kind::Keyboard(HidKeyboard::default())
            } else {
                Kind::Mouse(HidMouse::default())
            };
            eprintln!(
                "usb: {} on endpoint {ep:#x}",
                if ifd.interface_protocol == 1 {
                    "keyboard"
                } else {
                    "mouse"
                }
            );
            devices.push(Device {
                handle: h,
                io,
                endpoint: ep,
                interface: ifd.interface_number,
                kind,
            });
        }
        Usb { devices }
    }

    pub fn has_keyboard(&self) -> bool {
        self.devices
            .iter()
            .any(|d| matches!(d.kind, Kind::Keyboard(_)))
    }

    pub fn has_mouse(&self) -> bool {
        self.devices
            .iter()
            .any(|d| matches!(d.kind, Kind::Mouse(_)))
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        loop {
            let tail = RING.tail.load(Ordering::Relaxed);
            if tail == RING.head.load(Ordering::Acquire) {
                break;
            }
            // SAFETY: slots between tail and head are complete and not written until the tail
            // moves on.
            let (dev, n, data) = unsafe { *RING.slots[tail % SLOTS].get() };
            RING.tail.store(tail.wrapping_add(1), Ordering::Release);
            match self.devices.get_mut(dev).map(|d| &mut d.kind) {
                Some(Kind::Keyboard(k)) => k.report(&data[..n], out),
                Some(Kind::Mouse(m)) => m.report(&data[..n], out),
                None => {}
            }
        }
    }

    /// Keyboard lights (HID output report: Num, Caps, Scroll).
    pub fn set_leds(&mut self, scroll: bool, num: bool, caps: bool) {
        let bits = num as u8 | (caps as u8) << 1 | (scroll as u8) << 2;
        for d in self
            .devices
            .iter()
            .filter(|d| matches!(d.kind, Kind::Keyboard(_)))
        {
            // SET_REPORT, output report 0
            control(d.io, 0x21, 0x09, 0x0200, d.interface as u16, &mut [bits]);
        }
    }

    /// Stop polling and give the devices back to the firmware's drivers.
    pub fn close(&mut self) {
        for d in self.devices.drain(..) {
            // SAFETY: cancels the transfer started in open().
            unsafe {
                ((*d.io).async_interrupt_transfer)(
                    d.io,
                    d.endpoint,
                    false,
                    0,
                    0,
                    None,
                    core::ptr::null_mut(),
                );
            }
            efi::reconnect(d.handle);
        }
    }
}
