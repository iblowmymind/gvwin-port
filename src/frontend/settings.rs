//! config.toml: the port's settings, in the GVWin directory (the data directory of the
//! packaged builds, `\GVWIN` on bare metal). Every key is optional. Earlier versions kept them
//! in GVWIN.INI (Setup's format); when config.toml is missing and GVWIN.INI exists, the INI
//! file is converted once ([`from_ini`]) and left as it is.
//!
//! A value of the wrong type or an unknown choice is an error (with its line); an unknown key
//! is only a warning, so that a file written for a newer version still works.
use super::ini::Ini;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "config.toml";
/// Setup's configuration file, converted once.
pub const LEGACY_FILE_NAME: &str = "GVWIN.INI";
/// Mesa pages (512 bytes) per megabyte.
pub const PAGES_PER_MB: u32 = 2048;
/// The most real memory GlobalView runs with (31 MB: Pilot stops at MP 915 with 32 MB).
pub const MAX_MEMORY_MB: u32 = 31;
/// The least virtual memory GlobalView starts with. Pilot uses at most 32 MB of it.
pub const MIN_VIRTUAL_MB: u32 = 32;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub machine: Machine,
    pub display: Display,
    pub window: Window,
    pub floppy: Floppy,
    pub network: Network,
    pub drives: Drives,
    pub files: Files,
    pub print: Print,
    pub help: Help,
    pub uefi: Uefi,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Machine {
    /// the virtual disk: a file in the GVWin directory, or a path
    pub disk: String,
    pub memory_mb: u32,
    pub virtual_memory_mb: u32,
    /// the 48-bit processor (XNS host) ID, 12 hex digits
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processor_id: Option<String>,
}

impl Default for Machine {
    fn default() -> Self {
        Machine {
            disk: "GVWIN001.DSK".into(),
            memory_mb: MAX_MEMORY_MB,
            virtual_memory_mb: 64,
            processor_id: None,
        }
    }
}

/// Whole-number pixel scaling, or `"auto"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scale {
    Fixed(u32),
    Auto,
}

impl Default for Scale {
    fn default() -> Self {
        Scale::Fixed(1)
    }
}

impl Serialize for Scale {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Scale::Fixed(n) => s.serialize_u32(*n),
            Scale::Auto => s.serialize_str("auto"),
        }
    }
}

