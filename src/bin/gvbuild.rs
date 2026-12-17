//! gvbuild: build a GVWin virtual disk (GVWIN001.DSK) from the original CDs, doing what GVWin
//! Setup does, with Setup's own NATIVINS.DLL from the CD executed by pilotfs' x86 interpreter
//! (MakeVolume is the native port, byte-identical to it).
//!
//! 1. base install (2.1 CD): MakeVolume, InstallInit / InstallFile (pre-built Workspace chunks) /
//!    InstallEnd, then one fetch session for every selected module of every package;
//! 2. upgrade (2.2 CD, one language folder): InstallBootFile for the new boot file, then a fetch
//!    session with the changed files (as 2.2 Setup does on an existing disk).
//!
//! usage: gvbuild --cd <2.1 iso|iso.gz|dir> [--upgrade <2.2 iso|dir>] [--lang US]
//!                [--packages all|GVWORKS,DSA,...] [--modules all|"A,B"] [--size MB]
//!                [--out GVWIN001.DSK] [--work DIR]
use gvwin::packdesc::{self, Action};
use pilotfs::nativins::{entry, load_mq, Nativins, Outcome};
use pilotfs::{makevol, RawDisk};
use std::path::{Path, PathBuf};

struct Opts {
    cd: PathBuf,
    upgrade: Option<PathBuf>,
    lang: String,
    packages: Option<Vec<String>>,
    modules: Option<Vec<String>>,
    size: u32,
    out: PathBuf,
    work: PathBuf,
    printer_fonts: bool,
    /// only these printer font files (CD names, any case); None = all
    font_list: Option<Vec<String>>,
    /// add these printer fonts to the existing disk --out instead of building one
    add_fonts: Option<Vec<String>>,
    /// only print the names of the printer font files the CD has
    list_fonts: bool,
    dynamic: bool,
    /// config.toml machine.memory_mb (Setup's Advanced Config "real pages", in MB)
    memory_mb: u32,
    /// Pilot's time zone (Setup's SetMesaTimeParameters): a POSIX TZ rule, "host" or "none"
    timezone: String,
}

fn usage() -> ! {
    eprintln!(
        "usage: gvbuild --cd <2.1 iso|iso.gz|dir> [--upgrade <2.2 iso|iso.gz|dir>] [--lang US]\n\
         \t[--packages all|GVWORKS,DSA,...] [--modules all|\"A,B\"] [--size MB (default: maximum, {} MB)]\n\
         \t[--out GVWIN001.DSK] [--work DIR] [--printer-fonts on|off|FILE,FILE,...]\n\
         \t[--add-fonts FILE,FILE,... (add printer fonts to the existing disk --out)] [--list-printer-fonts]\n\
         \t[--format dynamic|raw (default dynamic: space is allocated as the disk fills)]\n\
         \t[--memory-mb N (config.toml machine.memory_mb, 1-31; default 31)]\n\
         \t[--timezone host|none|TZ (Pilot's time zone, as Setup set it; a POSIX TZ rule like EST5EDT,M3.2.0,M11.1.0; default host)]",
        makevol::max_megabytes()
    );
    std::process::exit(2)
}

fn list(v: &str) -> Option<Vec<String>> {
    if v.eq_ignore_ascii_case("all") {
        None
    } else {
        Some(v.split(',').map(|s| s.trim().to_string()).collect())
    }
}

