//! The PC's file systems (every FAT volume the firmware can read: ESPs, other partitions, USB
//! sticks) as drive letters for PC File Access. C: is the volume GVWin started from. Volumes
//! are numbered as `FS0:` (the boot volume), `FS1:`, ... in the firmware's order, as the log
//! lists them; GVWIN.INI `[Drives]` takes
//!
//! * `D=FS1:` or `D=FS1:\DOCS` – a volume by number (and a directory on it);
//! * `D=LABEL=DATA` or `D=LABEL=DATA\DOCS` – a volume by its label;
//! * `D=\SHARED` – a directory on the boot volume;
//!
//! and with `[UEFI] AutoDrives=TRUE` (the default) the volumes no entry names get the free
//! letters from D: on, like DOS gave its drives letters.
use crate::efi::{self, DevicePathToText, FileProtocol, LoadedImage, SimpleFileSystem};
use gvwin::frontend::ini::Ini;
use std::path::PathBuf;

pub struct Volume {
    /// the root as a path std opens (the device path in text form, then `\`)
    pub root: PathBuf,
    pub label: String,
    pub boot: bool,
}

fn text(handle: efi::Handle) -> Option<String> {
    let dp = efi::protocol::<u8>(handle, &efi::DEVICE_PATH_GUID)?;
    let conv = efi::locate::<DevicePathToText>(&efi::DEVICE_PATH_TO_TEXT_GUID)?.as_ptr();
    // SAFETY: the conversion returns a pool string, freed here.
    unsafe {
        let s = ((*conv).convert_device_path_to_text)(dp.as_ptr().cast(), false, false);
        if s.is_null() {
            return None;
        }
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        let t = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        (efi::boot_services().free_pool)(s.cast());
        Some(t)
    }
}

fn label(handle: efi::Handle) -> String {
    let Some(fs) = efi::protocol::<SimpleFileSystem>(handle, &efi::SIMPLE_FILE_SYSTEM_GUID) else {
        return String::new();
    };
    let fs = fs.as_ptr();
    // SAFETY: the volume's root is opened, queried into a buffer of the size it asks for, and
    // closed.
    unsafe {
        let mut root: *mut FileProtocol = core::ptr::null_mut();
        if efi::is_error(((*fs).open_volume)(fs, &mut root)) || root.is_null() {
            return String::new();
        }
        let mut buf = vec![0u64; 64];
        let mut size = buf.len() * 8;
        let s = ((*root).get_info)(
            root,
            &efi::FILE_SYSTEM_INFO_GUID,
            &mut size,
            buf.as_mut_ptr().cast(),
        );
        ((*root).close)(root);
        if efi::is_error(s) || size <= 36 {
            return String::new();
        }
        let bytes = std::slice::from_raw_parts(buf.as_ptr() as *const u8, size);
        let units: Vec<u16> = bytes[36..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        String::from_utf16_lossy(&units).trim().to_string()
    }
}

/// Every file system, the boot volume first.
pub fn list() -> Vec<Volume> {
    // SAFETY: the loaded image protocol of this program.
    let boot = efi::protocol::<LoadedImage>(efi::image_handle(), &efi::LOADED_IMAGE_GUID)
        .map(|li| unsafe { (*li.as_ptr()).device_handle });
    let mut v: Vec<Volume> = efi::handles(&efi::SIMPLE_FILE_SYSTEM_GUID)
        .into_iter()
        .filter_map(|h| {
            let t = text(h)?;
            Some(Volume {
                root: PathBuf::from(format!("{t}/\\")),
                label: label(h),
                boot: Some(h) == boot,
            })
        })
        .collect();
    v.sort_by_key(|x| !x.boot);
    v
}

/// The `[Drives]` entries (letter, host path) for PC File Access.
pub fn drives(ini: &Ini, vols: &[Volume], auto: bool) -> Vec<(char, PathBuf)> {
    let mut out: Vec<(char, PathBuf)> = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    // a volume root, then the rest of the entry as a directory on it
    let on = |root: &PathBuf, rest: &str| -> PathBuf {
        let mut p = root.clone();
        for part in rest.split('\\').filter(|s| !s.is_empty()) {
            p.push(part);
        }
        p
    };
    for c in 'A'..='Z' {
        let Some(v) = ini
            .get("Drives", &c.to_string())
            .map(str::trim)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        let upper = v.to_ascii_uppercase();
        let found = if let Some(rest) = upper.strip_prefix("FS") {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            let after = &v[2 + digits.len()..];
            match (digits.parse::<usize>(), after.strip_prefix(':')) {
                (Ok(n), Some(path)) if n < vols.len() => Some((n, path.to_string())),
                _ => {
                    eprintln!("drives: {c}={v}: no such volume");
                    continue;
                }
            }
        } else if upper.starts_with("LABEL=") {
            let spec = &v[6..];
            let (name, path) = spec.split_once('\\').map_or((spec, ""), |(n, p)| (n, p));
            match vols
                .iter()
                .position(|x| x.label.eq_ignore_ascii_case(name.trim()))
            {
                Some(n) => Some((n, path.to_string())),
                None => {
                    eprintln!("drives: {c}={v}: no volume labelled {name}");
                    continue;
                }
            }
        } else {
            None
        };
        match found {
            Some((n, path)) => {
                used.push(n);
                out.push((c, on(&vols[n].root, &path)));
            }
            None => out.push((c, PathBuf::from(v))),
        }
    }
    if auto {
        let taken: Vec<char> = out.iter().map(|(c, _)| *c).collect();
        let mut letters = ('D'..='Z').filter(|l| !taken.contains(l));
        for (_, vol) in vols
            .iter()
            .enumerate()
            .filter(|(n, v)| !v.boot && !used.contains(n))
        {
            let Some(l) = letters.next() else { break };
            out.push((l, vol.root.clone()));
        }
    }
    out
}
