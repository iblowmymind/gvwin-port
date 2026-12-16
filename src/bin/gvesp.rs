//! gvesp: make a bootable disk image for bare-metal GVWin (crates/gvwin-uefi): a GPT disk with
//! one FAT32 EFI system partition. Two ways to fill it:
//!
//! * from a GVWin directory (`--efi PROGRAM --dir GVWIN-DIR`): `\EFI\BOOT\BOOTX64.EFI` and an
//!   installed `\GVWIN` (config.toml, GVWIN.GRM, KEYBD.DAT, the virtual disk, the filters...);
//! * from the bare-metal release (`--add EFI --add gvwin-data.tar.xz`): the files and folders
//!   given go to the root, and GVWin unpacks the archive into `\GVWIN` on its first boot.
//!
//! `--size` makes the image (and the partition) as large as wanted, e.g. the whole USB stick.
//! The image boots in QEMU (`-drive format=raw,file=IMAGE` with OVMF) and can be written to a
//! disk as it is. See docs/baremetal.md.
use gvwin::fat32::{self, Node};
use gvwin::frontend::settings::{self, Settings};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: gvesp --out <image> (--efi <gvwin-uefi.efi> --dir <gvwin-dir> | --add <file-or-folder>...) [options]\n\
    \t--add <path>            put a file or folder at the root of the partition (repeatable)\n\
    \t--size <MB>             make the whole image this large (default: the contents and --free)\n\
    \t--free <MB>             free space to leave on the partition without --size (default 64)\n\
    \t--all                   with --dir: copy every file of the GVWin directory\n\
    \t--config <file>         with --dir: use these settings instead of the directory's config.toml\n\
    \t                        (or GVWIN.INI, converted)\n\
    \t--set section.key=value with --dir: change a setting, e.g. network.type=nethub\n\
    \t                        (repeatable; TOML values or plain text; empty restores the default)\n\
    \t--dynamic               with --dir: store the virtual disk as a GVWDSK container\n\
    \t--no-gpt                a bare FAT32 volume instead of a partitioned disk\n";

/// What bare-metal GVWin reads besides the virtual disk (and the W4W*.DLL filters).
const RUNTIME: &[&str] = &[
    "GVWIN.GRM",
    "KEYBD.DAT",
    "NSINSTLR.DAT",
    "TIMEZONE.TXT",
    "AUTOREC.DLL",
    "GVWIN.HLP",
    "GVSYSMSG.HLP",
];
/// Files never copied: host locks, quick-restart snapshots of another machine, logs.
const SKIP: &[&str] = &[
    "GVWIN.LOCK",
    "OUTLOAD",
    "OUTLOAD.SAV",
    "GVWIN.LOG",
    ".DS_STORE",
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("gvesp: {e}");
        std::process::exit(1);
    }
}

/// A file in `dir`, any letter case.
fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
        })
}

#[derive(Default)]
struct Options {
    efi: Option<PathBuf>,
    dir: Option<PathBuf>,
    out: Option<PathBuf>,
    config: Option<PathBuf>,
    add: Vec<PathBuf>,
    size_mb: Option<u64>,
    free_mb: u64,
    all: bool,
    dynamic: bool,
    no_gpt: bool,
    sets: Vec<(String, String, String)>,
}

fn parse(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        free_mb: 64,
        ..Default::default()
    };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut val = || {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| format!("missing value for {a}\n{USAGE}"))
        };
        let mb = |v: String, what: &str| {
            v.trim()
                .parse::<u64>()
                .map_err(|_| format!("{what}: a number of megabytes"))
        };
        match a {
            "--efi" => o.efi = Some(val()?.into()),
            "--dir" => o.dir = Some(val()?.into()),
            "--out" => o.out = Some(val()?.into()),
            "--config" => o.config = Some(val()?.into()),
            "--add" => o.add.push(val()?.into()),
            "--size" => o.size_mb = Some(mb(val()?, "--size")?),
            "--free" => o.free_mb = mb(val()?, "--free")?,
            "--set" => {
                let v = val()?;
                let (k, value) = v.split_once('=').ok_or("--set section.key=value")?;
                let (s, k) = k.split_once('.').ok_or("--set section.key=value")?;
                o.sets
                    .push((s.to_string(), k.to_string(), value.to_string()));
            }
            "--all" => o.all = true,
            "--dynamic" => o.dynamic = true,
            "--no-gpt" => o.no_gpt = true,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
        i += 1;
    }
    Ok(o)
}