fn parse_args() -> Opts {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts {
        cd: PathBuf::new(),
        upgrade: None,
        lang: "US".into(),
        packages: None,
        modules: None,
        size: makevol::max_megabytes(),
        out: PathBuf::from("GVWIN001.DSK"),
        work: std::env::temp_dir().join("gvbuild"),
        printer_fonts: true,
        font_list: None,
        add_fonts: None,
        list_fonts: false,
        dynamic: true,
        memory_mb: gvwin::frontend::settings::MAX_MEMORY_MB,
        timezone: "host".into(),
    };
    let mut i = 0;
    while i < a.len() {
        if a[i] == "--list-printer-fonts" {
            o.list_fonts = true;
            i += 1;
            continue;
        }
        let v = a.get(i + 1).cloned().unwrap_or_else(|| usage());
        match a[i].as_str() {
            "--cd" => o.cd = v.into(),
            "--upgrade" => o.upgrade = Some(v.into()),
            "--lang" => o.lang = v.to_ascii_uppercase(),
            "--packages" => o.packages = list(&v),
            "--modules" => o.modules = list(&v),
            "--size" => o.size = v.parse().unwrap_or_else(|_| usage()),
            "--out" => o.out = v.into(),
            "--work" => o.work = v.into(),
            "--format" => o.dynamic = match v.as_str() {
                "dynamic" => true,
                "raw" => false,
                _ => usage(),
            },
            "--timezone" => o.timezone = v,
            "--memory-mb" => o.memory_mb = v.parse().unwrap_or_else(|_| usage()),
            "--add-fonts" => o.add_fonts = Some(v.split(',').map(|n| n.trim().to_ascii_uppercase()).filter(|n| !n.is_empty()).collect()),
            "--printer-fonts" => match v.to_ascii_lowercase().as_str() {
                "0" | "false" | "no" | "off" => o.printer_fonts = false,
                "1" | "true" | "yes" | "on" | "all" => o.printer_fonts = true,
                // a comma-separated list of font file names
                l => {
                    o.printer_fonts = true;
                    o.font_list = Some(l.split(',').map(|n| n.trim().to_ascii_uppercase()).filter(|n| !n.is_empty()).collect());
                }
            },
            _ => usage(),
        }
        i += 2;
    }
    if o.cd.as_os_str().is_empty() {
        usage();
    }
    if o.size > makevol::max_megabytes() {
        eprintln!("gvbuild: {} MB exceeds the maximum GVWMAIN can address ({} MB)", o.size, makevol::max_megabytes());
        std::process::exit(2);
    }
    o
}

/// Make a CD available as a directory with SZDD files expanded.
fn stage_cd(cd: &Path, work: &Path) -> Result<PathBuf, String> {
    if cd.is_dir() {
        return Ok(cd.to_path_buf());
    }
    let dst = work.join(cd.file_name().map(|n| n.to_string_lossy().replace('.', "_")).unwrap_or_default());
    if !dst.join(".complete").exists() {
        eprintln!("extracting {} ...", cd.display());
        let mut iso = gvwin::iso9660::open_path(cd).map_err(|e| format!("{}: {e}", cd.display()))?;
        iso.extract_all(&dst, true).map_err(|e| e.to_string())?;
        std::fs::write(dst.join(".complete"), b"").map_err(|e| e.to_string())?;
    }
    Ok(dst)
}

fn child(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.path().is_dir() && e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// Package directories: subdirectories with a PACKDESC.TXT (GVWORKS first, it holds the base
/// volume and the Workspace).
fn package_dirs(root: &Path, only: &Option<Vec<String>>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && packdesc::resolve(p, "PACKDESC.TXT").is_some()).collect())
        .unwrap_or_default();
    dirs.sort_by_key(|d| (!d.ends_with("GVWORKS"), d.clone()));
    dirs.retain(|d| {
        let n = d.file_name().map(|n| n.to_string_lossy().to_ascii_uppercase()).unwrap_or_default();
        only.as_ref().is_none_or(|l| l.iter().any(|x| x.eq_ignore_ascii_case(&n)))
    });
    dirs
}

fn action_file(a: &Action) -> String {
    match a {
        Action::Install(f) | Action::Fetch(f, _) | Action::BootFile(f) => f.to_ascii_uppercase(),
    }
}

/// The actions of the selected modules, de-duplicated by file name.
fn collect_actions(dirs: &[PathBuf], modules: &Option<Vec<String>>) -> Result<Vec<(PathBuf, Action)>, String> {
    let mut work: Vec<(PathBuf, Action)> = Vec::new();
    let mut nmods = 0;
    for d in dirs {
        let desc = packdesc::resolve(d, "PACKDESC.TXT").ok_or("PACKDESC.TXT missing")?;
        let mods = packdesc::parse(&std::fs::read(&desc).map_err(|e| e.to_string())?);
        for m in mods.iter().filter(|m| modules.as_ref().is_none_or(|l| l.iter().any(|n| n.eq_ignore_ascii_case(&m.name)))) {
            nmods += 1;
            for a in m.actions() {
                let key = action_file(&a);
                if !work.iter().any(|(_, w)| action_file(w) == key) {
                    work.push((d.clone(), a));
                }
            }
        }
    }
    eprintln!("  {} packages, {} modules, {} files", dirs.len(), nmods, work.len());
    Ok(work)
}

