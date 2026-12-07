//! Runtime configuration: GVWIN.INI (same keys as the original) + command line.
//!
//! Original GVWIN.INI keys honoured: [GVWin] nRealPages, nVirtualPages; [Disk] DiskPath;
//! [Floppy] BootDrive; [Window] FullScreen, TitleBar, Width, Height; [Display] Mode
//! (-1/1=like hardware, 0=B&W, 1=16 colour, 2=256 colour); [Network] Network_Type; [Help]
//! HelpFile, HelpSystemMessageFile; [Tutorial] TutorialCmdLine; [AutoRun] CommandLine*;
//! [PSPrint] Banner; package registration codes.
//! Extensions of this port (ignored by the original): [Display] Scale, ColorDepth;
//! [Window] Width/Height above 1280x1024; [Print] Mode=dialog|direct|file|printer:<name>,
//! SpoolDir, Paper=Letter|A4|Legal|A5|A3|Executive (the LaserJet's default paper: GlobalView
//! formats for the size chosen on its print sheet but sends no page size); [Files] Root=<host dir exposed through PC File Access>;
//! [Floppy] Image=<diskette image for drive A:>.
use super::ini::Ini;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    pub gvwin_dir: PathBuf,
    pub ini_path: PathBuf,
    pub ini: Ini,
    pub disk_path: PathBuf,
    pub germ_path: PathBuf,
    pub real_pages: u32,
    pub virtual_pages: u32,
    pub width: usize,
    pub height: usize,
    pub color: bool,
    pub scale: usize,
    pub fullscreen: bool,
    pub title_bar: bool,
    pub network: String,
    pub floppy_image: Option<PathBuf>,
    pub boot_switches: String,
    pub print_mode: String,
    /// [Print] Paper: the printer's default paper (PCL paper code), Letter unless set
    pub paper: i64,
    pub spool_dir: PathBuf,
    pub help_file: PathBuf,
    pub help_sysmsg_file: PathBuf,
    pub headless: bool,
    pub max_seconds: Option<u64>,
    pub screenshot: Option<PathBuf>,
    /// input script for unattended runs (frontend::script)
    pub script: Option<PathBuf>,
    /// [Processor] ID: 48-bit processor (host) ID as 12 hex digits
    pub processor_id: [u16; 3],
    /// GVWMAIN `/l=` boot source: disk (default), floppy, net, stream
    pub boot_from: String,
    /// `--admin [TASK]`: GV Admin (Some(None) = the menu)
    pub admin: Option<Option<String>>,
}

fn resolve(dir: &Path, p: &str) -> PathBuf {
    // Map DOS style "C:\gvwin001.dsk" to the GVWin directory when the drive does not exist.
    let p = p.trim();
    let pb = PathBuf::from(p);
    if pb.exists() || pb.is_absolute() && !p.contains('\\') {
        return pb;
    }
    let name = p.rsplit(['\\', '/']).next().unwrap_or(p);
    let cand = dir.join(name);
    if cand.exists() {
        return cand;
    }
    // case-insensitive lookup in dir
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return e.path();
            }
        }
    }
    cand
}

/// Used when GVWIN.INI has no [Processor] ID (a locally administered Ethernet address).
pub const DEFAULT_PROCESSOR_ID: &str = "0200AA001234";

pub fn parse_processor_id(s: &str) -> [u16; 3] {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let v = u64::from_str_radix(&hex, 16).unwrap_or(0x0200_AA00_1234) & 0xFFFF_FFFF_FFFF;
    [(v >> 32) as u16, (v >> 16) as u16, v as u16]
}

/// Every GVWIN.INI setting this port reads, at its default. Empty values are the written form
/// of an unset default; drive letters are empty because the C: and Z: defaults depend on the
/// host and the other drives start unmapped.
pub fn default_ini_entries(disk_path: &str, real_pages: u32) -> Vec<(&'static str, &'static str, String)> {
    let mut entries: Vec<(&'static str, &'static str, String)> = [
        ("GVWin", "nRealPages", real_pages.to_string()),
        ("GVWin", "nVirtualPages", "131072".into()),
        ("Disk", "DiskPath", disk_path.into()),
        ("Floppy", "Image", String::new()),
        ("Display", "Mode", "2".into()),
        ("Display", "ColorDepth", String::new()),
        ("Display", "Scale", "1".into()),
        ("Window", "WorkspaceWidth", "1024".into()),
        ("Window", "WorkspaceHeight", "768".into()),
        ("Window", "Width", "1024".into()),
        ("Window", "Height", "768".into()),
        ("Window", "FullScreen", "FALSE".into()),
        ("Window", "TitleBar", "TRUE".into()),
        ("Window", "Window", String::new()),
        ("Network", "Network_Type", "None".into()),
        ("Network", "NetHubHost", "localhost".into()),
        ("Network", "NetHubPort", "3333".into()),
        ("Network", "Device", String::new()),
        ("Processor", "ID", DEFAULT_PROCESSOR_ID.into()),
    ]
    .into();
    for letter in ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z"] {
        entries.push(("Drives", letter, String::new()));
    }
    entries.extend([
        ("DragDrop", "DefaultPath", String::new()),
        ("AddPackage", "Path", "A:\\".into()),
        ("Print", "Mode", "dialog".into()),
        ("Print", "SpoolDir", String::new()),
        ("Print", "Paper", "Letter".into()),
        ("Help", "HelpFile", "gvwin.hlp".into()),
        ("Help", "HelpSystemMessageFile", "gvsysmsg.hlp".into()),
        ("Tutorial", "TutorialCmdLine", String::new()),
    ]);
    entries
}