fn run(args: &[String]) -> Result<(), String> {
    let o = parse(args)?;
    let Some(out) = o.out.clone() else {
        return Err(USAGE.into());
    };
    if o.dir.is_none() && o.add.is_empty() {
        return Err(USAGE.into());
    }
    let mut root = Vec::new();
    let tmp_disk = out.with_extension("dsk.tmp");
    if let Some(dir) = &o.dir {
        let efi = o
            .efi
            .as_ref()
            .ok_or("--dir needs --efi (the UEFI program)")?;
        let boot = Node::dir_mut(Node::dir_mut(&mut root, "EFI"), "BOOT");
        boot.push(Node::file("BOOTX64.EFI", efi).map_err(|e| format!("{}: {e}", efi.display()))?);
        let files = installation(&o, dir, &tmp_disk);
        if files.is_err() {
            let _ = std::fs::remove_file(&tmp_disk);
        }
        Node::dir_mut(&mut root, "GVWIN").extend(files?);
    }
    for p in &o.add {
        let name = p
            .file_name()
            .ok_or_else(|| format!("{}: no file name", p.display()))?
            .to_string_lossy()
            .into_owned();
        if p.is_dir() {
            let mut children = Vec::new();
            add_tree(p, &mut children, &|n| {
                SKIP.iter().any(|s| s.eq_ignore_ascii_case(n))
            })?;
            // merge with what is there (an EFI folder)
            Node::dir_mut(&mut root, &name).extend(children);
        } else {
            root.push(Node::file(&name, p).map_err(|e| format!("{}: {e}", p.display()))?);
        }
    }

    let gpt = !o.no_gpt;
    let free = match o.size_mb {
        Some(size) => {
            let content: u64 = sizes(&root);
            // the GPT and alignment (2 MB), two FATs of 4 bytes per 4 KB cluster, slack
            let total = size << 20;
            let overhead = (2 << 20) + total / 512 + (4 << 20);
            total
                .checked_sub(content + overhead)
                .filter(|&f| f >= 1 << 20)
                .ok_or_else(|| {
                    format!(
                        "--size {size}: the contents need about {} MB",
                        (content + overhead) >> 20
                    )
                })?
        }
        None => o.free_mb << 20,
    };
    let mut f = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&out)
        .map_err(|e| format!("{}: {e}", out.display()))?;
    let layout = fat32::write_image(&mut f, &root, free, "GVWIN", gpt).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(&tmp_disk);
    let layout = layout?;
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    println!(
        "{}: {} MB, FAT32 with {}-byte clusters{}",
        out.display(),
        size >> 20,
        layout.cluster_bytes,
        if gpt {
            " in an EFI system partition"
        } else {
            ""
        }
    );
    Ok(())
}

/// Bytes of file data in a tree.
fn sizes(nodes: &[Node]) -> u64 {
    nodes
        .iter()
        .map(|n| match n {
            Node::Dir { children, .. } => sizes(children),
            Node::File { size, .. } => *size,
            Node::Data { data, .. } => data.len() as u64,
        })
        .sum()
}

/// The `\GVWIN` files from an installed GVWin directory.
fn installation(o: &Options, dir: &Path, tmp_disk: &Path) -> Result<Vec<Node>, String> {
    // the settings: --config, else the directory's (config.toml, or GVWIN.INI converted), with
    // --set applied
    let mut cfg: Settings = match &o.config {
        Some(p) => {
            let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
            settings::parse(&text).map_err(|e| format!("{}: {e}", p.display()))?.0
        }
        None => {
            if find(dir, settings::FILE_NAME).is_some() {
                settings::load(dir)?.settings
            } else if let Some(ini) = find(dir, settings::LEGACY_FILE_NAME) {
                settings::from_ini(&gvwin::frontend::ini::Ini::load(&ini).map_err(|e| format!("{}: {e}", ini.display()))?)
            } else {
                Settings::default()
            }
        }
    };
    for (s, k, v) in &o.sets {
        cfg = settings::set(&cfg, &format!("{s}.{k}"), v).map_err(|e| format!("--set {s}.{k}={v}: {e}"))?;
    }
    let disk_name = cfg.machine.disk.rsplit(['\\', '/']).next().unwrap_or("GVWIN001.DSK").to_ascii_uppercase();
    let disk = find(dir, &disk_name)
        .ok_or_else(|| format!("{disk_name} not found in {}", dir.display()))?;
    if find(dir, "GVWIN.GRM").is_none() {
        return Err(format!(
            "GVWIN.GRM (the germ) not found in {}",
            dir.display()
        ));
    }
    let mut files: Vec<Node> = vec![Node::Data { name: settings::FILE_NAME.into(), data: settings::render(&cfg).into_bytes() }];
    if o.dynamic {
        let mut src = pilotfs::open_disk(&disk).map_err(|e| format!("{}: {e}", disk.display()))?;
        let mut dst =
            pilotfs::DynamicDisk::create(tmp_disk, src.pages()).map_err(|e| e.to_string())?;
        pilotfs::copy_pages(src.as_mut(), &mut dst).map_err(|e| e.to_string())?;
        files.push(Node::file(&disk_name, tmp_disk).map_err(|e| e.to_string())?);
    } else {
        files.push(Node::file(&disk_name, &disk).map_err(|e| format!("{}: {e}", disk.display()))?);
    }
    let skip = |n: &str| {
        SKIP.iter().any(|s| s.eq_ignore_ascii_case(n))
            || n.eq_ignore_ascii_case(&disk_name)
            || n.eq_ignore_ascii_case(settings::FILE_NAME)
            || n.eq_ignore_ascii_case(settings::LEGACY_FILE_NAME)
    };
    if o.all {
        add_tree(dir, &mut files, &skip)?;
    } else {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let upper = name.to_ascii_uppercase();
            let wanted = RUNTIME.contains(&upper.as_str())
                || (upper.starts_with("W4W") && upper.ends_with(".DLL"));
            if wanted && !skip(&name) && e.path().is_file() {
                files.push(Node::file(&upper, e.path()).map_err(|e| e.to_string())?);
            }
            // the Xerox TrueType fonts of the help viewer
            if upper == "FONTS" && e.path().is_dir() {
                let mut children = Vec::new();
                add_tree(&e.path(), &mut children, &|n| SKIP.iter().any(|s| s.eq_ignore_ascii_case(n)))?;
                files.push(Node::Dir { name: "FONTS".into(), children });
            }
        }
    }
    Ok(files)
}

/// Every file under `dir` (recursively), with its own name.
fn add_tree(dir: &Path, into: &mut Vec<Node>, skip: &dyn Fn(&str) -> bool) -> Result<(), String> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || skip(&name) {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            let mut children = Vec::new();
            add_tree(&p, &mut children, &|n| {
                SKIP.iter().any(|s| s.eq_ignore_ascii_case(n))
            })?;
            into.push(Node::Dir { name, children });
        } else if p.is_file() {
            into.push(Node::file(&name, &p).map_err(|e| e.to_string())?);
        }
    }
    Ok(())
}
