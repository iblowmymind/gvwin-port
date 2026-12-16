//! Runtime configuration: config.toml in the GVWin directory (frontend::settings, converted
//! from Setup's GVWIN.INI once) and the command line, which overrides it.
use super::settings::{self, Settings, PAGES_PER_MB};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    pub gvwin_dir: PathBuf,
    /// config.toml (it may not exist yet)
    pub settings_path: PathBuf,
    pub settings: Settings,
    /// there was no settings file: the defaults are in use
    pub settings_missing: bool,
    /// unknown keys and the like, for the log
    pub warnings: Vec<String>,
    pub disk_path: PathBuf,
    pub germ_path: PathBuf,
    pub real_pages: u32,
    pub virtual_pages: u32,
    /// the workspace (also when only the defaults apply: see `settings.display` for what was set)
    pub width: usize,
    pub height: usize,
    pub color: bool,
    pub scale: usize,
    pub fullscreen: bool,
    pub floppy_image: Option<PathBuf>,
    pub boot_switches: String,
    /// the LaserJet's default paper (PCL paper code), Letter unless set
    pub paper: i64,
    pub spool_dir: PathBuf,
    pub help_file: PathBuf,
    pub help_sysmsg_file: PathBuf,
    pub headless: bool,
    pub max_seconds: Option<u64>,
    pub screenshot: Option<PathBuf>,
    /// input script for unattended runs (frontend::script)
    pub script: Option<PathBuf>,
    /// the 48-bit processor (host) ID
    pub processor_id: [u16; 3],
    /// GVWMAIN `/l=` boot source: disk (default), floppy, net, stream
    pub boot_from: String,
    /// `--admin [TASK]`: GV Admin (Some(None) = the menu)
    pub admin: Option<Option<String>>,
}

/// A file in the GVWin directory (any letter case, as DOS names are), or a path.
fn resolve(dir: &Path, p: &str) -> PathBuf {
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
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
                return e.path();
            }
        }
    }
    cand
}

/// Used without `machine.processor_id` (a locally administered Ethernet address).
pub const DEFAULT_PROCESSOR_ID: &str = "0200AA001234";

pub fn parse_processor_id(s: &str) -> [u16; 3] {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    let v = u64::from_str_radix(&hex, 16).unwrap_or(0x0200_AA00_1234) & 0xFFFF_FFFF_FFFF;
    [(v >> 32) as u16, (v >> 16) as u16, v as u16]
}

/// Write the defaults as config.toml in `dir` when it has no settings file. Existing files
/// are user data and are never rewritten here.
pub fn write_default_if_missing(dir: &Path, defaults: &Settings) -> std::io::Result<bool> {
    let l = settings::load(dir).map_err(std::io::Error::other)?;
    if !l.missing {
        return Ok(false);
    }
    std::fs::write(&l.path, settings::render(defaults))?;
    Ok(true)
}

