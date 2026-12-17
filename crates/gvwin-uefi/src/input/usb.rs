//! USB keyboards and mice in HID boot protocol, read through the firmware's USB I/O protocol:
//! the firmware's keyboard and mouse drivers are disconnected from the interface and its
//! interrupt endpoint is polled by the host controller driver. Reports arrive through the
//! asynchronous-transfer callback (persistent periodic transfers, the usage the firmware's
//! own keyboard driver makes of the same driver); synchronous polling is a diagnostic option.
//! All USB I/O calls run at TPL_CALLBACK as edk2's USB keyboard driver does, because the
//! host controller driver is not reentrant against application-TPL transfer processing.
use super::decode::{HidKeyboard, HidMouse};
use super::Event;
use crate::efi::{self, UsbDeviceRequest, UsbEndpointDescriptor, UsbInterfaceDescriptor, UsbIo};
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::sync::atomic::{AtomicUsize, Ordering};

const SLOTS: usize = 256;
/// Ample for boot-protocol input reports; the transfer length is a buffer size, not a
/// report-format assumption (a 64-byte endpoint does not have 64-byte HID reports).
const REPORT: usize = 16;
const POLL_TIMEOUT_MS: usize = 1;
const USB_ERR_NAK: u32 = 0x10;
const USB_ERR_TIMEOUT: u32 = 0x40;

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

/// How USB interrupt endpoints are read (`uefi.usb`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsbMode {
    /// asynchronous reports, except where their firmware callback path is known to freeze
    Auto,
    /// asynchronous reports everywhere (the original behavior)
    Async,
    /// short synchronous interrupt transfers everywhere
    Poll,
    /// do not take USB input devices over (diagnostic)
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Active {
    Async,
    Poll,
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
    report_len: usize,
    error_reported: bool,
    input_reported: bool,
    pending: Option<(usize, [u8; REPORT])>,
    kind: Kind,
}

pub struct Usb {
    devices: Vec<Device>,
    active: Active,
    next: usize,
}

fn no_report(status: efi::Status, usb_status: u32) -> bool {
    status == efi::TIMEOUT || matches!(usb_status, USB_ERR_TIMEOUT | USB_ERR_NAK)
}

/// USB I/O protocol calls at TPL_CALLBACK, as the edk2/OpenCore USB keyboard driver does:
/// the host controller driver's own event processing runs at raised TPLs, and calls made
/// at TPL_APPLICATION can be preempted mid-transfer by it (the driver is not reentrant).
fn at_tpl_callback<T>(f: impl FnOnce() -> T) -> T {
    // SAFETY: boot services are alive; the level is restored before returning.
    let old = unsafe { (efi::boot_services().raise_tpl)(efi::TPL_CALLBACK) };
    let r = f();
    // SAFETY: restoring the level raise_tpl returned.
    unsafe { (efi::boot_services().restore_tpl)(old) };
    r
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
    let ptr = if data.is_empty() {
        core::ptr::null_mut()
    } else {
        data.as_mut_ptr().cast()
    };
    let mut status = 0u32;
    // SAFETY: a class request on our own interface; data outlives the synchronous call. A
    // no-data transfer gets a null data pointer, not an empty slice's dangling pointer.
    let s = at_tpl_callback(|| unsafe {
        ((*io).control_transfer)(
            io,
            &mut req,
            dir,
            100,
            ptr,
            data.len(),
            &mut status,
        )
    });
    !efi::is_error(s)
}

impl Usb {
    pub fn empty() -> Usb {
        Usb {
            devices: Vec::new(),
            active: Active::Async,
            next: 0,
        }
    }

