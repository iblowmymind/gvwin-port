//! Keeping the firmware's SMM code away from the xHCI controller while a device is polled.
//!
//! Insyde's USB stack drives one xHCI controller from two places: the UEFI (DXE) driver, which
//! a synchronous transfer runs in, and a copy in SMM, entered by an SMI that the controller
//! raises for its events (USBLEGCTLSTS, "USB SMI Enable"). Both take events off the same
//! event ring and share its dequeue pointer. From the disassembly of an HP laptop's BIOS
//! (F.65): the SMM side takes every pending event; the DXE side notes the dequeue pointer only
//! after it has rung the doorbell, with no lock. An SMI in between takes the event the DXE side
//! then waits for: a transfer's report is lost, and a command (each poll that ends without a
//! report needs two) is waited for up to 5 seconds with the main loop standing still. Every SMI
//! also stops all processors for as long as its handler runs.
//!
//! So the controller's SMI is switched off for the duration of each poll and on again after it.
//! It is level-triggered: what the firmware still has to see (a device plugged in) raises the
//! SMI when it is switched on again. Nothing else is touched; in particular the controller
//! stays owned by the BIOS, without which Insyde's driver refuses transfers.

/// USBLEGSUP: "HC BIOS Owned Semaphore".
const BIOS_OWNED: u32 = 1 << 16;
/// USBLEGCTLSTS: "USB SMI Enable".
const SMI_ENABLE: u32 = 1;
/// USBLEGCTLSTS: SMI status bits that writing 1 clears (29 to 31); they are written as 0.
const WRITE_1_CLEARS: u32 = 7 << 29;

/// A controller's memory-mapped registers.
pub trait Registers {
    fn read(&self, offset: u32) -> Option<u32>;
    fn write(&self, offset: u32, value: u32);
}

/// The offset of an xHCI controller's USB Legacy Support capability (USBLEGSUP; USBLEGCTLSTS
/// follows it).
pub fn legacy_support(r: &impl Registers) -> Option<u32> {
    // HCCPARAMS1: the first extended capability, in 32-bit words from the start
    let params = r.read(0x10).filter(|&v| v != !0)?;
    let mut at = params >> 16 << 2;
    // (bounded: a broken list must not hang the program)
    for _ in 0..64 {
        if at == 0 {
            return None;
        }
        let cap = r.read(at).filter(|&v| v != !0)?;
        if cap & 0xff == 1 {
            return Some(at);
        }
        let next = cap >> 8 & 0xff;
        if next == 0 {
            return None;
        }
        at += next << 2;
    }
    None
}

/// Whether the BIOS owns the controller, and whether its events raise SMIs.
pub fn state(r: &impl Registers, legacy: u32) -> Option<(bool, bool)> {
    let owner = r.read(legacy)?;
    let control = r.read(legacy + 4)?;
    Some((owner & BIOS_OWNED != 0, control & SMI_ENABLE != 0))
}

/// Switch the SMI off, if it is on and the BIOS owns the controller. Returns whether it is off
/// now because of this call (and has to be switched on again).
pub fn mask(r: &impl Registers, legacy: u32) -> bool {
    if state(r, legacy) != Some((true, true)) {
        return false;
    }
    let Some(control) = r.read(legacy + 4).filter(|&v| v != !0) else { return false };
    r.write(legacy + 4, control & !WRITE_1_CLEARS & !SMI_ENABLE);
    // (the read also makes sure that the write has reached the controller)
    let _ = r.read(legacy + 4);
    true
}

/// Switch the SMI on again after `mask`.
pub fn unmask(r: &impl Registers, legacy: u32) {
    if let Some(control) = r.read(legacy + 4).filter(|&v| v != !0) {
        r.write(legacy + 4, control & !WRITE_1_CLEARS | SMI_ENABLE);
        let _ = r.read(legacy + 4);
    }
}

#[cfg(target_os = "uefi")]
pub use hardware::{close, count, give_up, open, quiet};