fn check(step: &str, r: Result<Outcome, String>, nv: &Nativins) -> Result<(), String> {
    match r {
        Ok(Outcome::Ok(0)) => Ok(()),
        Ok(o) => Err(format!("{step}: {o:?} {}", nv.log.join("; "))),
        Err(e) => Err(format!("{step}: {e}")),
    }
}

/// Files changed while staging: WorkstationProfile gets System / Application Loader developer
/// mode (same byte length, so the serialized file's sizes stay valid).
struct Patches {
    work: PathBuf,
}

fn patch_developer_entries(d: &mut [u8]) -> usize {
    let (from, to) = (b"Developer: FALSE", b"Developer:  TRUE");
    let mut n = 0;
    let mut i = 0;
    while let Some(k) = d[i..].windows(from.len()).position(|w| w == from) {
        d[i + k..i + k + from.len()].copy_from_slice(to);
        i += k + from.len();
        n += 1;
    }
    n
}

fn write_patch(patches: &Patches, name: &str, d: &[u8]) -> Result<PathBuf, String> {
    let out = patches.work.join(format!("patched-{name}"));
    std::fs::write(&out, d).map_err(|e| e.to_string())?;
    Ok(out)
}

fn patched(p: &Path, name: &str, rename: Option<&str>, patches: &Patches) -> Result<PathBuf, String> {
    if name.eq_ignore_ascii_case("BWSGUAM.BOO") {
        let mut d = std::fs::read(p).map_err(|e| e.to_string())?;
        // ContainerWindowImplB allocates container row tables with two spare entries. Workspaces
        // taller than the original 1024 pixels can need more; give the table 64 spare entries.
        let needle = [0x03, 0xb4, 0x02, 0x31, 0x06, 0xb1, 0xb4, 0x03];
        let at: Vec<_> = d.windows(needle.len()).enumerate().filter_map(|(i, w)| (w == needle).then_some(i)).collect();
        if at.len() == 1 {
            d[at[0] + 2] = 0x40;
            let out = patches.work.join("BWSGUAM.BOO");
            std::fs::write(&out, d).map_err(|e| e.to_string())?;
            eprintln!("  BWSGUAM.BOO: container row-table spare entries 2 -> 64");
            return Ok(out);
        }
    }
    if name.eq_ignore_ascii_case("GV000009.DAT") {
        let mut d = std::fs::read(p).map_err(|e| e.to_string())?;
        let mut n = 0;
        for page in d.chunks_exact_mut(512) {
            for i in (0..512).step_by(2) {
                page.swap(i, i + 1);
            }
            n += patch_developer_entries(page);
            for i in (0..512).step_by(2) {
                page.swap(i, i + 1);
            }
        }
        if n > 0 {
            let out = write_patch(patches, name, &d)?;
            eprintln!("  embedded WorkstationProfile: {n} Developer entries set to TRUE");
            return Ok(out);
        }
    }
    if name.eq_ignore_ascii_case("1WRKSTAT.PRO") || rename.is_some_and(|n| n.eq_ignore_ascii_case("WorkstationProfile")) {
        let mut d = std::fs::read(p).map_err(|e| e.to_string())?;
        let n = patch_developer_entries(&mut d);
        let out = write_patch(patches, name, &d)?;
        eprintln!("  {name} as WorkstationProfile: {n} Developer entries set to TRUE");
        return Ok(out);
    }
    Ok(p.to_path_buf())
}

