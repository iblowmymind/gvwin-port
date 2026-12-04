//! mkvol <GVWBASE.DAT> <out.dsk> <MB>: create an empty GVWin volume (MakeVolume).
use pilotfs::{makevol, RawDisk};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let base = std::fs::read(&a[1]).expect("base");
    let mb: u32 = a[3].parse().expect("MB");
    let g = makevol::geometry(mb);
    let mut d = RawDisk::create(std::path::Path::new(&a[2]), g.total_pages as u64).expect("create");
    let g = makevol::make_volume(&mut d, &base, mb, false).expect("make_volume");
    println!("{g:?}");
}
