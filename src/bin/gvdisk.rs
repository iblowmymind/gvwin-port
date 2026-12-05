//! gvdisk: inspect and convert GVWin virtual disks.
//!
//!   gvdisk info <disk>                show format, logical size and space in use
//!   gvdisk to-raw <disk> <out>        plain GVWIN001.DSK (as the original GVWIN uses)
//!   gvdisk to-dynamic <disk> <out>    dynamically allocated GVWDSK container
//!   gvdisk timezone <disk> [host|TZ]  show or set Pilot's time zone (as GVWin Setup set it)
use pilotfs::{copy_pages, open_disk, DynamicDisk, PageStore, RawDisk};
use std::path::Path;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let r = match (a.get(1).map(|s| s.as_str()), a.len()) {
        (Some("info"), 3) => info(Path::new(&a[2])),
        (Some("to-raw"), 4) => convert(Path::new(&a[2]), Path::new(&a[3]), false),
        (Some("to-dynamic"), 4) => convert(Path::new(&a[2]), Path::new(&a[3]), true),
        (Some("timezone"), 3 | 4) => timezone(Path::new(&a[2]), a.get(3).map(|s| s.as_str())),
        _ => {
            eprintln!("usage: gvdisk info <disk> | to-raw <disk> <out> | to-dynamic <disk> <out> | timezone <disk> [host|TZ]");
            std::process::exit(2)
        }
    };
    if let Err(e) = r {
        eprintln!("gvdisk: {e}");
        std::process::exit(1);
    }
}

fn info(p: &Path) -> std::io::Result<()> {
    let d = open_disk(p)?;
    let dynamic = DynamicDisk::open(p).ok();
    let used = std::fs::metadata(p)?.len();
    println!("format:        {}", if dynamic.is_some() { "dynamic (GVWDSK)" } else { "raw" });
    println!("logical size:  {} pages ({} MB)", d.pages(), d.pages() * 512 >> 20);
    println!("file size:     {} bytes", used);
    if let Some(dd) = dynamic {
        println!("allocated:     {} bytes", dd.allocated_bytes());
    }
    Ok(())
}

fn convert(from: &Path, to: &Path, dynamic: bool) -> std::io::Result<()> {
    let mut src = open_disk(from)?;
    let pages = src.pages();
    let mut dst: Box<dyn PageStore> = if dynamic {
        Box::new(DynamicDisk::create(to, pages)?)
    } else {
        Box::new(RawDisk::create(to, pages)?)
    };
    copy_pages(src.as_mut(), dst.as_mut())?;
    println!("{} -> {} ({} pages)", from.display(), to.display(), pages);
    Ok(())
}

fn timezone(p: &Path, spec: Option<&str>) -> std::io::Result<()> {
    let mut d = open_disk(p)?;
    if let Some(spec) = spec {
        let tp = gvwin::hosttz::params(spec).ok_or_else(|| std::io::Error::other(format!("{spec}: not a time-zone rule")))?;
        pilotfs::timeparams::set_time_parameters(d.as_mut(), &tp)?;
    }
    match pilotfs::timeparams::time_parameters(d.as_mut())? {
        Some(t) => println!(
            "{} {}h{:02} of Greenwich, daylight-saving time {}",
            if t.direction == 0 { "west" } else { "east" },
            t.zone,
            t.minutes,
            if t.begin_dst == 0 && t.end_dst == 0 { "none".to_string() } else { format!("from day {} to day {}", t.begin_dst, t.end_dst) }
        ),
        None => println!("no time parameters"),
    }
    Ok(())
}
