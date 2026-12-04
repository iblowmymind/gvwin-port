//! Decompressor for Microsoft "SZDD" (COMPRESS.EXE / EXPAND.EXE) files, the format of
//! every `*.XX_` file on the GlobalView for Windows distribution media.

/// Returns `None` if `data` is not an SZDD file.
pub fn expand(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < 14 || &data[0..8] != b"SZDD\x88\xf0\x27\x33" || data[8] != b'A' {
        return None;
    }
    let out_len = u32::from_le_bytes([data[10], data[11], data[12], data[13]]) as usize;
    let mut out = Vec::with_capacity(out_len);
    let mut window = [0x20u8; 4096];
    let mut wpos: usize = 4096 - 16;
    let mut i = 14;
    while i < data.len() && out.len() < out_len {
        let ctrl = data[i];
        i += 1;
        for bit in 0..8 {
            if i >= data.len() || out.len() >= out_len {
                break;
            }
            if ctrl & (1 << bit) != 0 {
                let b = data[i];
                i += 1;
                out.push(b);
                window[wpos] = b;
                wpos = (wpos + 1) & 4095;
            } else {
                if i + 1 >= data.len() {
                    break;
                }
                let lo = data[i] as usize;
                let hi = data[i + 1] as usize;
                i += 2;
                let mut mpos = lo | ((hi & 0xF0) << 4);
                let len = (hi & 0x0F) + 3;
                for _ in 0..len {
                    let b = window[mpos];
                    mpos = (mpos + 1) & 4095;
                    out.push(b);
                    window[wpos] = b;
                    wpos = (wpos + 1) & 4095;
                }
            }
        }
    }
    out.truncate(out_len);
    Some(out)
}

/// The character SZDD stored in place of the trailing `_` of the file name.
pub fn missing_char(data: &[u8]) -> Option<u8> {
    if data.len() >= 10 && &data[0..4] == b"SZDD" && data[9] != 0 {
        Some(data[9])
    } else {
        None
    }
}

/// Reconstructs the expanded file name, e.g. `GVWIN.EX_` -> `GVWIN.EXE`.
pub fn expanded_name(name: &str, data: &[u8]) -> String {
    match missing_char(data) {
        Some(c) if name.ends_with('_') => {
            let mut s = name[..name.len() - 1].to_string();
            s.push((c as char).to_ascii_uppercase());
            s
        }
        _ => name.to_string(),
    }
}