/// Set every supported setting in a newly created INI. `text` is an installation template,
/// not user data: its comments, order and legacy settings stay, while supported settings are
/// reset to this port's defaults and missing sections are appended.
pub fn ini_text_with_defaults(text: &str, disk_path: &str, real_pages: u32) -> String {
    let mut out = text.to_string();
    for (section, key, value) in default_ini_entries(disk_path, real_pages) {
        out = super::ini::set_in_text(&out, section, key, &value);
    }
    out
}

/// Create `path` as a complete GVWIN.INI when there is none. Existing files are user data and
/// are never rewritten here.
pub fn write_default_ini_if_missing(path: &Path, disk_path: &str, real_pages: u32) -> std::io::Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    std::fs::write(path, ini_text_with_defaults("", disk_path, real_pages))?;
    Ok(true)
}

impl Config {
    pub fn usage() -> &'static str {
        "usage: gvwin [options]\n\
         \t--dir <gvwin-dir>      GVWin directory (contains GVWIN.INI, GVWIN.GRM, KEYBD.DAT, help files)\n\
         \t--disk <file>          virtual disk (default: [Disk] DiskPath, GVWIN001.DSK)\n\
         \t--germ <file>          germ (default: GVWIN.GRM in the GVWin dir)\n\
         \t--size <W>x<H>         workspace size in pixels (any size; original max 1280x1024)\n\
         \t--color | --mono       display type\n\
         \t--scale <n>            integer window scaling\n\
         \t--fullscreen           borderless window covering the screen\n\
         \t--floppy <img>         diskette image in drive A: (360K-2.88MB raw sectors)\n\
         \t--switches <s>         Pilot boot switches\n\
         \t--headless             no window (for scripted installs/tests)\n\
         \t--seconds <n>          stop after n seconds of emulated time (headless)\n\
         \t--screenshot <png>     write the final screen to a PNG file\n\
         \t--script <file>        scripted input (headless; see frontend/script.rs)\n\
         \t/l=disk|floppy|net|stream  boot source, as GVWMAIN (stream = the boot stream agent)\n\
         \t/s=SWITCHES            boot switches (\\ooo octal), as GVWMAIN\n\
         \t--admin [TASK]         GV Admin: the administration menu, or one task:\n\
         \t                       elo-on, elo-off, delete-workspace, delete-basic, delete-user, file-check\n"
    }

    pub fn from_args(args: &[String]) -> Result<Config, String> {
        let mut dir: Option<PathBuf> = None;
        let mut disk: Option<PathBuf> = None;
        let mut germ: Option<PathBuf> = None;
        let mut size: Option<(usize, usize)> = None;
        let mut color: Option<bool> = None;
        let mut scale: Option<usize> = None;
        let mut fullscreen: Option<bool> = None;
        let mut floppy = None;
        let mut switches: Option<String> = None;
        let mut headless = false;
        let mut max_seconds = None;
        let mut screenshot = None;
        let mut script = None;
        let mut boot_from = String::from("disk");
        let mut admin = None;
        let mut i = 0;
        let next = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("missing value for {}", args[*i - 1]))
        };
        while i < args.len() {
            let a = args[i].as_str();
            match a {
                "--dir" => dir = Some(next(&mut i)?.into()),
                "--disk" => disk = Some(next(&mut i)?.into()),
                "--germ" => germ = Some(next(&mut i)?.into()),
                "--size" => {
                    let v = next(&mut i)?;
                    let (w, h) = v.split_once(['x', 'X']).ok_or("size must be WxH")?;
                    size = Some((
                        w.parse().map_err(|_| "bad width")?,
                        h.parse().map_err(|_| "bad height")?,
                    ));
                }
                "--color" => color = Some(true),
                "--mono" => color = Some(false),
                "--scale" => scale = Some(next(&mut i)?.parse().map_err(|_| "bad scale")?),
                "--fullscreen" => fullscreen = Some(true),
                "--floppy" => floppy = Some(PathBuf::from(next(&mut i)?)),
                "--switches" => switches = Some(next(&mut i)?),
                "--headless" => headless = true,
                "--seconds" => {
                    max_seconds = Some(next(&mut i)?.parse().map_err(|_| "bad seconds")?)
                }
                "--screenshot" => screenshot = Some(PathBuf::from(next(&mut i)?)),
                "--script" => script = Some(PathBuf::from(next(&mut i)?)),
                "-h" | "--help" => return Err(Self::usage().into()),
                "--admin" => {
                    let task = args.get(i + 1).filter(|t| !t.starts_with('-') && !t.starts_with('/')).cloned();
                    if task.is_some() {
                        i += 1;
                    }
                    admin = Some(task);
                }
                // GVWMAIN 0x2c7c: /l= is matched case-insensitively as a prefix of disk, floppy,
                // net or stream (its scan stops at a literal 't'); /s= adds boot switches
                _ if a.to_ascii_lowercase().starts_with("/l=") => {
                    let v = a[3..].to_ascii_lowercase();
                    let v = v.split('t').next().unwrap_or("").to_string();
                    boot_from = ["disk", "floppy", "net", "stream"]
                        .into_iter()
                        .find(|k| !v.is_empty() && k.starts_with(&v))
                        .ok_or_else(|| format!("Invalid command line switch. ({a})"))?
                        .to_string();
                }
                _ if a.to_ascii_lowercase().starts_with("/s=") => {
                    switches.get_or_insert_with(String::new).push_str(&a[3..]);
                }
                _ => return Err(format!("unknown argument {a}\n{}", Self::usage())),
            }
            i += 1;
        }
        let gvwin_dir = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        let ini_path = resolve(&gvwin_dir, "GVWIN.INI");
        let ini = Ini::load(&ini_path).unwrap_or_default();
        let disk_path = disk
            .unwrap_or_else(|| resolve(&gvwin_dir, ini.get_or("Disk", "DiskPath", "GVWIN001.DSK")));
        let germ_path = germ.unwrap_or_else(|| resolve(&gvwin_dir, "GVWIN.GRM"));
        // Mode 0 = black and white; -1 ("like hardware"), 1 and 2 all run in 256 colours: the
        // byte-colour bitmap is converted through the 256-entry CLT, so it works the same on a
        // true-colour host as on a palette device.
        let mode = ini.get_int("Display", "Mode", -1);
        let ini_color = match ini.get("Display", "ColorDepth").filter(|v| !v.trim().is_empty()) {
            Some(v) => v.trim() != "1",
            None => mode != 0,
        };
        let w = ini
            .get_int(
                "Window",
                "WorkspaceWidth",
                ini.get_int("Window", "Width", 1024),
            )
            .max(64) as usize;
        let h = ini
            .get_int(
                "Window",
                "WorkspaceHeight",
                ini.get_int("Window", "Height", 768),
            )
            .max(64) as usize;
        let (width, height) = size.unwrap_or((w, h));
        // GVWMAIN 0x2548: both values must be digits only, and at least 16 MB of virtual
        // memory
        let digits = |key: &str, default: &str, msg: &str| -> Result<i64, String> {
            let v = ini.get("GVWin", key).map(str::trim).filter(|v| !v.is_empty()).unwrap_or(default);
            // GVWin 2.3 writes nRealPages=-1 for "default": 16 MB here (with 4 MB font
            // processing can deadlock Pilot's paging, docs/architecture.md)
            if key == "nRealPages" && v == "-1" {
                return Ok(32768);
            }
            if !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(msg.to_string());
            }
            v.parse::<i64>().map_err(|_| msg.to_string())
        };
        // defaults when the keys are missing: 16 MB real, 64 MB virtual (GVWMAIN's own were
        // 4096 and 65536; GVWin 2.3 installs 131072 virtual pages)
        let virt = digits("nVirtualPages", "131072", "Invalid selection for nVirtualPages in GVWin.ini!")?;
        if virt < 0x8000 {
            return Err("Mesa Virtual memory is less than the minimum requirement, 16MB.".into());
        }
        let virtual_pages = virt.min(1 << 22) as u32;
        let real = digits("nRealPages", "32768", "Invalid selection for nRealPages in GVWin.ini!")?;
        let real_pages = (real as u32).clamp(256, 65536).min(virtual_pages);
        Ok(Config {
            real_pages,
            virtual_pages,
            width,
            height,
            color: color.unwrap_or(ini_color),
            scale: scale.unwrap_or(ini.get_int("Display", "Scale", 1).max(1) as usize),
            fullscreen: fullscreen.unwrap_or(ini.get_bool("Window", "FullScreen", false)),
            title_bar: ini.get_bool("Window", "TitleBar", true),
            network: ini.get_or("Network", "Network_Type", "None").to_string(),
            // the port's diskette: a disk image ([Floppy] Image, relative to the GVWin directory)
            floppy_image: floppy.or_else(|| ini.get("Floppy", "Image").filter(|v| !v.is_empty()).map(|v| gvwin_dir.join(v))),
            boot_switches: switches.unwrap_or_default(),
            print_mode: ini.get_or("Print", "Mode", "dialog").to_string(),
            paper: ini.get("Print", "Paper").and_then(pcl2pdf::paper_code).unwrap_or(pcl2pdf::PAPER_LETTER),
            spool_dir: ini
                .get("Print", "SpoolDir")
                .filter(|v| !v.trim().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| gvwin_dir.join("SPOOL")),
            help_file: resolve(&gvwin_dir, ini.get_or("Help", "HelpFile", "gvwin.hlp")),
            help_sysmsg_file: resolve(
                &gvwin_dir,
                ini.get_or("Help", "HelpSystemMessageFile", "gvsysmsg.hlp"),
            ),
            headless,
            max_seconds,
            screenshot,
            script,
            processor_id: parse_processor_id(ini.get_or("Processor", "ID", DEFAULT_PROCESSOR_ID)),
            boot_from,
            admin,
            gvwin_dir,
            ini_path,
            disk_path,
            germ_path,
            ini,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{default_ini_entries, ini_text_with_defaults, write_default_ini_if_missing, Config};
    use crate::frontend::ini::Ini;
    use crate::frontend::viewport::Viewport;

    #[test]
    fn fresh_ini_contains_every_supported_default() {
        let entries = default_ini_entries("GVWIN001.DSK", 32768);
        assert_eq!(entries.len(), 53);
        let ini = Ini::parse(&ini_text_with_defaults("", "GVWIN001.DSK", 32768));
        for (section, key, value) in entries {
            assert_eq!(ini.get(section, key), Some(value.as_str()), "{section}.{key}");
        }
    }

    #[test]
    fn installation_template_keeps_legacy_text_but_supported_keys_use_defaults() {
        let original = "; keep me\n[Tutorial]\nTutorialCmdLine=C:\\GVWIN2\\tbook.exe gvwinqt.tbk\n\n[Print]\nPaper=A4\n\n[PCPC]\nWORKSPLS=0FC\n";
        let text = ini_text_with_defaults(original, "GVWIN001.DSK", 32768);
        assert!(text.contains("; keep me"));
        assert!(text.contains("WORKSPLS=0FC"));
        let ini = Ini::parse(&text);
        assert_eq!(ini.get("Tutorial", "TutorialCmdLine"), Some(""));
        assert_eq!(ini.get("Print", "Paper"), Some("Letter"));
        assert_eq!(ini.get("Disk", "DiskPath"), Some("GVWIN001.DSK"));
    }

    #[test]
    fn fresh_ini_file_is_not_rewritten_when_present() {
        let dir = std::env::temp_dir().join(format!("gvwin-default-ini-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("GVWIN.INI");
        assert!(write_default_ini_if_missing(&path, "GVWIN001.DSK", 32768).unwrap());
        let ini = Ini::parse(&std::fs::read_to_string(&path).unwrap());
        assert_eq!(ini.get("Network", "Network_Type"), Some("None"));
        std::fs::write(&path, "[Print]\nPaper=A4\n").unwrap();
        assert!(!write_default_ini_if_missing(&path, "GVWIN001.DSK", 32768).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[Print]\nPaper=A4\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_written_defaults_mean_unset() {
        let dir = std::env::temp_dir().join(format!("gvwin-config-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("GVWIN.INI"), "[Display]\nMode=0\nColorDepth=\n\n[Print]\nSpoolDir=\n").unwrap();
        let cfg = Config::from_args(&["--dir".into(), dir.to_string_lossy().into_owned()]).unwrap();
        assert!(!cfg.color);
        assert_eq!(cfg.spool_dir, dir.join("SPOOL"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_fit_workspace_does_not_need_native_scrollbars() {
        let cfg = Config::from_args(&["--size".into(), "1800x1130".into()]).unwrap();
        let mut view = Viewport::native(15);
        assert_eq!(view.bars(1800, 1130, cfg.width, cfg.height), (1800, 1130, false, false));
        assert_eq!(view.bars(1800, 1145, cfg.width, cfg.height + 16), (1785, 1130, true, true));
        assert_eq!(view.bars(1800, 1130, cfg.width, cfg.height), (1800, 1130, false, false));
    }
}
