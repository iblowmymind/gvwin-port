//! Diagnostics. std writes `println!` / `eprintln!` to the system table's ConOut / StdErr, which
//! the firmware draws over the screen. While GlobalView runs, both point at a text-output
//! protocol of our own that copies the text to the first serial port (when there is one) and
//! keeps it for GVWIN.LOG; the firmware's console is kept for messages meant for the user.
use crate::efi::{self, Status, TextOutput, TextOutputMode};
use std::sync::Mutex;

static LOG: Mutex<Vec<u8>> = Mutex::new(Vec::new());
/// Bytes of LOG not yet appended to the log file.
static PENDING: Mutex<usize> = Mutex::new(0);

/// The firmware's console output, for messages to the user.
static mut FIRMWARE_CON_OUT: *mut TextOutput = core::ptr::null_mut();
static mut FIRMWARE_STD_ERR: *mut TextOutput = core::ptr::null_mut();

mod serial {
    use core::arch::asm;
    const COM1: u16 = 0x3f8;

    unsafe fn outb(port: u16, v: u8) {
        unsafe {
            asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack, preserves_flags))
        };
    }
    unsafe fn inb(port: u16) -> u8 {
        let v: u8;
        unsafe {
            asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack, preserves_flags))
        };
        v
    }

    /// A 16550 at COM1 (its scratch register keeps what is written to it).
    pub fn present() -> bool {
        // SAFETY: port I/O to the legacy COM1 range; harmless when there is no UART.
        unsafe {
            outb(COM1 + 7, 0x5a);
            if inb(COM1 + 7) != 0x5a {
                return false;
            }
            outb(COM1 + 7, 0xa5);
            inb(COM1 + 7) == 0xa5
        }
    }

    pub fn write(bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                put(b'\r');
            }
            put(b);
        }
    }

    fn put(b: u8) {
        // SAFETY: as above; wait (bounded) for the transmit holding register to empty.
        unsafe {
            for _ in 0..10_000 {
                if inb(COM1 + 5) & 0x20 != 0 {
                    break;
                }
            }
            outb(COM1, b);
        }
    }
}

static mut SERIAL: bool = false;

fn append(bytes: &[u8]) {
    // SAFETY: SERIAL is written once in install() before any output is redirected.
    if unsafe { SERIAL } {
        serial::write(bytes);
    }
    if let Ok(mut l) = LOG.try_lock() {
        // keep the last megabyte
        if l.len() > 1 << 20 {
            let cut = l.len() - (1 << 19);
            l.drain(..cut);
            if let Ok(mut p) = PENDING.try_lock() {
                *p = (*p).min(l.len());
            }
        }
        l.extend_from_slice(bytes);
        if let Ok(mut p) = PENDING.try_lock() {
            *p += bytes.len();
        }
    }
}

unsafe extern "efiapi" fn output_string(_this: *mut TextOutput, s: *const u16) -> Status {
    let mut n = 0;
    // SAFETY: OutputString receives a NUL-terminated UCS-2 string.
    unsafe {
        while *s.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        // the UEFI convention is CR LF; keep plain LF
        append(text.replace('\r', "").as_bytes());
    }
    efi::SUCCESS
}
unsafe extern "efiapi" fn ok_bool(_this: *mut TextOutput, _b: bool) -> Status {
    efi::SUCCESS
}
unsafe extern "efiapi" fn ok_str(_this: *mut TextOutput, _s: *const u16) -> Status {
    efi::SUCCESS
}
unsafe extern "efiapi" fn query_mode(
    _this: *mut TextOutput,
    mode: usize,
    cols: *mut usize,
    rows: *mut usize,
) -> Status {
    if mode != 0 {
        return efi::ERR_UNSUPPORTED;
    }
    // SAFETY: the caller passes valid out pointers.
    unsafe {
        *cols = 80;
        *rows = 25;
    }
    efi::SUCCESS
}
unsafe extern "efiapi" fn ok_usize(_this: *mut TextOutput, _v: usize) -> Status {
    efi::SUCCESS
}
unsafe extern "efiapi" fn ok_none(_this: *mut TextOutput) -> Status {
    efi::SUCCESS
}
unsafe extern "efiapi" fn ok_pos(_this: *mut TextOutput, _c: usize, _r: usize) -> Status {
    efi::SUCCESS
}

static mut MODE: TextOutputMode = TextOutputMode {
    max_mode: 1,
    mode: 0,
    attribute: 7,
    cursor_column: 0,
    cursor_row: 0,
    cursor_visible: false,
};
static mut LOGGER: TextOutput = TextOutput {
    reset: ok_bool,
    output_string,
    test_string: ok_str,
    query_mode,
    set_mode: ok_usize,
    set_attribute: ok_usize,
    clear_screen: ok_none,
    set_cursor_position: ok_pos,
    enable_cursor: ok_bool,
    mode: core::ptr::null_mut(),
};

fn update_crc(st: *mut efi::SystemTable) {
    // SAFETY: the system table header is followed by `header_size` bytes of table.
    unsafe {
        (*st).hdr.crc32 = 0;
        let mut crc = 0;
        (efi::boot_services().calculate_crc32)(st.cast(), (*st).hdr.header_size as usize, &mut crc);
        (*st).hdr.crc32 = crc;
    }
}

/// Send ConOut and StdErr to the log (and COM1).
pub fn install() {
    let st = efi::system_table();
    // SAFETY: single-threaded; the statics are only touched here and in restore().
    unsafe {
        SERIAL = serial::present();
        LOGGER.mode = &raw mut MODE;
        FIRMWARE_CON_OUT = (*st).con_out;
        FIRMWARE_STD_ERR = (*st).std_err;
        (*st).con_out = &raw mut LOGGER;
        (*st).std_err = &raw mut LOGGER;
        update_crc(st);
    }
}

/// The firmware's console again (before returning to the firmware).
pub fn restore() {
    let st = efi::system_table();
    // SAFETY: as in install().
    unsafe {
        if FIRMWARE_CON_OUT.is_null() {
            return;
        }
        (*st).con_out = FIRMWARE_CON_OUT;
        (*st).std_err = FIRMWARE_STD_ERR;
        update_crc(st);
        FIRMWARE_CON_OUT = core::ptr::null_mut();
    }
}

/// The firmware's console output (drawn on the screen), whether or not the log is installed.
pub fn console() -> *mut TextOutput {
    // SAFETY: plain read of a pointer set in install().
    unsafe {
        if FIRMWARE_CON_OUT.is_null() {
            (*efi::system_table()).con_out
        } else {
            FIRMWARE_CON_OUT
        }
    }
}

/// Text taken since the last call (to append to the log file).
pub fn take_pending() -> Vec<u8> {
    let l = LOG.lock().unwrap();
    let mut p = PENDING.lock().unwrap();
    let n = (*p).min(l.len());
    *p = 0;
    l[l.len() - n..].to_vec()
}
