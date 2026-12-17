//! The i8042 keyboard controller, polled: a PS/2 keyboard (scan code set 2 translated to set 1)
//! and a PS/2 mouse. The firmware's own PS/2 drivers read the controller from a timer, so they
//! are disconnected first and reconnected when GlobalView ends.
use super::decode::{Ps2Mouse, Set1};
use super::Event;
use crate::efi;
use core::arch::asm;

const DATA: u16 = 0x60;
const STATUS: u16 = 0x64;
const OUTPUT_FULL: u8 = 0x01;
const INPUT_FULL: u8 = 0x02;
const AUX_DATA: u8 = 0x20;

fn inb(port: u16) -> u8 {
    let v: u8;
    // SAFETY: i8042 port I/O.
    unsafe {
        asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags))
    };
    v
}

fn outb(port: u16, v: u8) {
    // SAFETY: i8042 port I/O.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags))
    };
}

fn wait_input_empty() -> bool {
    for _ in 0..2000 {
        if inb(STATUS) & INPUT_FULL == 0 {
            return true;
        }
        efi::stall(10);
    }
    false
}

fn command(c: u8) -> bool {
    wait_input_empty() && {
        outb(STATUS, c);
        true
    }
}

fn write_data(b: u8) -> bool {
    wait_input_empty() && {
        outb(DATA, b);
        true
    }
}

fn read_data(timeout_ms: usize) -> Option<u8> {
    for _ in 0..timeout_ms * 10 {
        if inb(STATUS) & OUTPUT_FULL != 0 {
            return Some(inb(DATA));
        }
        efi::stall(100);
    }
    None
}

fn flush() {
    for _ in 0..64 {
        if inb(STATUS) & OUTPUT_FULL == 0 {
            break;
        }
        inb(DATA);
        efi::stall(50);
    }
}

/// Send a byte to the mouse and wait for its ACK.
fn mouse_send(b: u8) -> bool {
    command(0xd4) && write_data(b) && read_data(50) == Some(0xfa)
}

pub struct Ps2 {
    keyboard: Set1,
    mouse: Option<Ps2Mouse>,
    /// firmware PS/2 device handles that were disconnected
    handles: Vec<efi::Handle>,
}

impl Ps2 {
    /// Take over the controller if the firmware describes a PS/2 keyboard or mouse (ACPI
    /// PNP0303 / PNP0F03 / PNP0F13), or `force`.
    pub fn open(force: bool) -> Option<Ps2> {
        let mut handles = Vec::new();
        for guid in [
            efi::SIMPLE_TEXT_INPUT_EX_GUID,
            efi::SIMPLE_POINTER_GUID,
            efi::DEVICE_PATH_GUID,
        ] {
            for h in efi::handles(&guid) {
                let ids = efi::acpi_pnp_ids(h);
                if ids.iter().any(|&i| matches!(i, 0x0303 | 0x0f03 | 0x0f13))
                    && !handles.contains(&h)
                {
                    handles.push(h);
                }
            }
        }
        if handles.is_empty() && !force {
            return None;
        }
        if inb(STATUS) == 0xff {
            return None;
        }
        for &h in &handles {
            efi::disconnect(h);
        }
        // devices off while the controller is set up
        command(0xad);
        command(0xa7);
        flush();
        // configuration: no interrupts (polled), translation to set 1, both clocks on
        let mut config = if command(0x20) {
            read_data(20).unwrap_or(0x45)
        } else {
            0x45
        };
        config = (config & !0x33) | 0x40;
        command(0x60);
        write_data(config);
        command(0xae);
        // the keyboard scans again (the firmware may have disabled it)
        write_data(0xf4);
        let _ = read_data(50);
        // a mouse on the auxiliary port (whether or not the firmware lists one): defaults
        // (100 samples/s, 4 counts/mm, 3-byte packets), then data reporting on
        command(0xa8);
        let mouse = mouse_send(0xf6).then(|| {
            // the IntelliMouse knock (sample rates 200, 100, 80) turns on the wheel: the mouse
            // then reports ID 3 and sends four-byte packets
            let knocked = [200u8, 100, 80].iter().all(|&r| mouse_send(0xf3) && mouse_send(r));
            let wheel = knocked && mouse_send(0xf2) && read_data(50) == Some(3);
            mouse_send(0xf3);
            mouse_send(100);
            mouse_send(0xf4).then_some(Ps2Mouse::with_wheel(wheel))
        });
        let mouse = mouse.flatten();
        if mouse.as_ref().is_some_and(|m| m.wheel) {
            eprintln!("ps2: mouse wheel");
        }
        flush();
        eprintln!(
            "ps2: keyboard{} ({} firmware device(s) disconnected)",
            if mouse.is_some() { " and mouse" } else { "" },
            handles.len()
        );
        Some(Ps2 {
            keyboard: Set1::default(),
            mouse,
            handles,
        })
    }

    pub fn has_mouse(&self) -> bool {
        self.mouse.is_some()
    }

    pub fn poll(&mut self, out: &mut Vec<Event>) {
        crate::checkpoints::cp(0x0700);
        for _ in 0..256 {
            let s = inb(STATUS);
            if s & OUTPUT_FULL == 0 {
                break;
            }
            let b = inb(DATA);
            if s & AUX_DATA != 0 {
                if let Some(m) = self.mouse.as_mut() {
                    m.byte(b, out);
                }
            } else if let Some(e) = self.keyboard.byte(b) {
                out.push(e);
            }
        }
        crate::checkpoints::cp(0x0800);
    }

    /// Keyboard lights: Scroll Lock, Num Lock, Caps Lock. The ACKs are dropped by the decoder.
    pub fn set_leds(&mut self, scroll: bool, num: bool, caps: bool) {
        write_data(0xed);
        efi::stall(500);
        write_data(scroll as u8 | (num as u8) << 1 | (caps as u8) << 2);
    }

    /// Give the controller back to the firmware.
    pub fn close(&mut self) {
        if self.mouse.take().is_some() {
            command(0xd4);
            write_data(0xf5);
        }
        flush();
        for &h in &self.handles {
            efi::reconnect(h);
        }
    }
}