impl Config {
    pub fn usage() -> &'static str {
        "usage: gvwin [options]\n\
         \t--dir <gvwin-dir>      GVWin directory (config.toml, GVWIN.GRM, KEYBD.DAT, help files)\n\
         \t--disk <file>          virtual disk (default: machine.disk, GVWIN001.DSK)\n\
         \t--germ <file>          germ (default: GVWIN.GRM in the GVWin dir)\n\
         \t--size <W>x<H>         workspace size in pixels (any size; original max 1280x1024)\n\
         \t--color | --mono       display type\n\
         \t--scale <n>            integer window scaling\n\
         \t--fullscreen           start in full screen\n\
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
                    let (w, h) = settings::parse_size(&v).ok_or("size must be WxH")?;
                    size = Some((w as usize, h as usize));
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
                    let task = args
                        .get(i + 1)
                        .filter(|t| !t.starts_with('-') && !t.starts_with('/'))
                        .cloned();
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
        let loaded = settings::load(&gvwin_dir)?;
        let s = loaded.settings;
        let disk_path = disk.unwrap_or_else(|| resolve(&gvwin_dir, &s.machine.disk));
        let germ_path = germ.unwrap_or_else(|| resolve(&gvwin_dir, "GVWIN.GRM"));
        let width = s.display.width.unwrap_or(1024) as usize;
        let height = s.display.height.unwrap_or(768) as usize;
        let (width, height) = size.unwrap_or((width, height));
        // "auto" scaling is for bare metal (screen sizes are known there); 1 in a window
        let ini_scale = match s.display.scale {
            settings::Scale::Fixed(n) => n as usize,
            settings::Scale::Auto => 1,
        };
        let virtual_pages = (s.machine.virtual_memory_mb * PAGES_PER_MB).min(1 << 22);
        let real_pages = (s.machine.memory_mb * PAGES_PER_MB)
            .clamp(256, 65536)
            .min(virtual_pages);
        Ok(Config {
            real_pages,
            virtual_pages,
            width,
            height,
            color: color.unwrap_or(s.display.color),
            scale: scale.unwrap_or(ini_scale).max(1),
            fullscreen: fullscreen.unwrap_or(s.window.fullscreen),
            floppy_image: floppy
                .or_else(|| settings::nonempty(&s.floppy.image).map(|v| gvwin_dir.join(v))),
            boot_switches: switches.unwrap_or_default(),
            paper: pcl2pdf::paper_code(&s.print.paper).unwrap_or(pcl2pdf::PAPER_LETTER),
            spool_dir: settings::nonempty(&s.print.spool_dir)
                .map(PathBuf::from)
                .unwrap_or_else(|| gvwin_dir.join("SPOOL")),
            // the help files come with GVWin, in its directory
            help_file: resolve(&gvwin_dir, "gvwin.hlp"),
            help_sysmsg_file: resolve(&gvwin_dir, "gvsysmsg.hlp"),
            headless,
            max_seconds,
            screenshot,
            script,
            processor_id: parse_processor_id(s.processor_id().unwrap_or(DEFAULT_PROCESSOR_ID)),
            boot_from,
            admin,
            gvwin_dir,
            settings_path: loaded.path,
            settings_missing: loaded.missing,
            warnings: loaded.warnings,
            settings: s,
            disk_path,
            germ_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{write_default_if_missing, Config};
    use crate::frontend::settings::{self, Settings};
    use crate::frontend::viewport::Viewport;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("gvwin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn default_file_is_not_rewritten_when_present() {
        let dir = temp("default-config");
        assert!(write_default_if_missing(&dir, &Settings::default()).unwrap());
        let path = dir.join(settings::FILE_NAME);
        assert_eq!(settings::load(&dir).unwrap().settings, Settings::default());
        std::fs::write(&path, "[print]\npaper = \"A4\"\n").unwrap();
        assert!(!write_default_if_missing(&dir, &Settings::default()).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[print]\npaper = \"A4\"\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_and_the_command_line() {
        let dir = temp("config");
        std::fs::write(dir.join(settings::FILE_NAME), "[display]\ncolor = false\nwidth = 800\nheight = 600\n[machine]\nmemory_mb = 8\n[print]\nspool_dir = \"\"\n").unwrap();
        let d = dir.to_string_lossy().into_owned();
        let cfg = Config::from_args(&["--dir".into(), d.clone()]).unwrap();
        assert!(!cfg.color);
        assert_eq!((cfg.width, cfg.height), (800, 600));
        assert_eq!(cfg.real_pages, 8 * 2048);
        assert_eq!(cfg.spool_dir, dir.join("SPOOL"));
        let cfg = Config::from_args(&[
            "--dir".into(),
            d,
            "--color".into(),
            "--size".into(),
            "1024x768".into(),
        ])
        .unwrap();
        assert!(cfg.color);
        assert_eq!((cfg.width, cfg.height), (1024, 768));
        // a mistake in the file stops the start, with its line
        std::fs::write(dir.join(settings::FILE_NAME), "[display]\n\ncolor = 3\n").unwrap();
        let e =
            Config::from_args(&["--dir".into(), dir.to_string_lossy().into_owned()]).unwrap_err();
        assert!(e.contains("line 3"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exact_fit_workspace_does_not_need_native_scrollbars() {
        let cfg = Config::from_args(&["--size".into(), "1800x1130".into()]).unwrap();
        let mut view = Viewport::native(15);
        assert_eq!(
            view.bars(1800, 1130, cfg.width, cfg.height),
            (1800, 1130, false, false)
        );
        assert_eq!(
            view.bars(1800, 1145, cfg.width, cfg.height + 16),
            (1785, 1130, true, true)
        );
        assert_eq!(
            view.bars(1800, 1130, cfg.width, cfg.height),
            (1800, 1130, false, false)
        );
    }
}
