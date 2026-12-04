//! gvbuild: build a GVWin virtual disk (GVWIN001.DSK) from the original CDs, doing what GVWin
//! Setup does: MakeVolume, install the pre-built Workspace chunks, fetch every selected module's
//! files. The volume code is Setup's own NATIVINS.DLL from the CD, executed by pilotfs' x86
//! interpreter (MakeVolume is the native port, byte-identical to it).
//!
//! usage: gvbuild --cd <iso|iso.gz|dir> [--package-dir GVWORKS] [--size MB] [--out GVWIN001.DSK]
//!                [--work DIR] [--modules all|"Name1,Name2"] [--nativins <NATIVINS.DL_>]
use gvwin::packdesc::{self, Action};
use pilotfs::nativins::{entry, load_mq, Nativins, Outcome};
use pilotfs::{makevol, RawDisk};
use std::path::{Path, PathBuf};

struct Opts {
    cd: PathBuf,
    package_dir: String,
    size: u32,
    out: PathBuf,
    work: PathBuf,
    modules: Option<Vec<String>>,
    nativins: Option<PathBuf>,
}

fn usage() -> ! {
    eprintln!(
        "usage: gvbuild --cd <iso|iso.gz|dir> [--package-dir GVWORKS] [--size MB (default max)] \
         [--out GVWIN001.DSK] [--work DIR] [--modules all|\"A,B\"] [--nativins NATIVINS.DL_]"
    );
    std::process::exit(2)
}

fn parse_args() -> Opts {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts {
        cd: PathBuf::new(),
        package_dir: "GVWORKS".into(),
        size: makevol::max_megabytes(),
        out: PathBuf::from("GVWIN001.DSK"),
        work: std::env::temp_dir().join("gvbuild"),
        modules: None,
        nativins: None,
    };
    let mut i = 0;
    while i < a.len() {
        let v = a.get(i + 1).cloned().unwrap_or_else(|| usage());
        match a[i].as_str() {
            "--cd" => o.cd = v.into(),
            "--package-dir" => o.package_dir = v,
            "--size" => o.size = v.parse().unwrap_or_else(|_| usage()),
            "--out" => o.out = v.into(),
            "--work" => o.work = v.into(),
            "--modules" => o.modules = if v == "all" { None } else { Some(v.split(',').map(|s| s.trim().to_string()).collect()) },
            "--nativins" => o.nativins = Some(v.into()),
            _ => usage(),
        }
        i += 2;
    }
    if o.cd.as_os_str().is_empty() {
        usage();
    }
    o
}

/// Make the CD available as a directory with SZDD files expanded.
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

fn find_dir(root: &Path, name: &str) -> Option<PathBuf> {
    let direct = root.join(name);
    if direct.is_dir() {
        return Some(direct);
    }
    for e in std::fs::read_dir(root).ok()?.flatten() {
        if e.path().is_dir() {
            if let Some(p) = find_dir(&e.path(), name) {
                return Some(p);
            }
        }
    }
    None
}

fn check(step: &str, r: Result<Outcome, String>, log: &mut Vec<String>) -> Result<(), String> {
    match r {
        Ok(Outcome::Ok(0)) => Ok(()),
        Ok(o) => Err(format!("{step}: {o:?} {}", log.join("; "))),
        Err(e) => Err(format!("{step}: {e}")),
    }
}