fn stage(nv: &mut Nativins, dir: &Path, name: &str, rename: Option<&str>, patches: &Patches) -> Result<u32, String> {
    let p = packdesc::resolve(dir, name).ok_or(format!("{name} not on the CD ({})", dir.display()))?;
    let p = patched(&p, name, rename, patches)?;
    nv.map_file(&name.to_ascii_lowercase(), p);
    nv.put_str(&format!("C:\\GVWIN\\{}", name.to_ascii_lowercase())).map_err(|e| format!("{e:?}"))
}

fn load_nativins(root: &Path) -> Result<Nativins, String> {
    let p = packdesc::resolve(root, "NATIVINS.DLL").ok_or(format!("NATIVINS.DLL not found in {}", root.display()))?;
    let image = load_mq(&std::fs::read(&p).map_err(|e| e.to_string())?)?;
    Nativins::new(&image, true)
}

/// One Setup run against the disk: optional new volume + install chunks, boot file, fetches.
fn session(nv: &mut Nativins, out: &Path, work: &[(PathBuf, Action)], new_disk: Option<(PathBuf, u32)>, patches: &Patches) -> Result<(), String> {
    nv.map_file("gvwin001.dsk", out.to_path_buf());
    let dp = nv.put_str("C:\\GVWIN001.DSK").map_err(|e| format!("{e:?}"))?;
    if let Some((base, size)) = new_disk {
        let g = makevol::geometry(size);
        let mut disk = RawDisk::create(out, g.total_pages as u64).map_err(|e| format!("{}: {e}", out.display()))?;
        makevol::make_volume(&mut disk, &std::fs::read(&base).map_err(|e| e.to_string())?, size, false).map_err(|e| e.to_string())?;
        eprintln!("  MakeVolume: {size} MB, {} pages", g.total_pages);
        let installs: Vec<_> = work.iter().filter_map(|(d, a)| if let Action::Install(f) = a { Some((d, f)) } else { None }).collect();
        if !installs.is_empty() {
            let r = nv.call(entry::INSTALL_INIT, dp, 0, 0, 0, &[]);
            check("InstallInit", r, nv)?;
            for (d, f) in &installs {
                let p = stage(nv, d, f, None, patches)?;
                let r = nv.call(entry::INSTALL_FILE, p, 0, 0, 0, &[]);
                check(&format!("InstallFile {f}"), r, nv)?;
            }
            let r = nv.call(entry::INSTALL_END, 1, 0, 0, 0, &[]);
            check("InstallEnd", r, nv)?;
            nv.call(entry::FLUSH, 0, 0, 0, 0, &[])?;
            nv.call(entry::CLOSE, 0, 0, 0, 0, &[])?;
            eprintln!("  installed {} chunks", installs.len());
        }
    } else if let Some((d, f)) = work.iter().find_map(|(d, a)| if let Action::BootFile(f) = a { Some((d, f)) } else { None }) {
        let p = stage(nv, d, f, None, patches)?;
        let local = nv.alloc(16).map_err(|e| format!("{e:?}"))?;
        let r = nv.call(entry::INSTALL_BOOT_FILE, dp, p, local, 0, &[]);
        check(&format!("InstallBootFile {f}"), r, nv)?;
        eprintln!("  installed boot file {f}");
    }
    let fetches: Vec<_> = work.iter().filter_map(|(d, a)| if let Action::Fetch(f, n) = a { Some((d, f, n)) } else { None }).collect();
    if !fetches.is_empty() {
        let r = nv.call(entry::FETCH_INIT, dp, 0, 0, 0, &[]);
        check("FetchInit", r, nv)?;
        for (d, f, rename) in &fetches {
            let rename = rename.as_ref().map(|n| n.as_str());
            let p = stage(nv, d, f, rename, patches)?;
            let n = match rename {
                Some(n) => nv.put_str(n).map_err(|e| format!("{e:?}"))?,
                None => 0,
            };
            let r = nv.call(entry::FETCH_FILE, p, n, 0, 0, &[]);
            check(&format!("Fetch {f}"), r, nv)?;
        }
        nv.call(entry::FETCH_FINISH, 0, 0, 0, 0, &[])?;
        let r = nv.call(entry::INSTALL_END, 0, 0, 0, 0, &[]);
        check("FetchEnd", r, nv)?;
        nv.call(entry::FLUSH, 0, 0, 0, 0, &[])?;
        nv.call(entry::CLOSE, 0, 0, 0, 0, &[])?;
        eprintln!("  fetched {} files", fetches.len());
    }
    Ok(())
}

