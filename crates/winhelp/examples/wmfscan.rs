use std::collections::BTreeMap;
fn main() {
    let h = winhelp::HlpFile::open(std::env::args().nth(1).unwrap()).unwrap();
    let mut counts: BTreeMap<u16, usize> = BTreeMap::new();
    for n in 0..200u16 {
        let Some(f) = h.file(&format!("|bm{n}")) else { continue };
        for (i, (hdr, data)) in winhelp::picture::metafiles(f).into_iter().enumerate() {
            println!("bm{n}.{i}: {:?} {} bytes", hdr, data.len());
            let mut p = 18;
            while p + 6 <= data.len() {
                let size = u32::from_le_bytes(data[p..p + 4].try_into().unwrap()) as usize;
                let func = u16::from_le_bytes(data[p + 4..p + 6].try_into().unwrap());
                *counts.entry(func).or_default() += 1;
                if func == 0x0f43 && n == 29 { println!("  {:02x?}", &data[p+6..p+6+80]); }
                if size < 3 { break; }
                p += size * 2;
            }
        }
    }
    for (f, c) in counts { println!("{f:#06x}: {c}"); }
}