#[cfg(target_os = "uefi")]
mod hardware {
    use super::Registers;
    use crate::efi::{self, PciIo};
    use core::arch::x86_64::__cpuid;
    use core::ptr::null_mut;
    use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};

    const MAX: usize = 4;

    /// An xHCI controller with a legacy support capability. Statics, as in `usb`: the panic
    /// hook switches the SMI on again.
    struct Controller {
        io: AtomicPtr<PciIo>,
        legacy: AtomicU32,
        masked: AtomicBool,
    }

    static CONTROLLERS: [Controller; MAX] = [const {
        Controller { io: AtomicPtr::new(null_mut()), legacy: AtomicU32::new(0), masked: AtomicBool::new(false) }
    }; MAX];
    static ENABLED: AtomicBool = AtomicBool::new(false);
    /// the processor counts SMIs (MSR_SMI_COUNT)
    static COUNTS: AtomicBool = AtomicBool::new(false);

    struct Bar(*mut PciIo);

    impl Registers for Bar {
        fn read(&self, offset: u32) -> Option<u32> {
            let mut v = 0u32;
            // SAFETY: a 32-bit read in BAR 0; PciIo checks the offset against the BAR's size.
            let s = unsafe { ((*self.0).mem_read)(self.0, efi::PCI_WIDTH_32, 0, offset as u64, 1, (&mut v as *mut u32).cast()) };
            (!efi::is_error(s)).then_some(v)
        }

        fn write(&self, offset: u32, value: u32) {
            let mut v = value;
            // SAFETY: as above, a write; only `mask` and `unmask` write, to USBLEGCTLSTS.
            unsafe { ((*self.0).mem_write)(self.0, efi::PCI_WIDTH_32, 0, offset as u64, 1, (&mut v as *mut u32).cast()) };
        }
    }

    /// Find the xHCI controllers and log how each is set. `on`: switch SMIs off during polls.
    pub fn open(on: bool) {
        COUNTS.store(counts_smis(), Ordering::Relaxed);
        let mut n = 0;
        for h in efi::handles(&efi::PCI_IO_GUID) {
            let Some(io) = efi::protocol::<PciIo>(h, &efi::PCI_IO_GUID) else { continue };
            let io = io.as_ptr();
            let mut class = [0u8; 4];
            // SAFETY: a configuration-space read of 4 bytes (revision, interface, subclass,
            // class) into a buffer of that size.
            let s = unsafe { ((*io).pci_read)(io, efi::PCI_WIDTH_8, 8, 4, class.as_mut_ptr().cast()) };
            if efi::is_error(s) || class[1..] != [0x30, 0x03, 0x0c] {
                continue;
            }
            let bar = Bar(io);
            let Some(legacy) = super::legacy_support(&bar) else {
                eprintln!("usb: xHCI controller without legacy support: no SMIs to keep away");
                continue;
            };
            let state = super::state(&bar, legacy);
            eprintln!(
                "usb: xHCI controller, legacy support at {legacy:#x}: {:#010x} {:#010x}{}",
                bar.read(legacy).unwrap_or(!0),
                bar.read(legacy + 4).unwrap_or(!0),
                match state {
                    Some((true, true)) if on => "; its SMI is switched off during each poll",
                    Some((true, true)) => "; its SMI is left on",
                    Some((true, false)) => "; owned by the BIOS, SMI off at present",
                    _ => "; not owned by the BIOS",
                }
            );
            if n < MAX {
                CONTROLLERS[n].legacy.store(legacy, Ordering::Relaxed);
                CONTROLLERS[n].io.store(io, Ordering::Release);
                n += 1;
            }
        }
        ENABLED.store(on && n > 0, Ordering::Release);
    }

    /// Run `f`, which uses the USB devices, with the controllers' SMIs switched off.
    pub fn quiet<T>(f: impl FnOnce() -> T) -> T {
        if ENABLED.load(Ordering::Acquire) {
            for c in &CONTROLLERS {
                let io = c.io.load(Ordering::Acquire);
                if !io.is_null() && !c.masked.load(Ordering::Acquire) && super::mask(&Bar(io), c.legacy.load(Ordering::Relaxed)) {
                    c.masked.store(true, Ordering::Release);
                }
            }
        }
        let r = f();
        restore();
        r
    }

    fn restore() {
        for c in &CONTROLLERS {
            if c.masked.swap(false, Ordering::AcqRel) {
                super::unmask(&Bar(c.io.load(Ordering::Acquire)), c.legacy.load(Ordering::Relaxed));
            }
        }
    }

    /// Leave the SMIs alone from now on. Returns whether they were being switched off.
    pub fn give_up() -> bool {
        ENABLED.swap(false, Ordering::AcqRel)
    }

    /// As the firmware had it, for good (also from the panic hook).
    pub fn close() {
        ENABLED.store(false, Ordering::Release);
        restore();
    }

    /// MSR_SMI_COUNT exists on Intel processors since Nehalem; reading an MSR that does not
    /// exist crashes, so a hypervisor's processor is not asked.
    fn counts_smis() -> bool {
        let (vendor, features) = (__cpuid(0), __cpuid(1));
        let intel = (vendor.ebx, vendor.edx, vendor.ecx) == (0x756e_6547, 0x4965_6e69, 0x6c65_746e);
        let family = features.eax >> 8 & 0xf;
        let model = features.eax >> 4 & 0xf | features.eax >> 12 & 0xf0;
        // (0x55 and up: Skylake and later; older models' numbers are mixed with Atoms')
        intel && family == 6 && model >= 0x55 && features.ecx >> 31 == 0
    }

    /// SMIs since the machine was reset, where the processor counts them.
    pub fn count() -> Option<u32> {
        if !COUNTS.load(Ordering::Relaxed) {
            return None;
        }
        let v: u32;
        // SAFETY: MSR_SMI_COUNT, read-only, on a processor known to have it; UEFI programs
        // run in ring 0.
        unsafe {
            core::arch::asm!("rdmsr", in("ecx") 0x34u32, out("eax") v, out("edx") _, options(nomem, nostack, preserves_flags));
        }
        Some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    /// A controller whose legacy support capability is second in the list. As the hardware:
    /// a pending event raises an SMI whenever the SMI is on, and its handler takes the event.
    struct Fake {
        regs: RefCell<BTreeMap<u32, u32>>,
        pending: Cell<bool>,
        smis: Cell<u32>,
        cleared: Cell<u32>,
    }

    impl Fake {
        fn new(owner: u32, control: u32) -> Fake {
            let regs = [(0x10, 0x2000 << 16 | 0x77c1), (0x8000, 0x0000_1b02), (0x806c, owner | 1), (0x8070, control)];
            Fake { regs: RefCell::new(regs.into()), pending: Cell::new(false), smis: Cell::new(0), cleared: Cell::new(0) }
        }

        fn event(&self) {
            self.pending.set(true);
            self.deliver();
        }

        fn deliver(&self) {
            if self.pending.get() && self.regs.borrow()[&0x8070] & SMI_ENABLE != 0 {
                self.pending.set(false);
                self.smis.set(self.smis.get() + 1);
            }
        }
    }

    impl Registers for Fake {
        fn read(&self, offset: u32) -> Option<u32> {
            self.regs.borrow().get(&offset).copied()
        }

        fn write(&self, offset: u32, value: u32) {
            assert_eq!(offset, 0x8070, "only USBLEGCTLSTS is written");
            self.cleared.set(self.cleared.get() | value & WRITE_1_CLEARS);
            self.regs.borrow_mut().insert(offset, value);
            self.deliver();
        }
    }

    #[test]
    fn finds_the_capability() {
        assert_eq!(legacy_support(&Fake::new(BIOS_OWNED, 1)), Some(0x806c));
        // the end of the list, and a list that runs out of the registers
        let r = Fake::new(BIOS_OWNED, 1);
        r.regs.borrow_mut().insert(0x8000, 0x0002);
        assert_eq!(legacy_support(&r), None);
        r.regs.borrow_mut().insert(0x8000, 0xff02);
        assert_eq!(legacy_support(&r), None);
        r.regs.borrow_mut().insert(0x10, 0x77c1);
        assert_eq!(legacy_support(&r), None);
    }

    #[test]
    fn an_event_during_a_poll_is_left_to_the_poll() {
        let r = Fake::new(BIOS_OWNED, 0xe000_e011);
        r.event();
        assert_eq!((r.smis.get(), r.pending.get()), (1, false), "without masking SMM takes it");
        assert!(mask(&r, 0x806c));
        r.event();
        assert_eq!((r.smis.get(), r.pending.get()), (1, true));
        // the other bits stay, and no status is cleared behind the firmware's back
        assert_eq!(r.read(0x8070), Some(0x0000_e010));
        // an event the poll did not take is seen by the firmware afterwards
        unmask(&r, 0x806c);
        assert_eq!((r.smis.get(), r.pending.get()), (2, false));
        assert_eq!(r.read(0x8070), Some(0x0000_e011));
        assert_eq!(r.cleared.get(), 0);
    }

    #[test]
    fn leaves_other_controllers_alone() {
        // SMI off already: it must not be switched on afterwards
        assert!(!mask(&Fake::new(BIOS_OWNED, 0), 0x806c));
        // taken over from the BIOS
        assert!(!mask(&Fake::new(0, 1), 0x806c));
    }
}