/// Printer fonts (Desktop Printing): every serialized file in the font folders of the CD that
/// no package fetched (only those in `list`, if given).
fn printer_font_actions(cd: &Path, work: &[(PathBuf, Action)], list: Option<&Vec<String>>) -> Result<Vec<(PathBuf, Action)>, String> {
    let mut fonts: Vec<(PathBuf, Action)> = Vec::new();
    for dir in ["PRNTFONT", "ARABIC", "HEBREW", "CHINJAPN"] {
        let Some(d) = child(cd, dir) else { continue };
        let mut names: Vec<_> = std::fs::read_dir(&d).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            let Ok(data) = std::fs::read(&p) else { continue };
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let fetched = work.iter().any(|(_, a)| packdesc::resolve(&d, &action_file(a)).is_some_and(|q| q == p));
            let listed = list.map_or(true, |l| l.contains(&name.to_ascii_uppercase()));
            if data.len() >= 512 && data[0] == 0x17 && data[1] == 0xee && !fetched && listed {
                fonts.push((d.clone(), Action::Fetch(name, None)));
            }
        }
    }
    Ok(fonts)
}

/// `--add-fonts LIST`: fetch these printer fonts into the existing disk `--out` (raw or
/// dynamic); they are cataloged the next time the Font Loader saves its directory.
fn add_fonts(o: &Opts, list: &[String]) -> Result<(), String> {
    std::fs::create_dir_all(&o.work).map_err(|e| e.to_string())?;
    let cd = stage_cd(&o.cd, &o.work)?;
    let dirs = package_dirs(&cd, &o.packages);
    let work = collect_actions(&dirs, &o.modules)?;
    let fonts = printer_font_actions(&cd, &work, Some(&list.to_vec()))?;
    eprintln!("adding {} printer fonts to {}", fonts.len(), o.out.display());
    let dynamic = pilotfs::DynamicDisk::open(&o.out).is_ok();
    let raw_path = if dynamic { o.work.join("GVWIN001.raw") } else { o.out.clone() };
    if dynamic {
        let mut d = pilotfs::DynamicDisk::open(&o.out).map_err(|e| e.to_string())?;
        let mut r = pilotfs::RawDisk::create(&raw_path, pilotfs::PageStore::pages(&d)).map_err(|e| e.to_string())?;
        pilotfs::copy_pages(&mut d, &mut r).map_err(|e| e.to_string())?;
    }
    let mut nv = load_nativins(&cd)?;
    let patches = Patches { work: o.work.clone() };
    session(&mut nv, &raw_path, &fonts, None, &patches)?;
    if dynamic {
        let mut r = pilotfs::RawDisk::open(&raw_path).map_err(|e| e.to_string())?;
        let tmp = o.out.with_extension("new");
        let mut d = pilotfs::DynamicDisk::create(&tmp, pilotfs::PageStore::pages(&r)).map_err(|e| e.to_string())?;
        pilotfs::copy_pages(&mut r, &mut d).map_err(|e| e.to_string())?;
        drop(d);
        std::fs::rename(&tmp, &o.out).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&raw_path);
    }
    eprintln!("done");
    Ok(())
}

