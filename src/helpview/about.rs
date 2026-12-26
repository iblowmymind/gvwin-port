//! The About box: GlobalView's Help menu > About GV Win (GVWHELP command 8, which showed the
//! "GuamAboutBox" dialog). It names this port, its version and platform and the workstation's
//! configuration, with Xerox's notices, drawn with the Xerox fonts over the workspace.
use super::{font_dirs, Canvas, FontSet, Style};
use crate::frontend::config::Config;
use crate::frontend::settings::{self, NetworkType};
use std::path::Path;

/// What the box says about this installation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AboutInfo {
    /// e.g. "macOS (aarch64)" or "Bare metal (x86-64 UEFI)"
    pub platform: String,
    pub memory_mb: u32,
    pub virtual_memory_mb: u32,
    pub workspace: (usize, usize),
    pub color: bool,
    pub network: String,
    pub directory: String,
}

/// The host operating system, as the box names it.
pub fn host_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        "linux" => "Linux",
        "uefi" => "Bare metal (UEFI)",
        other => other,
    };
    format!("{os} ({})", std::env::consts::ARCH)
}

impl AboutInfo {
    pub fn from_config(cfg: &Config, platform: &str) -> AboutInfo {
        let n = &cfg.settings.network;
        let network = match n.kind {
            NetworkType::None => "none".to_string(),
            NetworkType::NetHub => format!("NetHub at {}", n.nethub),
            NetworkType::Ethernet => match settings::nonempty(&n.device) {
                Some(d) => format!("XNS on Ethernet ({d})"),
                None => "XNS on Ethernet".to_string(),
            },
        };
        AboutInfo {
            platform: platform.to_string(),
            memory_mb: cfg.real_pages / settings::PAGES_PER_MB,
            virtual_memory_mb: cfg.virtual_pages / settings::PAGES_PER_MB,
            workspace: (cfg.width, cfg.height),
            color: cfg.color,
            network,
            directory: cfg.gvwin_dir.display().to_string(),
        }
    }
}

/// The GlobalView icon (the original bitmap, packaging/icon-source.png): 32x32 0x00RRGGBB with
/// an alpha byte in the top byte.
fn icon() -> Option<(usize, usize, Vec<u32>)> {
    decode_png(include_bytes!("../../packaging/icon-source.png"))
}

/// An 8-bit RGB / RGBA, non-interlaced PNG: (width, height, 0xAARRGGBB pixels).
fn decode_png(data: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    if data.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let (mut w, mut h, mut channels) = (0usize, 0usize, 0usize);
    let mut idat = Vec::new();
    let mut i = 8;
    while i + 8 <= data.len() {
        let len = u32::from_be_bytes(data[i..i + 4].try_into().ok()?) as usize;
        let kind = &data[i + 4..i + 8];
        let body = data.get(i + 8..i + 8 + len)?;
        match kind {
            b"IHDR" => {
                w = u32::from_be_bytes(body[0..4].try_into().ok()?) as usize;
                h = u32::from_be_bytes(body[4..8].try_into().ok()?) as usize;
                channels = match (body[8], body[9], body[12]) {
                    (8, 2, 0) => 3,
                    (8, 6, 0) => 4,
                    _ => return None,
                };
            }
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        i += 12 + len;
    }
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let stride = w * channels;
    let mut out = vec![0u8; stride * h];
    for y in 0..h {
        let line = raw.get(y * (stride + 1)..(y + 1) * (stride + 1))?;
        let (filter, src) = (line[0], &line[1..]);
        for x in 0..stride {
            let a = if x >= channels {
                out[y * stride + x - channels] as i32
            } else {
                0
            };
            let b = if y > 0 {
                out[(y - 1) * stride + x] as i32
            } else {
                0
            };
            let c = if x >= channels && y > 0 {
                out[(y - 1) * stride + x - channels] as i32
            } else {
                0
            };
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => (a + b) / 2,
                4 => {
                    let p = a + b - c;
                    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return None,
            };
            out[y * stride + x] = (src[x] as i32 + pred) as u8;
        }
    }
    let px = out
        .chunks_exact(channels)
        .map(|p| {
            let alpha = if channels == 4 { p[3] } else { 255 };
            (alpha as u32) << 24 | (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32
        })
        .collect();
    Some((w, h, px))
}

const WIDTH: i32 = 600;
const CAPTION: i32 = 26;
const PAD: i32 = 20;
const ICON: i32 = 64;
const BUTTON: (i32, i32) = (88, 28);
const NAVY: u32 = 0x000080;
const FACE: u32 = 0xe8e8e8;

/// One line of the box: its style and text, and the space above it.
struct Line {
    style: Style,
    text: String,
    gap: i32,
}

pub struct About {
    fonts: FontSet,
    icon: Option<(usize, usize, Vec<u32>)>,
    lines: Vec<Line>,
    height: i32,
    canvas: Option<Canvas>,
    /// the OK button is pressed (the mouse is down on it)
    pressed: bool,
}

/// `text` broken into lines no wider than `width` pixels.
fn wrap(fonts: &mut FontSet, style: &Style, text: &str, width: f32) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let candidate = if line.is_empty() {
            word.to_string()
        } else {
            format!("{line} {word}")
        };
        if !line.is_empty() && fonts.text_width(style, &candidate) > width {
            out.push(std::mem::replace(&mut line, word.to_string()));
        } else {
            line = candidate;
        }
    }
    out.push(line);
    out
}