fn run(o: Opts) -> Result<(), String> {
    std::fs::create_dir_all(&o.work).map_err(|e| e.to_string())?;
    let cd = stage_cd(&o.cd, &o.work)?;
    let pkg = find_dir(&cd, &o.package_dir).ok_or(format!("{} not found on the CD", o.package_dir))?;
    let desc = packdesc::resolve(&pkg, "PACKDESC.TXT").ok_or("PACKDESC.TXT missing")?;
    let mods = packdesc::parse(&std::fs::read(&desc).map_err(|e| e.to_string())?);
    let selected: Vec<_> = mods
        .iter()
        .filter(|m| o.modules.as_ref().is_none_or(|l| l.iter().any(|n| n.eq_ignore_ascii_case(&m.name))))
        .collect();
    eprintln!("{} of {} modules selected", selected.len(), mods.len());

    let nv_path = match &o.nativins {
        Some(p) => p.clone(),
        None => {
            let root = cd.clone();
            find_dir(&root, &o.package_dir)
                .and_then(|_| packdesc::resolve(&root, "NATIVINS.DLL"))
                .or_else(|| packdesc::resolve(&pkg, "NATIVINS.DLL"))
                .or_else(|| packdesc::resolve(&cd, "NATIVINS.DLL"))
                .ok_or("NATIVINS.DLL not found; pass --nativins")?
        }
    };
    let image = load_mq(&std::fs::read(&nv_path).map_err(|e| e.to_string())?)?;
    let mut nv = Nativins::new(&image, true)?;

    // MakeVolume
    let base = packdesc::resolve(&pkg, "GVWBASE.DAT").ok_or("GVWBASE.DAT missing")?;
    let g = makevol::geometry(o.size);
    let mut disk = RawDisk::create(&o.out, g.total_pages as u64).map_err(|e| format!("{}: {e}", o.out.display()))?;
    makevol::make_volume(&mut disk, &std::fs::read(&base).map_err(|e| e.to_string())?, o.size, false).map_err(|e| e.to_string())?;
    drop(disk);
    eprintln!("volume: {} MB, {} pages", o.size, g.total_pages);

    nv.map_file("gvwin001.dsk", o.out.clone());
    let dp = nv.put_str("C:\\GVWIN001.DSK").map_err(|e| format!("{e:?}"))?;
    let mut installs = Vec::new();
    let mut fetches = Vec::new();
    for m in &selected {
        for a in m.actions() {
            match a {
                Action::Install(f) => installs.push(f),
                Action::Fetch(f, n) => fetches.push((f, n)),
            }
        }
    }
    let stage = |nv: &mut Nativins, name: &str| -> Result<u32, String> {
        let p = packdesc::resolve(&pkg, name).ok_or(format!("{name} not on the CD"))?;
        nv.map_file(&name.to_ascii_lowercase(), p);
        nv.put_str(&format!("C:\\GVWIN\\{}", name.to_ascii_lowercase())).map_err(|e| format!("{e:?}"))
    };
    if !installs.is_empty() {
        let r = nv.call(entry::INSTALL_INIT, dp, 0, 0, 0, &[]);
        check("InstallInit", r, &mut nv.log)?;
        for f in &installs {
            let p = stage(&mut nv, f)?;
            let r = nv.call(entry::INSTALL_FILE, p, 0, 0, 0, &[]);
            check(&format!("InstallFile {f}"), r, &mut nv.log)?;
        }
        let r = nv.call(entry::INSTALL_END, 1, 0, 0, 0, &[]);
        check("InstallEnd", r, &mut nv.log)?;
        nv.call(entry::FLUSH, 0, 0, 0, 0, &[])?;
        nv.call(entry::CLOSE, 0, 0, 0, 0, &[])?;
        eprintln!("installed {} chunks", installs.len());
    }
    if !fetches.is_empty() {
        let r = nv.call(entry::FETCH_INIT, dp, 0, 0, 0, &[]);
        check("FetchInit", r, &mut nv.log)?;
        for (f, rename) in &fetches {
            let p = stage(&mut nv, f)?;
            let n = match rename {
                Some(n) => nv.put_str(n).map_err(|e| format!("{e:?}"))?,
                None => 0,
            };
            let r = nv.call(entry::FETCH_FILE, p, n, 0, 0, &[]);
            check(&format!("Fetch {f}"), r, &mut nv.log)?;
        }
        nv.call(entry::FETCH_FINISH, 0, 0, 0, 0, &[])?;
        let r = nv.call(entry::INSTALL_END, 0, 0, 0, 0, &[]);
        check("FetchEnd", r, &mut nv.log)?;
        nv.call(entry::FLUSH, 0, 0, 0, 0, &[])?;
        nv.call(entry::CLOSE, 0, 0, 0, 0, &[])?;
        eprintln!("fetched {} files", fetches.len());
    }
    eprintln!("done: {} ({} x86 instructions)", o.out.display(), nv.instructions());
    Ok(())
}

fn main() {
    if let Err(e) = run(parse_args()) {
        eprintln!("gvbuild: {e}");
        std::process::exit(1);
    }
}