    /// Every boot-protocol keyboard and mouse.
    pub fn open(mode: UsbMode) -> Usb {
        let vendor = efi::firmware_vendor();
        let _ = vendor;
        if mode == UsbMode::Off {
            eprintln!("usb: input devices left to the firmware");
            return Usb::empty();
        }
        let active = match mode {
            UsbMode::Async => Active::Async,
            UsbMode::Poll | UsbMode::Off => Active::Poll,
            UsbMode::Auto => Active::Async,
        };
        if active == Active::Poll {
            eprintln!("usb: synchronous interrupt polling");
        }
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
            let mut pending = None;
            if active == Active::Poll {
                let mut data = [0u8; REPORT];
                let mut actual = len;
                let mut usb_status = 0u32;
                // SAFETY: data is a writable len-byte buffer and outlives the synchronous call.
                let status = at_tpl_callback(|| unsafe {
                    ((*io).sync_interrupt_transfer)(
                        io,
                        ep,
                        data.as_mut_ptr().cast(),
                        &mut actual,
                        POLL_TIMEOUT_MS,
                        &mut usb_status,
                    )
                });
                if (efi::is_error(status) || usb_status != 0) && !no_report(status, usb_status) {
                    eprintln!("usb: endpoint {ep:#x} cannot be polled ({status:#x}/{usb_status:#x})");
                    efi::reconnect(h);
                    continue;
                }
                if !efi::is_error(status) && usb_status == 0 && actual > 0 {
                    pending = Some((actual.min(REPORT), data));
                }
            }
            if active == Active::Async {
                // SAFETY: the callback stays valid for the program's life; the transfer is
                // cancelled in close().
                let s = at_tpl_callback(|| unsafe {
                    ((*io).async_interrupt_transfer)(
                        io,
                        ep,
                        true,
                        interval.max(1) as usize,
                        len,
                        Some(on_report),
                        index as *mut c_void,
                    )
                });
                if efi::is_error(s) {
                    efi::reconnect(h);
                    continue;
                }
            }
            let kind = if ifd.interface_protocol == 1 {
                Kind::Keyboard(HidKeyboard::default())
            } else {
                Kind::Mouse(HidMouse::default())
            };
            eprintln!(
                "usb: {} on endpoint {ep:#x}, max packet {max_packet}, interval {interval}",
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
                report_len: len,
                error_reported: false,
                input_reported: false,
                pending,
                kind,
            });
        }
        Usb {
            devices,
            active,
            next: 0,
        }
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
        if self.active == Active::Poll {
            self.poll_sync(out);
            return;
        }
        loop {
            let tail = RING.tail.load(Ordering::Relaxed);
            if tail == RING.head.load(Ordering::Acquire) {
                break;
            }
            // SAFETY: slots between tail and head are complete and not written until the tail
            // moves on.
            let (dev, n, data) = unsafe { *RING.slots[tail % SLOTS].get() };
            RING.tail.store(tail.wrapping_add(1), Ordering::Release);
            if let Some(d) = self.devices.get_mut(dev) {
                if !d.input_reported {
                    let what = if matches!(d.kind, Kind::Keyboard(_)) {
                        "keyboard"
                    } else {
                        "mouse"
                    };
                    eprintln!("usb: {what} endpoint {:#x} report, {n} bytes", d.endpoint);
                    d.input_reported = true;
                }
                match &mut d.kind {
                    Kind::Keyboard(k) => k.report(&data[..n], out),
                    Kind::Mouse(m) => m.report(&data[..n], out),
                }
            }
        }
    }

    /// Poll one endpoint per main-loop iteration: a synchronous interrupt transfer blocks for
    /// up to its timeout, so serially polling every endpoint would make the emulator sluggish.
    fn poll_sync(&mut self, out: &mut Vec<Event>) {
        if self.devices.is_empty() {
            return;
        }
        let index = self.next % self.devices.len();
        self.next = (index + 1) % self.devices.len();
        let d = &mut self.devices[index];
        if let Some((n, data)) = d.pending.take() {
            match &mut d.kind {
                Kind::Keyboard(k) => k.report(&data[..n], out),
                Kind::Mouse(m) => m.report(&data[..n], out),
            }
            return;
        }
        let mut data = [0u8; REPORT];
        let mut len = d.report_len;
        let mut usb_status = 0u32;
        crate::checkpoints::cp(0x0400 + index as u16);
        // SAFETY: data is a writable report_len-byte buffer and outlives the synchronous call.
        let io = d.io;
        let endpoint = d.endpoint;
        let status = at_tpl_callback(|| unsafe {
            ((*io).sync_interrupt_transfer)(
                io,
                endpoint,
                data.as_mut_ptr().cast(),
                &mut len,
                POLL_TIMEOUT_MS,
                &mut usb_status,
            )
        });
        crate::checkpoints::cp(0x0500 + index as u16);
        if efi::is_error(status) || usb_status != 0 {
            if !no_report(status, usb_status) && !d.error_reported {
                eprintln!(
                    "usb: endpoint {:#x} transfer error {status:#x}/{usb_status:#x}",
                    d.endpoint
                );
                d.error_reported = true;
            }
            return;
        }
        let n = len.min(REPORT);
        if n == 0 {
            return;
        }
        if !d.input_reported {
            let what = if matches!(d.kind, Kind::Keyboard(_)) {
                "keyboard"
            } else {
                "mouse"
            };
            eprintln!("usb: {what} endpoint {:#x} report, {n} bytes", d.endpoint);
            d.input_reported = true;
        }
        crate::checkpoints::cp(0x0600);
        match &mut d.kind {
            Kind::Keyboard(k) => k.report(&data[..n], out),
            Kind::Mouse(m) => m.report(&data[..n], out),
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
            if self.active == Active::Async {
                // SAFETY: cancels the transfer started in open().
                at_tpl_callback(|| unsafe {
                    ((*d.io).async_interrupt_transfer)(
                        d.io,
                        d.endpoint,
                        false,
                        0,
                        0,
                        None,
                        core::ptr::null_mut(),
                    );
                });
            }
            efi::reconnect(d.handle);
        }
    }
}