impl About {
    /// The box for `info`, with the Xerox fonts found near `near` (the GVWin directory).
    pub fn open(info: &AboutInfo, near: &Path) -> Result<About, String> {
        let mut fonts = FontSet::load(&font_dirs(near))?;
        let text_x = PAD + ICON + PAD;
        let wide = (WIDTH - text_x - PAD) as f32;
        let full = (WIDTH - 2 * PAD) as f32;
        let body = Style::default();
        let bold = Style {
            bold: true,
            ..Style::default()
        };
        let small = Style {
            px: 11.5,
            color: 0x404040,
            ..Style::default()
        };
        let mut lines = vec![
            Line {
                style: Style {
                    bold: true,
                    px: 24.0,
                    ..Style::default()
                },
                text: "GlobalView for Windows".into(),
                gap: 0,
            },
            Line {
                style: body.clone(),
                text: format!(
                    "{}, {}",
                    // a nightly names its commit (scripts/release-version.sh)
                    option_env!("GVWIN_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),
                    info.platform
                ),
                gap: 6,
            },
        ];
        for (i, l) in wrap(
            &mut fonts,
            &body,
            "Reimplementation of Xerox GlobalView for Windows on modern platforms (github.com/iblowmymind/gvwin-port)",
            wide,
        )
        .into_iter()
        .enumerate()
        {
            lines.push(Line { style: body.clone(), text: l, gap: if i == 0 { 10 } else { 0 } });
        }
        lines.push(Line {
            style: bold,
            text: "This workstation".into(),
            gap: 14,
        });
        let memory = format!(
            "Memory: {} MB real, {} MB virtual",
            info.memory_mb, info.virtual_memory_mb
        );
        let workspace = format!(
            "Display: {} x {}, {}",
            info.workspace.0,
            info.workspace.1,
            if info.color {
                "256 colors"
            } else {
                "monochrome"
            }
        );
        let network = format!("Network: {}", info.network);
        let directory = format!("Directory: {}", info.directory);
        for t in [memory, workspace, network, directory] {
            for (i, l) in wrap(&mut fonts, &body, &t, wide).into_iter().enumerate() {
                lines.push(Line {
                    style: body.clone(),
                    text: if i == 0 { l } else { format!("    {l}") },
                    gap: 2,
                });
            }
        }
        for (i, l) in wrap(
            &mut fonts,
            &small,
            "gvwin-port is licensed under the MIT license. Xerox GlobalView for Windows is proprietary software, (c) Xerox Corporation and XSoft. Xerox, XSoft and GlobalView are trademarks of Xerox Corporation. This project is not affiliated with or endorsed by Xerox.",
            full,
        )
        .into_iter()
        .enumerate()
        {
            lines.push(Line { style: small.clone(), text: l, gap: if i == 0 { 18 } else { 0 } });
        }
        let text_h: i32 = lines
            .iter()
            .map(|l| {
                let (asc, desc) = fonts.line_metrics(&l.style);
                l.gap + (asc + desc).ceil() as i32
            })
            .sum();
        let height = CAPTION + PAD + text_h.max(ICON) + PAD + BUTTON.1 + PAD;
        Ok(About {
            fonts,
            icon: icon(),
            lines,
            height,
            canvas: None,
            pressed: false,
        })
    }

    /// The box's rectangle in a viewport.
    fn rect(&self, (vw, vh): (usize, usize)) -> (i32, i32, i32, i32) {
        let w = WIDTH.min(vw as i32 - 8).max(1);
        let h = self.height.min(vh as i32 - 8).max(1);
        ((vw as i32 - w) / 2, (vh as i32 - h) / 2, w, h)
    }

    fn button(&self, w: i32, h: i32) -> (i32, i32, i32, i32) {
        (w - PAD - BUTTON.0, h - PAD - BUTTON.1, BUTTON.0, BUTTON.1)
    }

    fn render(&mut self, w: i32, h: i32) -> Canvas {
        let mut c = Canvas::new(w as usize, h as usize, FACE);
        c.fill(0, 0, w, CAPTION, NAVY);
        let caption = Style {
            bold: true,
            color: 0xffffff,
            ..Style::default()
        };
        self.fonts
            .draw(&mut c, &caption, 8.0, 18.0, "About GlobalView for Windows");
        // the icon, every pixel doubled, blended on its transparent edges
        if let Some((iw, ih, px)) = &self.icon {
            let scale = (ICON as usize / (*iw).max(1)).max(1);
            for y in 0..*ih {
                for x in 0..*iw {
                    let p = px[y * iw + x];
                    let a = (p >> 24) as u8;
                    for dy in 0..scale {
                        for dx in 0..scale {
                            c.blend(
                                PAD + (x * scale + dx) as i32,
                                CAPTION + PAD + (y * scale + dy) as i32,
                                p & 0xffffff,
                                a,
                            );
                        }
                    }
                }
            }
        }
        let mut y = CAPTION + PAD;
        let text_x = PAD + ICON + PAD;
        for (i, l) in self.lines.iter().enumerate() {
            let (asc, desc) = self.fonts.line_metrics(&l.style);
            y += l.gap;
            // the notices at the bottom span the whole width
            let x = if l.style.px < 12.0 { PAD } else { text_x };
            let _ = i;
            self.fonts
                .draw(&mut c, &l.style, x as f32, y as f32 + asc, &l.text);
            y += (asc + desc).ceil() as i32;
        }
        let (bx, by, bw, bh) = self.button(w, h);
        c.fill(bx - 2, by - 2, bw + 4, bh + 4, 0x000000);
        c.fill(
            bx,
            by,
            bw,
            bh,
            if self.pressed { 0xc0c0c0 } else { 0xf4f4f4 },
        );
        c.frame(bx + 2, by + 2, bw - 4, bh - 4, 0x808080);
        let ok = Style {
            bold: true,
            ..Style::default()
        };
        let tw = self.fonts.text_width(&ok, "OK");
        self.fonts.draw(
            &mut c,
            &ok,
            bx as f32 + (bw as f32 - tw) / 2.0,
            (by + bh / 2 + 5) as f32,
            "OK",
        );
        c.frame(0, 0, w, h, 0x000000);
        c
    }

    /// Draw the box over a frame of `viewport` pixels (rows of `stride`).
    pub fn draw_over(&mut self, frame: &mut [u32], stride: usize, viewport: (usize, usize)) {
        let (x, y, w, h) = self.rect(viewport);
        if self
            .canvas
            .as_ref()
            .is_none_or(|c| (c.width, c.height) != (w as usize, h as usize))
        {
            self.canvas = Some(self.render(w, h));
        }
        let c = self.canvas.as_ref().unwrap();
        // a shadow, then the box
        for row in 0..h.min(viewport.1 as i32 - y - 4) {
            let at = (y + 4 + row) as usize * stride + (x + 4) as usize;
            for px in &mut frame[at..at + (w as usize).min(viewport.0 - (x + 4) as usize)] {
                *px = (*px >> 1) & 0x7f7f7f;
            }
        }
        for row in 0..h as usize {
            let at = (y as usize + row) * stride + x as usize;
            frame[at..at + w as usize]
                .copy_from_slice(&c.pixels[row * w as usize..(row + 1) * w as usize]);
        }
    }

    /// The mouse over the box; true when OK was clicked (the box closes).
    pub fn mouse(&mut self, viewport: (usize, usize), point: (f32, f32), down: bool) -> bool {
        let (x, y, w, h) = self.rect(viewport);
        let (bx, by, bw, bh) = self.button(w, h);
        let (px, py) = (point.0 as i32 - x, point.1 as i32 - y);
        let over = px >= bx && px < bx + bw && py >= by && py < by + bh;
        let was = self.pressed;
        self.pressed = down && over;
        if was != self.pressed {
            self.canvas = None;
        }
        // released over the button
        was && !down && over
    }

    /// A key: Enter, Space and Escape close the box.
    pub fn key(&mut self, key: super::viewer::Key) -> bool {
        use super::viewer::Key;
        matches!(key, Key::Enter | Key::Space | Key::Escape)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_decodes() {
        let (w, h, px) = icon().unwrap();
        assert_eq!((w, h), (32, 32));
        assert_eq!(px.len(), 32 * 32);
        // not all transparent, not all one colour
        assert!(px.iter().any(|&p| p >> 24 == 0xff));
        assert!(px.iter().collect::<std::collections::HashSet<_>>().len() > 4);
    }

    #[test]
    fn wrapped_text_fits() {
        let dirs = [std::path::PathBuf::from("FONTS")];
        // without the Xerox fonts there is nothing to measure with; the wrapping is tested
        // where they are installed (GVWIN_FONTS)
        if let Ok(mut f) = FontSet::load(
            &std::env::var_os("GVWIN_FONTS")
                .map(|d| vec![d.into()])
                .unwrap_or(dirs.to_vec()),
        ) {
            let s = Style::default();
            for l in wrap(
                &mut f,
                &s,
                "one two three four five six seven eight nine ten",
                80.0,
            ) {
                assert!(f.text_width(&s, &l) <= 80.0 || !l.contains(' '));
            }
        }
    }
}
