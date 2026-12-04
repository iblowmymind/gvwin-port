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
}

fn usage() -> ! {
    eprintln!(
        "usage: gvbuild --cd <2.1 iso|iso.gz|dir> [--upgrade <2.2 iso|iso.gz|dir>] [--lang US]\n\
         \t[--packages all|GVWORKS,DSA,...] [--modules all|\"A,B\"] [--size MB (default: maximum, {} MB)]\n\
         \t[--out GVWIN001.DSK] [--work DIR]",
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
    };
    let mut i = 0;
    while i < a.len() {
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

fn stage(nv: &mut Nativins, dir: &Path, name: &str) -> Result<u32, String> {
    let p = packdesc::resolve(dir, name).ok_or(format!("{name} not on the CD ({})", dir.display()))?;
    nv.map_file(&name.to_ascii_lowercase(), p);
    nv.put_str(&format!("C:\\GVWIN\\{}", name.to_ascii_lowercase())).map_err(|e| format!("{e:?}"))
}

fn load_nativins(root: &Path) -> Result<Nativins, String> {
    let p = packdesc::resolve(root, "NATIVINS.DLL").ok_or(format!("NATIVINS.DLL not found in {}", root.display()))?;
    let image = load_mq(&std::fs::read(&p).map_err(|e| e.to_string())?)?;
    Nativins::new(&image, true)
}

/// One Setup run against the disk: optional new volume + install chunks, boot file, fetches.
fn session(nv: &mut Nativins, out: &Path, work: &[(PathBuf, Action)], new_disk: Option<(PathBuf, u32)>) -> Result<(), String> {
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
                let p = stage(nv, d, f)?;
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
        let p = stage(nv, d, f)?;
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
            let p = stage(nv, d, f)?;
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

fn run(o: Opts) -> Result<(), String> {
    std::fs::create_dir_all(&o.work).map_err(|e| e.to_string())?;
    // base install
    let cd = stage_cd(&o.cd, &o.work)?;
    eprintln!("GVWin 2.1 install from {}", cd.display());
    let dirs = package_dirs(&cd, &o.packages);
    let gvworks = dirs.first().ok_or("no package directories on the 2.1 CD")?;
    let base = packdesc::resolve(gvworks, "GVWBASE.DAT").ok_or("GVWBASE.DAT missing (is this the 2.1 CD?)")?;
    let work = collect_actions(&dirs, &o.modules)?;
    let mut nv = load_nativins(&cd)?;
    session(&mut nv, &o.out, &work, Some((base, o.size)))?;
    let mut insns = nv.instructions();

    // 2.2 upgrade
    if let Some(up) = &o.upgrade {
        let cd2 = stage_cd(up, &o.work)?;
        let root = child(&cd2, &o.lang).ok_or(format!("language folder {} not on the 2.2 CD", o.lang))?;
        eprintln!("GVWin 2.2 upgrade from {}", root.display());
        let dirs = package_dirs(&root, &o.packages);
        let work = collect_actions(&dirs, &o.modules)?;
        let mut nv = load_nativins(&root)?;
        session(&mut nv, &o.out, &work, None)?;
        insns += nv.instructions();
    }
    eprintln!("done: {} ({insns} x86 instructions)", o.out.display());
    Ok(())
}

fn main() {
    if let Err(e) = run(parse_args()) {
        eprintln!("gvbuild: {e}");
        std::process::exit(1);
    }
}