impl<'de> Deserialize<'de> for Scale {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            N(i64),
            S(String),
        }
        match Raw::deserialize(d)? {
            Raw::N(n) if (1..=16).contains(&n) => Ok(Scale::Fixed(n as u32)),
            Raw::S(s) if s.eq_ignore_ascii_case("auto") => Ok(Scale::Auto),
            _ => Err(serde::de::Error::custom(
                "scale is a whole number from 1 to 16, or \"auto\"",
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    /// false: monochrome
    pub color: bool,
    /// the workspace size (default: 1024x768 on the desktop, the screen's size on bare metal)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub scale: Scale,
}

impl Default for Display {
    fn default() -> Self {
        Display {
            color: true,
            width: None,
            height: None,
            scale: Scale::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    /// start in the host's full screen mode
    pub fullscreen: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Floppy {
    /// a diskette image for drive A:
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NetworkType {
    #[default]
    None,
    /// Dodo's NetHub over TCP
    NetHub,
    /// XNS frames directly on an Ethernet interface (pcap on the desktop, SNP on bare metal)
    Ethernet,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    #[serde(rename = "type")]
    pub kind: NetworkType,
    /// host:port
    pub nethub: String,
    /// the pcap interface (desktop)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// bare metal, NetHub: a static IPv4 address with its prefix length, "192.168.1.50/24"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            kind: NetworkType::None,
            nethub: "localhost:3333".into(),
            device: None,
            address: None,
            gateway: None,
        }
    }
}

impl Network {
    /// NetHub's host and port.
    pub fn nethub_address(&self) -> Result<(String, u16), String> {
        let s = self.nethub.trim();
        match s.rsplit_once(':') {
            Some((h, p)) => Ok((
                h.trim().to_string(),
                p.trim()
                    .parse()
                    .map_err(|_| format!("network.nethub = \"{s}\": the port is not a number"))?,
            )),
            None => Ok((s.to_string(), 3333)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drives {
    /// bare metal: the other FAT volumes get the free letters from D:
    pub auto: bool,
    /// drive letter -> directory (desktop) or volume (bare metal: "FS1:\DIR", "LABEL=NAME\DIR")
    #[serde(flatten)]
    pub letters: BTreeMap<String, String>,
}

impl Default for Drives {
    fn default() -> Self {
        Drives {
            auto: true,
            letters: BTreeMap::new(),
        }
    }
}

impl Drives {
    /// The mapped letters (upper case) with their non-empty values.
    pub fn mapped(&self) -> Vec<(char, String)> {
        let mut v: Vec<(char, String)> = self
            .letters
            .iter()
            .filter_map(|(k, v)| {
                let mut c = k.chars();
                match (c.next(), c.next()) {
                    (Some(l), None) if l.is_ascii_alphabetic() && !v.trim().is_empty() => {
                        Some((l.to_ascii_uppercase(), v.trim().to_string()))
                    }
                    _ => None,
                }
            })
            .collect();
        // "c" and "C" are the same drive
        v.sort_by_key(|e| e.0);
        v.dedup_by_key(|e| e.0);
        v
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Files {
    /// where icons dragged out of GlobalView go (a DOS path; default: the host's Desktop)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drop_dir: Option<String>,
    /// where the install agent looks for packages (a DOS path)
    pub package_dir: String,
    /// PC File Access keeps what GlobalView deletes and replaces in DELETED (GVWin directory)
    pub keep_deleted: bool,
}

impl Default for Files {
    fn default() -> Self {
        Files {
            drop_dir: None,
            package_dir: "A:\\".into(),
            keep_deleted: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrintMode {
    /// the host's print dialog
    #[default]
    Dialog,
    /// straight to the default printer (or `printer`)
    Direct,
    /// only the PDF in the spool directory
    File,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Print {
    pub mode: PrintMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub printer: Option<String>,
    pub paper: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spool_dir: Option<String>,
}

impl Default for Print {
    fn default() -> Self {
        Print {
            mode: PrintMode::Dialog,
            printer: None,
            paper: "Letter".into(),
            spool_dir: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Help {
    /// the tutorial's command line (GVWin's ToolBook tutorial)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tutorial: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InputPolicy {
    #[default]
    Auto,
    Firmware,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsbMode {
    /// drive USB keyboards and mice directly: polled on Insyde firmware, asynchronous
    /// transfers elsewhere
    #[default]
    Auto,
    /// asynchronous interrupt transfers (each report hands itself over)
    Async,
    /// polled from the main loop (firmware that runs asynchronous transfers in SMM)
    Poll,
    /// polled, without asking the devices to repeat their reports at a short interval (for a
    /// device that does not take that well)
    #[serde(rename = "poll-on-change")]
    PollOnChange,
    /// do not take over USB input devices (diagnostic)
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ps2 {
    #[default]
    Auto,
    Force,
    Off,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnExit {
    #[default]
    Shutdown,
    Reboot,
    Firmware,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Uefi {
    /// the graphics mode, "WxH"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    pub input: InputPolicy,
    pub usb: UsbMode,
    pub ps2: Ps2,
    pub mouse_speed: u32,
    pub rtc_offset_minutes: i64,
    pub on_exit: OnExit,
    /// draw input-path checkpoint codes in the screen corner (freeze diagnostics)
    pub checkpoints: bool,
}

impl Default for Uefi {
    fn default() -> Self {
        Uefi {
            screen: None,
            input: InputPolicy::Auto,
            usb: UsbMode::Auto,
            ps2: Ps2::Auto,
            mouse_speed: 100,
            rtc_offset_minutes: 0,
            on_exit: OnExit::Shutdown,
            checkpoints: false,
        }
    }
}

/// A "WxH" size.
pub fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Keys this version knows, by section (the [drives] letters are checked separately).
const KNOWN: &[(&str, &[&str])] = &[
    (
        "machine",
        &["disk", "memory_mb", "virtual_memory_mb", "processor_id"],
    ),
    ("display", &["color", "width", "height", "scale"]),
    ("window", &["fullscreen"]),
    ("floppy", &["image"]),
    (
        "network",
        &["type", "nethub", "device", "address", "gateway"],
    ),
    ("drives", &["auto"]),
    ("files", &["drop_dir", "package_dir", "keep_deleted"]),
    ("print", &["mode", "printer", "paper", "spool_dir"]),
    ("help", &["tutorial"]),
    (
        "uefi",
        &[
            "screen",
            "input",
            "usb",
            "ps2",
            "mouse_speed",
            "rtc_offset_minutes",
            "on_exit",
            "checkpoints",
        ],
    ),
];

/// Settings from config.toml's text, with warnings for keys this version does not know.
pub fn parse(text: &str) -> Result<(Settings, Vec<String>), String> {
    let table: toml::Table = text.parse().map_err(|e: toml::de::Error| e.to_string())?;
    let mut warnings = Vec::new();
    for (section, value) in &table {
        let Some((_, keys)) = KNOWN.iter().find(|(s, _)| s == section) else {
            warnings.push(format!("unknown section [{section}]"));
            continue;
        };
        let Some(t) = value.as_table() else {
            warnings.push(format!("{section} is not a section"));
            continue;
        };
        for k in t.keys() {
            let letter =
                section == "drives" && k.len() == 1 && k.chars().all(|c| c.is_ascii_alphabetic());
            if !keys.contains(&k.as_str()) && !letter {
                warnings.push(format!("unknown key {section}.{k}"));
            }
        }
    }
    let mut s: Settings = toml::from_str(text).map_err(|e| e.to_string())?;
    s.validate()?;
    // drive letters in upper case, unset ones left out
    s.drives.letters = s.drives.mapped().into_iter().map(|(c, v)| (c.to_string(), v)).collect();
    Ok((s, warnings))
}

impl Settings {
    fn validate(&self) -> Result<(), String> {
        let m = &self.machine;
        // Pilot counts real pages in 16 bits: 32 MB (65536 pages) stops it at MP 915
        if !(1..=MAX_MEMORY_MB).contains(&m.memory_mb) {
            return Err(format!("machine.memory_mb = {}: from 1 to {MAX_MEMORY_MB} (GlobalView cannot use 32 MB or more)", m.memory_mb));
        }
        // GlobalView allocates almost 60000 pages while starting: with less than 32 MB it
        // stalls; Pilot uses at most 65536 pages (32 MB) of whatever is offered, but the germ
        // maps pages just above real memory, so more than real memory is needed
        if !(MIN_VIRTUAL_MB..=2048).contains(&m.virtual_memory_mb) {
            return Err(format!("machine.virtual_memory_mb = {}: from {MIN_VIRTUAL_MB} to 2048", m.virtual_memory_mb));
        }
        for (what, v) in [
            ("width", self.display.width),
            ("height", self.display.height),
        ] {
            if v.is_some_and(|v| !(64..=8192).contains(&v)) {
                return Err(format!("display.{what} = {}: from 64 to 8192", v.unwrap()));
            }
        }
        if let Some(s) = self.uefi.screen.as_deref().filter(|s| !s.trim().is_empty()) {
            if parse_size(s).is_none() {
                return Err(format!("uefi.screen = \"{s}\": not WIDTHxHEIGHT"));
            }
        }
        self.network.nethub_address()?;
        if !(10..=1000).contains(&self.uefi.mouse_speed) {
            return Err(format!(
                "uefi.mouse_speed = {}: from 10 to 1000 (percent)",
                self.uefi.mouse_speed
            ));
        }
        Ok(())
    }

    /// The processor ID if one is set.
    pub fn processor_id(&self) -> Option<&str> {
        nonempty(&self.machine.processor_id)
    }
}

/// An optional string that is set and not blank.
pub fn nonempty(v: &Option<String>) -> Option<&str> {
    v.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

/// A TOML string literal.
fn q(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// The column the comments of config.toml start at.
const COMMENT_COLUMN: usize = 34;

/// Builds config.toml's text: entries with aligned comments.
struct Doc(String);

impl Doc {
    /// A line as it is (a header, a comment of its own, a blank line).
    fn raw(&mut self, l: &str) {
        self.0.push_str(l);
        self.0.push('\n');
    }
    /// `text`, then `# comment` at the comment column (if any).
    fn entry(&mut self, text: &str, comment: &str) {
        if comment.is_empty() {
            return self.raw(text);
        }
        let pad = COMMENT_COLUMN.saturating_sub(text.chars().count()).max(1);
        self.raw(&format!("{text}{}# {comment}", " ".repeat(pad)));
    }
    /// `key = value` when set, else the key commented out with an example value.
    fn opt(&mut self, key: &str, v: &Option<String>, example: &str, comment: &str) {
        match nonempty(v) {
            Some(s) => self.entry(&format!("{key} = {}", q(s)), comment),
            None => self.entry(&format!("# {key} = {example}"), comment),
        }
    }
}

/// The settings as a commented config.toml.
pub fn render(s: &Settings) -> String {
    let (m, d, n, u) = (&s.machine, &s.display, &s.network, &s.uefi);
    let mut o = Doc(String::new());
    o.raw("# GlobalView for Windows (gvwin-port) settings. Every key is optional; see");
    o.raw("# docs/configuration.md. Command-line options override these.");
    o.raw("");
    o.raw("[machine]");
    o.entry(&format!("disk = {}", q(&m.disk)), "in this directory, or a path");
    o.raw("# memory in megabytes: 1 MB = 2048 pages of 512 bytes (GVWin's nRealPages, nVirtualPages)");
    o.entry(&format!("memory_mb = {}", m.memory_mb), "1 to 31; 31 keeps all of GlobalView's VM in memory");
    o.entry(&format!("virtual_memory_mb = {}", m.virtual_memory_mb), "32 or more (GlobalView uses at most 32 MB)");
    o.opt("processor_id", &m.processor_id, "\"0200AA001234\"", "the 48-bit XNS host ID, unique on a network");
    o.raw("");
    o.raw("[display]");
    o.entry(&format!("color = {}", d.color), "false: monochrome");
    match (d.width, d.height) {
        (Some(w), Some(h)) => {
            o.entry(&format!("width = {w}"), "the workspace, in pixels");
            o.entry(&format!("height = {h}"), "");
        }
        _ => {
            o.entry("# width = 1024", "the workspace (unset: 1024x768 on the desktop,");
            o.entry("# height = 768", "the screen's size on bare metal)");
        }
    }
    match d.scale {
        Scale::Fixed(k) => o.entry(&format!("scale = {k}"), "1 to 16, or \"auto\" (bare metal: 2 on 4K screens)"),
        Scale::Auto => o.entry("scale = \"auto\"", "or 1 to 16"),
    }
    o.raw("");
    o.entry("[window]", "desktop");
    o.entry(&format!("fullscreen = {}", s.window.fullscreen), "start in the host's full screen mode");
    o.raw("");
    o.raw("[floppy]");
    o.opt("image", &s.floppy.image, "\"floppy.img\"", "a diskette image for drive A:");
    o.raw("");
    o.raw("[network]");
    let kind = match n.kind {
        NetworkType::None => "none",
        NetworkType::NetHub => "nethub",
        NetworkType::Ethernet => "ethernet",
    };
    o.entry(&format!("type = {}", q(kind)), "\"none\", \"nethub\" (Dodo's NetHub), \"ethernet\" (XNS on the card)");
    o.entry(&format!("nethub = {}", q(&n.nethub)), "host:port");
    o.opt("device", &n.device, "\"en0\"", "desktop, ethernet: the pcap interface");
    o.opt("address", &n.address, "\"192.168.1.50/24\"", "bare metal, nethub: a static address (unset: DHCP)");
    o.opt("gateway", &n.gateway, "\"192.168.1.1\"", "");
    o.raw("");
    o.entry("[drives]", "PC File Access: DOS drive letters");
    o.entry(&format!("auto = {}", s.drives.auto), "bare metal: the other FAT volumes get D:, E:, ...");
    let mapped = s.drives.mapped();
    if mapped.is_empty() {
        o.entry("# C = \"/home/me\"", "desktop: a host directory");
        o.entry("# D = 'FS1:\\DOCS'", "bare metal: a volume by number, or 'LABEL=NAME\\DIR'");
    }
    for (c, v) in mapped {
        o.raw(&format!("{c} = {}", q(&v)));
    }
    o.raw("");
    o.raw("[files]");
    o.opt("drop_dir", &s.files.drop_dir, "'C:\\DROPPED'", "icons dragged out of GlobalView (unset: the Desktop)");
    o.entry(&format!("package_dir = {}", q(&s.files.package_dir)), "where the install agent looks for packages");
    o.entry(&format!("keep_deleted = {}", s.files.keep_deleted), "PC files deleted or replaced are kept in DELETED");
    o.raw("");
    o.raw("[print]");
    let mode = match s.print.mode {
        PrintMode::Dialog => "dialog",
        PrintMode::Direct => "direct",
        PrintMode::File => "file",
    };
    o.entry(&format!("mode = {}", q(mode)), "\"dialog\", \"direct\" (to a printer), \"file\" (the PDF only)");
    o.opt("printer", &s.print.printer, "\"Office\"", "direct: a printer other than the default");
    o.entry(&format!("paper = {}", q(&s.print.paper)), "Letter, Legal, A4, A5, A3, Executive");
    o.opt("spool_dir", &s.print.spool_dir, "\"SPOOL\"", "where the PDFs go");
    o.raw("");
    o.raw("[help]");
    o.opt("tutorial", &s.help.tutorial, "\"tbook.exe gvwinqt.tbk\"", "the tutorial's command line");
    o.raw("");
    o.entry("[uefi]", "bare metal");
    o.opt("screen", &u.screen, "\"1920x1080\"", "the graphics mode (unset: the firmware's)");
    let input = match u.input {
        InputPolicy::Auto => "auto",
        InputPolicy::Firmware => "firmware",
    };
    o.entry(&format!("input = {}", q(input)), "\"auto\", \"firmware\" (the firmware's console only)");
    let usb = match u.usb {
        UsbMode::Auto => "auto",
        UsbMode::Async => "async",
        UsbMode::Poll => "poll",
        UsbMode::PollOnChange => "poll-on-change",
        UsbMode::Off => "off",
    };
    o.entry(&format!("usb = {}", q(usb)), "\"auto\", \"off\" (leave USB keyboards and mice to the firmware)");
    let ps2 = match u.ps2 {
        Ps2::Auto => "auto",
        Ps2::Force => "force",
        Ps2::Off => "off",
    };
    o.entry(&format!("ps2 = {}", q(ps2)), "\"auto\", \"force\", \"off\"");
    o.entry(&format!("mouse_speed = {}", u.mouse_speed), "percent");
    o.entry(&format!("rtc_offset_minutes = {}", u.rtc_offset_minutes), "minutes the PC's clock is ahead of UTC");
    let on_exit = match u.on_exit {
        OnExit::Shutdown => "shutdown",
        OnExit::Reboot => "reboot",
        OnExit::Firmware => "firmware",
    };
    o.entry(&format!("on_exit = {}", q(on_exit)), "\"shutdown\", \"reboot\", \"firmware\"");
    if u.checkpoints {
        o.entry("checkpoints = true", "freeze diagnostics: input checkpoints in the screen corner");
    } else {
        o.entry("# checkpoints = true", "freeze diagnostics: input checkpoints in the screen corner");
    }
    o.0
}

/// GVWIN.INI's settings in the new form.
pub fn from_ini(ini: &Ini) -> Settings {
    let mut s = Settings::default();
    let get = |sec: &str, key: &str| {
        ini.get(sec, key)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let int = |sec: &str, key: &str| get(sec, key).and_then(|v| v.parse::<i64>().ok());
    let mb =
        |pages: i64| ((pages.max(0) as u64 + PAGES_PER_MB as u64 / 2) / PAGES_PER_MB as u64) as u32;
    if let Some(d) = get("Disk", "DiskPath") {
        // C:\GVWIN001.DSK: the file in the GVWin directory
        s.machine.disk = if d.contains('\\') {
            d.rsplit('\\').next().unwrap_or(&d).to_string()
        } else {
            d
        };
    }
    if let Some(p) = int("GVWin", "nRealPages").filter(|&p| p > 0) {
        s.machine.memory_mb = mb(p).clamp(1, MAX_MEMORY_MB);
    }
    if let Some(p) = int("GVWin", "nVirtualPages").filter(|&p| p > 0) {
        s.machine.virtual_memory_mb = mb(p).clamp(MIN_VIRTUAL_MB, 2048);
    }
    s.machine.processor_id = get("Processor", "ID");
    s.display.color = match get("Display", "ColorDepth") {
        Some(v) => v != "1",
        None => int("Display", "Mode") != Some(0),
    };
    let w = int("Window", "WorkspaceWidth").or_else(|| int("Window", "Width"));
    let h = int("Window", "WorkspaceHeight").or_else(|| int("Window", "Height"));
    if let (Some(w), Some(h)) = (w, h) {
        s.display.width = Some(w.clamp(64, 8192) as u32);
        s.display.height = Some(h.clamp(64, 8192) as u32);
    }
    match get("Display", "Scale") {
        Some(v) if v.eq_ignore_ascii_case("auto") => s.display.scale = Scale::Auto,
        Some(v) => s.display.scale = Scale::Fixed(v.parse::<u32>().unwrap_or(1).clamp(1, 16)),
        None => {}
    }
    s.window.fullscreen = ini.get_bool("Window", "FullScreen", false);
    s.floppy.image = get("Floppy", "Image");
    s.network.kind = match get("Network", "Network_Type")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("nethub") => NetworkType::NetHub,
        Some("pcap" | "ndis" | "odi" | "xns" | "snp" | "ethernet") => NetworkType::Ethernet,
        _ => NetworkType::None,
    };
    let host = get("Network", "NetHubHost").unwrap_or_else(|| "localhost".into());
    s.network.nethub = format!("{host}:{}", int("Network", "NetHubPort").unwrap_or(3333));
    s.network.device = get("Network", "Device");
    if let Some(a) = get("UEFI", "IPAddress") {
        let mask = get("UEFI", "SubnetMask").unwrap_or_else(|| "255.255.255.0".into());
        let bits: u32 = mask
            .split('.')
            .filter_map(|p| p.parse::<u8>().ok())
            .map(|b| b.count_ones())
            .sum();
        s.network.address = Some(format!("{a}/{bits}"));
    }
    s.network.gateway = get("UEFI", "Gateway");
    for c in 'A'..='Z' {
        if let Some(v) = get("Drives", &c.to_string()) {
            s.drives.letters.insert(c.to_string(), v);
        }
    }
    s.drives.auto = ini.get_bool("UEFI", "AutoDrives", true);
    s.files.drop_dir = get("DragDrop", "DefaultPath");
    if let Some(p) = get("AddPackage", "Path") {
        s.files.package_dir = p;
    }
    match get("Print", "Mode")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        None | Some("dialog") => {}
        Some("file" | "fileonly" | "none") => s.print.mode = PrintMode::File,
        Some("direct" | "default") => s.print.mode = PrintMode::Direct,
        Some(_) => {
            let v = get("Print", "Mode").unwrap();
            s.print.mode = PrintMode::Direct;
            s.print.printer = Some(v.strip_prefix("printer:").unwrap_or(&v).to_string());
        }
    }
    if let Some(p) = get("Print", "Paper") {
        s.print.paper = p;
    }
    s.print.spool_dir = get("Print", "SpoolDir");
    s.help.tutorial = get("Tutorial", "TutorialCmdLine");
    s.uefi.screen = get("UEFI", "Screen");
    if get("UEFI", "Input").is_some_and(|v| v.eq_ignore_ascii_case("firmware")) {
        s.uefi.input = InputPolicy::Firmware;
    }
    s.uefi.ps2 = match get("UEFI", "PS2")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("force" | "on") => Ps2::Force,
        Some("off") => Ps2::Off,
        _ => Ps2::Auto,
    };
    if let Some(v) = int("UEFI", "MouseSpeed") {
        s.uefi.mouse_speed = v.clamp(10, 1000) as u32;
    }
    if let Some(v) = int("UEFI", "RtcOffset") {
        s.uefi.rtc_offset_minutes = v;
    }
    s.uefi.on_exit = match get("UEFI", "OnExit")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("reboot" | "restart") => OnExit::Reboot,
        Some("firmware" | "return" | "exit") => OnExit::Firmware,
        _ => OnExit::Shutdown,
    };
    s
}

/// `name` in `dir`, any letter case (FAT and DOS names).
fn find_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name))
        .map(|e| e.path())
}

/// What [`load`] found.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    /// config.toml (it may not exist when nothing was there)
    pub path: PathBuf,
    pub warnings: Vec<String>,
    /// converted from GVWIN.INI just now
    pub migrated: bool,
    /// there is no settings file (the defaults are used)
    pub missing: bool,
}

/// The settings of the GVWin directory `dir`: config.toml; else GVWIN.INI, converted into a
/// new config.toml; else the defaults.
pub fn load(dir: &Path) -> Result<Loaded, String> {
    if let Some(path) = find_ci(dir, FILE_NAME) {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (settings, warnings) = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        return Ok(Loaded {
            settings,
            path,
            warnings,
            migrated: false,
            missing: false,
        });
    }
    let path = dir.join(FILE_NAME);
    if let Some(ini_path) = find_ci(dir, LEGACY_FILE_NAME) {
        let ini = Ini::load(&ini_path).map_err(|e| format!("{}: {e}", ini_path.display()))?;
        let settings = from_ini(&ini);
        let mut warnings = Vec::new();
        match std::fs::write(&path, render(&settings)) {
            Ok(()) => warnings.push(format!(
                "{} converted into {}",
                ini_path.display(),
                path.display()
            )),
            Err(e) => warnings.push(format!(
                "{}: {e} (using {} as it is)",
                path.display(),
                ini_path.display()
            )),
        }
        return Ok(Loaded {
            settings,
            path,
            warnings,
            migrated: true,
            missing: false,
        });
    }
    Ok(Loaded {
        settings: Settings::default(),
        path,
        warnings: Vec::new(),
        migrated: false,
        missing: true,
    })
}

/// The virtual disk the settings of `dir` name, if it exists (whether `dir` holds an
/// installation). Reads config.toml or GVWIN.INI without converting anything.
pub fn installed_disk(dir: &Path) -> Option<PathBuf> {
    let disk = if let Some(p) = find_ci(dir, FILE_NAME) {
        parse(&std::fs::read_to_string(p).ok()?)
            .ok()?
            .0
            .machine
            .disk
    } else {
        from_ini(&Ini::load(&find_ci(dir, LEGACY_FILE_NAME)?).ok()?)
            .machine
            .disk
    };
    let p = Path::new(&disk);
    if p.is_absolute() && p.is_file() {
        return Some(p.to_path_buf());
    }
    find_ci(dir, disk.rsplit(['\\', '/']).next().unwrap_or(&disk)).filter(|p| p.is_file())
}

/// Set `section.key` in the settings from a command-line style `value` (TOML syntax, or a bare
/// string); an empty value removes the key (its default applies).
pub fn set(s: &Settings, path: &str, value: &str) -> Result<Settings, String> {
    let (section, key) = path
        .split_once('.')
        .ok_or_else(|| format!("{path}: not section.key"))?;
    let mut t = toml::Table::try_from(s).map_err(|e| e.to_string())?;
    let sec = t
        .entry(section.to_string())
        .or_insert_with(|| toml::Value::Table(Default::default()));
    let sec = sec
        .as_table_mut()
        .ok_or_else(|| format!("{section} is not a section"))?;
    if value.trim().is_empty() {
        sec.remove(key);
    } else {
        let v = format!("v = {value}")
            .parse::<toml::Table>()
            .ok()
            .and_then(|mut t| t.remove("v"))
            .unwrap_or_else(|| toml::Value::String(value.to_string()));
        sec.insert(key.to_string(), v);
    }
    let text = toml::to_string(&t).map_err(|e| e.to_string())?;
    let (out, warnings) = parse(&text)?;
    if let Some(w) = warnings.first() {
        return Err(w.clone());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_render_and_parse_back() {
        let d = Settings::default();
        let text = render(&d);
        assert!(text.contains("1 MB = 2048 pages"));
        let (back, warnings) = parse(&text).unwrap();
        assert_eq!(back, d);
        assert!(warnings.is_empty(), "{warnings:?}");
        // an empty file is the defaults
        assert_eq!(parse("").unwrap().0, d);
    }

    #[test]
    fn values_errors_and_warnings() {
        let (s, w) = parse("[display]\nscale = \"auto\"\nwidth = 1920\nheight = 1080\n[network]\ntype = \"ethernet\"\n[drives]\nc = \"/home/me\"\nD = \"FS1:\\\\DOCS\"\n[mystery]\nx = 1\n[print]\npaper = \"A4\"\nfoo = 2\n").unwrap();
        assert_eq!(s.display.scale, Scale::Auto);
        assert_eq!(
            (s.display.width, s.display.height),
            (Some(1920), Some(1080))
        );
        assert_eq!(s.network.kind, NetworkType::Ethernet);
        assert_eq!(
            s.drives.mapped(),
            vec![
                ('C', "/home/me".to_string()),
                ('D', "FS1:\\DOCS".to_string())
            ]
        );
        assert_eq!(
            w,
            vec![
                "unknown section [mystery]".to_string(),
                "unknown key print.foo".to_string()
            ]
        );
        // a round trip keeps everything
        assert_eq!(parse(&render(&s)).unwrap().0, s);
        let e = parse("[machine]\nmemory_mb = \"lots\"\n").unwrap_err();
        assert!(e.contains("line 2"), "{e}");
        assert!(parse("[network]\ntype = \"pcap\"\n").is_err());
        assert!(parse("[machine]\nmemory_mb = 32\n").is_err());
        assert!(parse("[machine]\nmemory_mb = 31\n").is_ok());
        assert!(parse("[machine]\nvirtual_memory_mb = 24\n").is_err());
        assert!(parse("[display]\nscale = 0\n").is_err());
        assert_eq!(
            Network {
                nethub: "10.0.2.2:4000".into(),
                ..Default::default()
            }
            .nethub_address()
            .unwrap(),
            ("10.0.2.2".into(), 4000)
        );
    }

    #[test]
    fn ini_conversion() {
        let ini = Ini::parse(
            "[GVWin]\r\nnRealPages=32768\r\nnVirtualPages=131072\r\n[Disk]\r\nDiskPath=C:\\gvwin001.dsk\r\n[Window]\r\nWidth=1800\r\nHeight=1130\r\nFullScreen=TRUE\r\nTitleBar=FALSE\r\n[Display]\r\nMode=0\r\nScale=2\r\n\
             [Network]\r\nNetwork_Type=NDIS\r\nNetHubHost=10.0.2.2\r\nNetHubPort=4000\r\n[Drives]\r\nA=\r\nC=/home/me\r\n[Print]\r\nMode=printer:Office\r\nPaper=A4\r\n[UEFI]\r\nIPAddress=10.1.2.3\r\nSubnetMask=255.255.0.0\r\nOnExit=Firmware\r\n[AutoRun]\r\nCommandLineHlp=GVWHELP.EXE\r\n[PCPC]\r\nWORKSPLS=0FC\r\n",
        );
        let s = from_ini(&ini);
        assert_eq!(s.machine.disk, "gvwin001.dsk");
        assert_eq!((s.machine.memory_mb, s.machine.virtual_memory_mb), (16, 64));
        assert_eq!(
            (
                s.display.width,
                s.display.height,
                s.display.color,
                s.display.scale
            ),
            (Some(1800), Some(1130), false, Scale::Fixed(2))
        );
        assert!(s.window.fullscreen);
        assert_eq!(s.network.kind, NetworkType::Ethernet);
        assert_eq!(s.network.nethub, "10.0.2.2:4000");
        assert_eq!(s.network.address.as_deref(), Some("10.1.2.3/16"));
        assert_eq!(s.drives.mapped(), vec![('C', "/home/me".to_string())]);
        assert_eq!(
            (
                s.print.mode,
                s.print.printer.as_deref(),
                s.print.paper.as_str()
            ),
            (PrintMode::Direct, Some("Office"), "A4")
        );
        assert_eq!(s.uefi.on_exit, OnExit::Firmware);
        assert_eq!(parse(&render(&s)).unwrap().0, s);
    }

    #[test]
    fn load_converts_ini_once() {
        let dir = std::env::temp_dir().join(format!("gvwin-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir).unwrap().missing);
        std::fs::write(
            dir.join("GVWIN.INI"),
            "[Display]\r\nMode=0\r\n[Disk]\r\nDiskPath=X.DSK\r\n",
        )
        .unwrap();
        assert!(installed_disk(&dir).is_none());
        std::fs::write(dir.join("X.DSK"), b"d").unwrap();
        assert_eq!(installed_disk(&dir), Some(dir.join("X.DSK")));
        let l = load(&dir).unwrap();
        assert!(l.migrated && !l.settings.display.color);
        assert!(dir.join(FILE_NAME).is_file());
        let l = load(&dir).unwrap();
        assert!(!l.migrated && !l.settings.display.color);
        // command-line style changes
        let s = set(&l.settings, "network.type", "nethub").unwrap();
        assert_eq!(s.network.kind, NetworkType::NetHub);
        let s = set(&s, "display.width", "1280").unwrap();
        assert_eq!(s.display.width, Some(1280));
        let s = set(&s, "display.width", "").unwrap();
        assert_eq!(s.display.width, None);
        assert!(set(&s, "display.nonsense", "1").is_err());
        assert!(set(&s, "network.type", "carrier-pigeon").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