fn run(o: Opts) -> Result<(), String> {
    if let Some(list) = o.add_fonts.clone() {
        return add_fonts(&o, &list);
    }
    if o.list_fonts {
        std::fs::create_dir_all(&o.work).map_err(|e| e.to_string())?;
        let cd = stage_cd(&o.cd, &o.work)?;
        let work = collect_actions(&package_dirs(&cd, &o.packages), &o.modules)?;
        for (_, a) in printer_font_actions(&cd, &work, None)? {
            println!("{}", action_file(&a));
        }
        return Ok(());
    }
    std::fs::create_dir_all(&o.work).map_err(|e| e.to_string())?;
    // Setup's code writes a plain disk file; it is converted to the requested format at the end
    let final_out = o.out.clone();
    let mut o = o;
    if o.dynamic {
        o.out = o.work.join("GVWIN001.raw");
    }
    // base install
    let cd = stage_cd(&o.cd, &o.work)?;
    eprintln!("GVWin 2.1 install from {}", cd.display());
    let dirs = package_dirs(&cd, &o.packages);
    let gvworks = dirs.first().ok_or("no package directories on the 2.1 CD")?;
    let base = packdesc::resolve(gvworks, "GVWBASE.DAT").ok_or("GVWBASE.DAT missing (is this the 2.1 CD?)")?;
    let work = collect_actions(&dirs, &o.modules)?;
    let mut nv = load_nativins(&cd)?;
    let patches = Patches { work: o.work.clone() };
    session(&mut nv, &o.out, &work, Some((base, o.size)), &patches)?;
    let mut insns = nv.instructions();

    // printer fonts (Desktop Printing): every serialized file in the font folders of the CD that
    // no package fetched; they are cataloged afterwards in the Loader's font directory
    if o.printer_fonts {
        let fonts = printer_font_actions(&cd, &work, o.font_list.as_ref())?;
        eprintln!("printer fonts: {} files", fonts.len());
        session(&mut nv, &o.out, &fonts, None, &patches)?;
        insns = nv.instructions();
    }

    // 2.2 upgrade
    if let Some(up) = &o.upgrade {
        let cd2 = stage_cd(up, &o.work)?;
        let root = child(&cd2, &o.lang).ok_or(format!("language folder {} not on the 2.2 CD", o.lang))?;
        eprintln!("GVWin 2.2 upgrade from {}", root.display());
        let dirs = package_dirs(&root, &o.packages);
        let work = collect_actions(&dirs, &o.modules)?;
        let mut nv = load_nativins(&root)?;
        session(&mut nv, &o.out, &work, None, &patches)?;
        insns += nv.instructions();
    }
    if o.dynamic {
        let mut raw = pilotfs::RawDisk::open(&o.out).map_err(|e| e.to_string())?;
        let mut dynd = pilotfs::DynamicDisk::create(&final_out, pilotfs::PageStore::pages(&raw)).map_err(|e| e.to_string())?;
        pilotfs::copy_pages(&mut raw, &mut dynd).map_err(|e| e.to_string())?;
        eprintln!("dynamic disk: {} MB in use of {} MB", dynd.allocated_bytes() >> 20, (pilotfs::PageStore::pages(&raw) * 512) >> 20);
        drop(raw);
        let _ = std::fs::remove_file(&o.out);
        o.out = final_out;
    }
    // Setup's SetMesaTimeParameters: the time zone in both physical-volume roots
    if !o.timezone.eq_ignore_ascii_case("none") {
        let tp = gvwin::hosttz::params(&o.timezone).ok_or_else(|| format!("--timezone {}: not a time-zone rule", o.timezone))?;
        let mut d = pilotfs::open_disk(&o.out).map_err(|e| e.to_string())?;
        pilotfs::timeparams::set_time_parameters(d.as_mut(), &tp).map_err(|e| e.to_string())?;
        eprintln!("time zone: {} {}h{:02} {}, DST days {}..{}", if tp.direction == 0 { "west" } else { "east" }, tp.zone, tp.minutes, o.timezone, tp.begin_dst, tp.end_dst);
    }
    // the files GVWMAIN needs next to the disk (2.2 versions override 2.1)
    let run_dir = o.out.parent().map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p }).unwrap_or(Path::new(".")).to_path_buf();
    let mut sources = vec![cd.clone()];
    if let Some(up) = &o.upgrade {
        let cd2 = stage_cd(up, &o.work)?;
        if let Some(r) = child(&cd2, &o.lang) {
            sources.push(r);
        }
    }
    for (name, target) in [
        ("GVWIN.GRM", "GVWIN.GRM"),
        ("KEYBD.DAT", "KEYBD.DAT"),
        ("GVWIN.HLP", "GVWIN.HLP"),
        ("GVSYSMSG.HLP", "GVSYSMSG.HLP"),
        ("TIMEZONE.TXT", "TIMEZONE.TXT"),
        // GV Admin (gvwin --admin): the NS Installer boot file, the Scavenger boot file for
        // File Check, and the installer scripts GVADMIN.INI names
        ("NSINSTLR.DAT", "NSINSTLR.DAT"),
        ("SCAVGUAM.BOO", "SCAVGUAM.BOO"),
        ("ELPRTON.NSS", "ELPRTON.NSS"),
        ("ELPRTOFF.NSS", "ELPRTOFF.NSS"),
        ("DELALLSW.NSS", "DELALLSW.NSS"),
        ("DELBASIC.NSS", "DELBASIC.NSS"),
        ("DELBYLST.NSS", "DELBYLST.NSS"),
        ("DELHELP.NSS", "DELHELP.NSS"),
        ("FILECHK.NSS", "FILECHK.NSS"),
        ("ILLENH25.NSS", "ILLENH25.NSS"),
        ("ILLENH35.NSS", "ILLENH35.NSS"),
        ("ILLENH50.NSS", "ILLENH50.NSS"),
        ("ILLENH70.NSS", "ILLENH70.NSS"),
    ] {
        if let Some(src) = sources.iter().rev().find_map(|d| packdesc::resolve(d, name)) {
            std::fs::copy(&src, run_dir.join(target)).map_err(|e| format!("{target}: {e}"))?;
        }
    }
    // the Word-For-Word document filters MSLINK (document conversion) loads
    let mut nfilters = 0;
    for d in &sources {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            let Some((stem, ext)) = name.rsplit_once('.') else { continue };
            if !((stem.starts_with("W4W") || stem == "AUTOREC") && (ext == "DLL" || ext == "DL_")) {
                continue;
            }
            let data = std::fs::read(e.path()).map_err(|e| e.to_string())?;
            let data = gvwin::szdd::expand(&data).unwrap_or(data);
            std::fs::write(run_dir.join(format!("{stem}.DLL")), data).map_err(|e| e.to_string())?;
            nfilters += 1;
        }
    }
    if nfilters > 0 {
        eprintln!("{nfilters} document filters -> {}", run_dir.display());
    }
    // the Xerox TrueType fonts (Windows side of GVWin: the help viewer draws with them)
    let fonts_dir = run_dir.join("FONTS");
    let mut nfonts = 0;
    for d in &sources {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_uppercase();
            if !(name.starts_with('X') && (name.ends_with(".TT_") || name.ends_with(".TTF"))) {
                continue;
            }
            let data = std::fs::read(e.path()).map_err(|e| e.to_string())?;
            let data = gvwin::szdd::expand(&data).unwrap_or(data);
            if data.get(..4) != Some(&[0, 1, 0, 0]) {
                continue;
            }
            std::fs::create_dir_all(&fonts_dir).map_err(|e| e.to_string())?;
            let stem = name.rsplit_once('.').map(|(a, _)| a).unwrap_or(&name).to_string();
            std::fs::write(fonts_dir.join(format!("{stem}.TTF")), data).map_err(|e| e.to_string())?;
            nfonts += 1;
        }
    }
    if nfonts > 0 {
        eprintln!("{nfonts} Xerox TrueType fonts -> {}", fonts_dir.display());
    }
    // the port's settings (config.toml); Setup's GVWIN.INI template is not used
    {
        use gvwin::frontend::settings;
        if settings::load(&run_dir)?.missing {
            let mut s = settings::Settings::default();
            s.machine.disk = o.out.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or("GVWIN001.DSK".into());
            s.machine.memory_mb = o.memory_mb.clamp(1, settings::MAX_MEMORY_MB);
            let path = run_dir.join(settings::FILE_NAME);
            std::fs::write(&path, settings::render(&s)).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    eprintln!("run directory: {}", run_dir.display());
    eprintln!("done: {} ({insns} x86 instructions)", o.out.display());
    Ok(())
}

fn main() {
    if let Err(e) = run(parse_args()) {
        eprintln!("gvbuild: {e}");
        std::process::exit(1);
    }
}
