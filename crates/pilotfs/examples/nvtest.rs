//! nvtest <NATIVINS.DL_ expanded> <GVWBASE> <out dir> <MB>: MakeVolume through the interpreter.
use pilotfs::nativins::{entry, load_mq, Nativins};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let img = load_mq(&std::fs::read(&a[1]).unwrap()).unwrap();
    let mut nv = Nativins::new(&img, true).unwrap();
    let dir = std::path::PathBuf::from(&a[3]);
    nv.map_file("gvwin001.dsk", dir.join("GVWIN001.DSK"));
    nv.map_file("gvwbase.dat", std::path::PathBuf::from(&a[2]));
    let mb: u32 = a[4].parse().unwrap();
    let dp = nv.put_str("C:\\GVWIN001.DSK").unwrap();
    let bp = nv.put_str("C:\\GVWIN\\gvwbase.dat").unwrap();
    let t = std::time::Instant::now();
    let r = nv.call(entry::MAKE_VOLUME, dp, bp, mb, 0, &[1]);
    println!("{r:?} {} insns in {:?}", nv.instructions(), t.elapsed());
    for l in &nv.log { println!("{l}"); }
}
