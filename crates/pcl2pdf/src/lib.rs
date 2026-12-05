//! PCL to PDF for GVWin's LaserJet desktop printing ("LP LJ2 / LJ4 Printing").
//!
//! GVWin renders documents with the Xerox fonts itself and sends the printer a PCL stream:
//! downloaded bitmap soft fonts, characters, raster graphics and rectangle fills. This crate
//! interprets that stream like a LaserJet would, renders every page into a 1-bit bitmap at the
//! device resolution (300 dpi for the LJ II path, 600 dpi when the job selects it) and wraps the
//! pages into a PDF (one Flate-compressed image per page), so the host can print it through its
//! normal printing service.
//!
//! Supported: ESC E, page size/orientation/copies, units of measure, cursor positioning (dots,
//! decipoints, rows/columns, relative moves), CR/LF/FF/BS/HT/SP, HMI/VMI, line termination,
//! raster graphics (resolution, start/end, width/height, compression 0/1/2/3, Y offset), soft
//! font headers and bitmap characters (LaserJet format 4, classes 1 and 2), font IDs, primary
//! and secondary font selection by ID, shift in/out, rectangle area fills (solid, white, shading,
//! the cross-hatch patterns), push/pop cursor, and PJL / UEL sequences (skipped).

mod pdf;
mod raster;

use std::collections::HashMap;

pub use pdf::pages_to_pdf;

/// A rendered page: 1 bit per pixel, MSB first, 1 = black, rows padded to bytes.
#[derive(Clone, Debug)]
pub struct Page {
    pub width: usize,
    pub height: usize,
    pub dpi: u32,
    pub bits: Vec<u8>,
}

impl Page {
    fn new(width: usize, height: usize, dpi: u32) -> Page {
        Page { width, height, dpi, bits: vec![0; width.div_ceil(8) * height] }
    }
    fn stride(&self) -> usize {
        self.width.div_ceil(8)
    }
    #[inline]
    fn set(&mut self, x: i64, y: i64, black: bool) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let i = y as usize * self.stride() + x as usize / 8;
        let m = 0x80u8 >> (x as usize % 8);
        if black {
            self.bits[i] |= m;
        } else {
            self.bits[i] &= !m;
        }
    }
    pub fn is_blank(&self) -> bool {
        self.bits.iter().all(|&b| b == 0)
    }
}

/// Convert a PCL job to PDF bytes (the printer's default paper: Letter).
pub fn convert(pcl: &[u8]) -> Vec<u8> {
    convert_on(pcl, PAPER_LETTER)
}

/// Convert a PCL job to PDF bytes on a printer whose default paper (its front-panel setting,
/// what ESC E selects when the job sends no page size) has the PCL paper code `paper`.
pub fn convert_on(pcl: &[u8], paper: i64) -> Vec<u8> {
    let pages = render_on(pcl, paper);
    pages_to_pdf(&pages)
}

/// Render a PCL job into pages (default paper Letter).
pub fn render(pcl: &[u8]) -> Vec<Page> {
    render_on(pcl, PAPER_LETTER)
}

/// Render a PCL job into pages on a printer with default paper `paper` (PCL paper code).
pub fn render_on(pcl: &[u8], paper: i64) -> Vec<Page> {
    let mut p = Printer::new();
    p.default_paper = paper;
    p.reset();
    p.run(pcl);
    p.finish()
}

/// PCL paper codes (ESC & l # A).
pub const PAPER_LETTER: i64 = 2;
pub const PAPER_LEGAL: i64 = 3;
pub const PAPER_A4: i64 = 26;

/// A paper name (Letter, Legal, A4, A5, A3, Executive) as its PCL paper code.
pub fn paper_code(name: &str) -> Option<i64> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "letter" => PAPER_LETTER,
        "legal" => PAPER_LEGAL,
        "a4" => PAPER_A4,
        "a5" => 25,
        "a3" => 27,
        "executive" => 1,
        _ => return None,
    })
}

#[derive(Clone, Debug, Default)]
struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    /// advance in PCL dots (quarter-dot precision, stored in quarter dots)
    delta_q: i32,
    bits: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
struct SoftFont {
    /// font spacing: proportional when true
    proportional: bool,
    /// default advance (pitch) in quarter dots
    pitch_q: i32,
    /// glyph resolution (300 or 600)
    dpi: u32,
    glyphs: HashMap<u16, Glyph>,
}

/// Internal coordinates are kept in 1/7200 inch ("PCL internal units") so that dots,
/// decipoints and rows map exactly at any resolution.
const IU: i64 = 7200;

struct Printer {
    pages: Vec<Page>,
    page: Option<Page>,
    dpi: u32,
    // page geometry (internal units)
    page_w: i64,
    page_h: i64,
    landscape: bool,
    left_offset: i64,
    top_margin: i64,
    // cursor (internal units, relative to the logical page)
    x: i64,
    y: i64,
    stack: Vec<(i64, i64)>,
    units: i64, // PCL units per inch
    hmi: i64,
    vmi: i64,
    line_term: u32,
    // raster
    raster: raster::RasterState,
    // fonts
    fonts: HashMap<u16, SoftFont>,
    font_id: u16,
    char_code: u16,
    primary: Option<u16>,
    secondary: Option<u16>,
    shifted: bool,
    // rectangles
    rect_w: i64,
    rect_h: i64,
    pattern_id: i64,
    copies: u32,
    /// the paper ESC E selects (the printer's front-panel default)
    default_paper: i64,
    /// the current paper (PCL paper code)
    paper: i64,
}

impl Printer {
    fn new() -> Printer {
        let mut p = Printer {
            pages: Vec::new(),
            page: None,
            dpi: 300,
            page_w: 0,
            page_h: 0,
            landscape: false,
            left_offset: 0,
            top_margin: 0,
            x: 0,
            y: 0,
            stack: Vec::new(),
            units: 300,
            hmi: IU / 10,
            vmi: IU / 6,
            line_term: 0,
            raster: raster::RasterState::default(),
            fonts: HashMap::new(),
            font_id: 0,
            char_code: 0,
            primary: None,
            secondary: None,
            shifted: false,
            rect_w: 0,
            rect_h: 0,
            pattern_id: 0,
            copies: 1,
            default_paper: PAPER_LETTER,
            paper: PAPER_LETTER,
        };
        p.reset();
        p
    }

    fn reset(&mut self) {
        self.eject(false);
        self.set_paper(self.default_paper);
        self.landscape = false;
        self.units = 300;
        self.hmi = IU / 10;
        self.vmi = IU / 6;
        self.line_term = 0;
        self.raster = raster::RasterState::default();
        self.stack.clear();
        self.copies = 1;
        self.home();
    }

    fn set_paper(&mut self, code: i64) {
        self.paper = code;
        // (width, height) in 1/300 inch, LaserJet paper codes
        let (w, h) = match code {
            1 => (2175, 3150),  // executive
            3 => (2550, 4200),  // legal
            26 => (2480, 3508), // A4
            25 => (1748, 2480), // A5
            27 => (3508, 4961), // A3
            80 => (1162, 2250), // monarch envelope
            81 => (1237, 2850), // COM-10
            90 => (1299, 2598), // DL
            91 => (1913, 2704), // C5
            _ => (2550, 3300),  // letter
        };
        self.page_w = w * IU / 300;
        self.page_h = h * IU / 300;
        self.update_offsets();
    }

    fn update_offsets(&mut self) {
        // LaserJet logical page: 75 dots from the left edge in portrait, 60 in landscape; on A4
        // (and the other ISO sizes) 71 and 59
        let iso = matches!(self.paper, 25..=27 | 90 | 91);
        let (portrait, landscape) = if iso { (71, 59) } else { (75, 60) };
        self.left_offset = if self.landscape { landscape * IU / 300 } else { portrait * IU / 300 };
        self.top_margin = IU / 2;
    }

    fn home(&mut self) {
        self.x = 0;
        // first text line: top margin plus 3/4 of a line (cap height approximation)
        self.y = self.top_margin + self.vmi * 3 / 4;
    }

    fn page(&mut self) -> &mut Page {
        if self.page.is_none() {
            let (w, h) = if self.landscape { (self.page_h, self.page_w) } else { (self.page_w, self.page_h) };
            let dpi = self.dpi as i64;
            self.page = Some(Page::new((w * dpi / IU) as usize, (h * dpi / IU) as usize, self.dpi));
        }
        self.page.as_mut().unwrap()
    }

    fn eject(&mut self, force: bool) {
        if let Some(pg) = self.page.take() {
            if force || !pg.is_blank() {
                for _ in 0..self.copies.max(1) {
                    self.pages.push(pg.clone());
                }
            }
        } else if force {
            let pg = self.page().clone();
            self.page = None;
            self.pages.push(pg);
        }
    }

    fn finish(mut self) -> Vec<Page> {
        self.eject(false);
        self.pages
    }

    /// Device pixel for internal coordinates on the logical page.
    fn dev(&self, x: i64, y: i64) -> (i64, i64) {
        let dpi = self.dpi as i64;
        ((x + self.left_offset) * dpi / IU, y * dpi / IU)
    }

    fn run(&mut self, d: &[u8]) {
        let mut i = 0;
        while i < d.len() {
            let c = d[i];
            i += 1;
            match c {
                0x1b => i = self.escape(d, i),
                b'\r' => {
                    self.x = 0;
                    if self.line_term & 1 != 0 {
                        self.y += self.vmi;
                    }
                }
                b'\n' => {
                    self.y += self.vmi;
                    if self.line_term & 2 != 0 {
                        self.x = 0;
                    }
                }
                0x0c => {
                    self.eject(true);
                    self.home();
                    if self.line_term & 2 != 0 {
                        self.x = 0;
                    }
                }
                0x08 => self.x = (self.x - self.hmi).max(0),
                b'\t' => {
                    let tab = self.hmi * 8;
                    if tab > 0 {
                        self.x = (self.x / tab + 1) * tab;
                    }
                }
                0x0e => self.shifted = true,
                0x0f => self.shifted = false,
                _ => self.print_char(c as u16),
            }
        }
    }

    fn current_font(&self) -> Option<&SoftFont> {
        let id = if self.shifted { self.secondary } else { self.primary }?;
        self.fonts.get(&id)
    }

    fn print_char(&mut self, code: u16) {
        let Some(font) = self.current_font() else {
            // no downloaded font selected: advance only (internal printer fonts are not drawn)
            self.x += self.hmi;
            return;
        };
        let fdpi = font.dpi.max(1) as i64;
        let glyph = font.glyphs.get(&code).cloned();
        let pitch = font.pitch_q;
        let proportional = font.proportional;
        match glyph {
            Some(g) => {
                let (px, py) = self.dev(self.x, self.y);
                let scale = self.dpi as i64; // device pixels per inch
                let sx = |v: i64| v * scale / fdpi;
                let page = self.page();
                for row in 0..g.height {
                    let stride = g.width.div_ceil(8);
                    for col in 0..g.width {
                        if g.bits[row * stride + col / 8] & (0x80 >> (col % 8)) != 0 {
                            // scale glyph pixels to device pixels (fonts match the device dpi
                            // in practice; this keeps 300 dpi fonts right on a 600 dpi page)
                            let x0 = px + sx(g.left as i64 + col as i64);
                            let y0 = py + sx(row as i64 - g.top as i64);
                            let x1 = px + sx(g.left as i64 + col as i64 + 1);
                            let y1 = py + sx(row as i64 + 1 - g.top as i64);
                            for yy in y0..y1.max(y0 + 1) {
                                for xx in x0..x1.max(x0 + 1) {
                                    page.set(xx, yy, true);
                                }
                            }
                        }
                    }
                }
                let adv_q = if proportional || pitch == 0 { g.delta_q } else { pitch };
                self.x += adv_q as i64 * IU / (4 * fdpi);
            }
            None => {
                let adv_q = if pitch != 0 { pitch } else { 0 };
                self.x += if adv_q != 0 { adv_q as i64 * IU / (4 * fdpi) } else { self.hmi };
            }
        }
    }

    /// Parse an escape sequence starting after ESC at `i`; returns the new position.
    fn escape(&mut self, d: &[u8], mut i: usize) -> usize {
        let Some(&c) = d.get(i) else { return i };
        i += 1;
        if !(33..=47).contains(&c) {
            // two-character sequences
            match c {
                b'E' => self.reset(),
                b'9' => {}
                b'=' => self.y += self.vmi / 2,
                b'Y' | b'Z' => {}
                _ => {}
            }
            return i;
        }
        // UEL: ESC %-12345X, then PJL lines until the next ESC
        if c == b'%' && d[i..].starts_with(b"-12345X") {
            i += 7;
            while i < d.len() && d[i] != 0x1b {
                i += 1;
            }
            return i;
        }
        let group = if c == b'(' || c == b')' || c == b'%' || c == b'&' || c == b'*' {
            match d.get(i) {
                Some(&g) if (96..=126).contains(&g) => {
                    i += 1;
                    g
                }
                _ => 0,
            }
        } else {
            0
        };
        loop {
            // value: optional sign, digits, optional fraction
            let start = i;
            let mut sign = 0i8;
            if let Some(&s) = d.get(i) {
                if s == b'+' {
                    sign = 1;
                    i += 1;
                } else if s == b'-' {
                    sign = -1;
                    i += 1;
                }
            }
            let mut ip: i64 = 0;
            let mut frac = 0f64;
            let mut fdiv = 1f64;
            let mut seen_dot = false;
            while let Some(&ch) = d.get(i) {
                if ch.is_ascii_digit() {
                    if seen_dot {
                        fdiv *= 10.0;
                        frac += (ch - b'0') as f64 / fdiv;
                    } else {
                        ip = ip.saturating_mul(10).saturating_add((ch - b'0') as i64);
                    }
                    i += 1;
                } else if ch == b'.' && !seen_dot {
                    seen_dot = true;
                    i += 1;
                } else {
                    break;
                }
            }
            let _ = start;
            let Some(&term) = d.get(i) else { return i };
            i += 1;
            let mag = ip as f64 + frac;
            let val = Value { v: if sign < 0 { -mag } else { mag }, signed: sign != 0 };
            let upper = term.to_ascii_uppercase();
            i = self.command(c, group, upper, val, d, i);
            if (64..=94).contains(&term) || !(96..=126).contains(&term) {
                return i;
            }
        }
    }

    fn command(&mut self, c: u8, g: u8, t: u8, val: Value, d: &[u8], i: usize) -> usize {
        let n = val.v as i64;
        let take = |len: i64| -> (Vec<u8>, usize) {
            let len = len.max(0) as usize;
            let end = (i + len).min(d.len());
            (d[i..end].to_vec(), end)
        };
        match (c, g, t) {
            // ---- job / page control
            (b'&', b'l', b'A') => {
                self.eject(false);
                self.set_paper(n);
                self.home();
            }
            (b'&', b'l', b'O') => {
                self.eject(false);
                self.landscape = n & 1 == 1;
                self.update_offsets();
                self.home();
            }
            (b'&', b'l', b'X') => self.copies = n.clamp(1, 999) as u32,
            (b'&', b'l', b'E') => {
                self.top_margin = n.max(0) * self.vmi;
            }
            (b'&', b'l', b'C') => self.vmi = (val.v * IU as f64 / 48.0) as i64,
            (b'&', b'l', b'D') => {
                if n > 0 {
                    self.vmi = IU / n;
                }
            }
            (b'&', b'k', b'H') => self.hmi = (val.v * IU as f64 / 120.0) as i64,
            (b'&', b'k', b'G') => self.line_term = n as u32,
            (b'&', b'u', b'D') => {
                if n > 0 {
                    self.units = n;
                }
            }
            (b'&', b'l', b'H') => {
                // paper source; 0 = eject page
                if n == 0 {
                    self.eject(true);
                    self.home();
                }
            }
            // ---- cursor
            (b'*', b'p', b'X') => self.x = self.mv(self.x, val, IU / self.units),
            (b'*', b'p', b'Y') => self.y = self.mv(self.y, val, IU / self.units),
            (b'&', b'a', b'H') => self.x = self.mvf(self.x, val, IU as f64 / 720.0),
            (b'&', b'a', b'V') => self.y = self.mvf(self.y, val, IU as f64 / 720.0),
            (b'&', b'a', b'C') => self.x = self.mv(self.x, val, self.hmi),
            (b'&', b'a', b'R') => {
                let base = self.top_margin + self.vmi * 3 / 4;
                if val.signed {
                    self.y += (val.v * self.vmi as f64) as i64;
                } else {
                    self.y = base + (val.v * self.vmi as f64) as i64;
                }
            }
            (b'&', b'f', b'S') => {
                if n == 0 {
                    self.stack.push((self.x, self.y));
                } else if let Some((x, y)) = self.stack.pop() {
                    self.x = x;
                    self.y = y;
                }
            }
            // ---- raster graphics
            (b'*', b't', b'R') => {
                if [75, 100, 150, 200, 300, 600].contains(&n) {
                    self.raster.resolution = n as u32;
                    if n == 600 && self.dpi < 600 && self.page.is_none() {
                        self.dpi = 600;
                    }
                }
            }
            (b'*', b'r', b'A') => {
                self.raster.active = true;
                self.raster.left = if n == 1 { self.x } else { 0 };
                self.raster.seed.clear();
            }
            (b'*', b'r', b'B') | (b'*', b'r', b'C') => {
                self.raster.active = false;
                self.raster.seed.clear();
            }
            (b'*', b'r', b'S') => self.raster.width = n.max(0) as usize,
            (b'*', b'r', b'T') => self.raster.height = n.max(0) as usize,
            (b'*', b'b', b'M') => self.raster.compression = n as u8,
            (b'*', b'b', b'Y') => {
                self.y += n * IU / self.raster.resolution as i64;
                self.raster.seed.clear();
            }
            (b'*', b'b', b'W') | (b'*', b'b', b'V') => {
                let (data, end) = take(n);
                let row = self.raster.decode(&data);
                if !self.raster.active {
                    self.raster.active = true;
                    self.raster.left = 0;
                }
                self.plot_row(&row);
                self.y += IU / self.raster.resolution as i64;
                return end;
            }
            // ---- fonts
            (b'*', b'c', b'D') => self.font_id = n as u16,
            (b'*', b'c', b'E') => self.char_code = n as u16,
            (b'*', b'c', b'F') => match n {
                0 => {
                    self.fonts.clear();
                }
                1 => self.fonts.retain(|_, _| false),
                2 => {
                    self.fonts.remove(&self.font_id);
                }
                3 => {
                    if let Some(f) = self.fonts.get_mut(&self.font_id) {
                        f.glyphs.remove(&self.char_code);
                    }
                }
                _ => {}
            },
            (b')', b's', b'W') => {
                let (data, end) = take(n);
                self.font_header(&data);
                return end;
            }
            (b'(', b's', b'W') => {
                let (data, end) = take(n);
                self.char_data(&data);
                return end;
            }
            (b'(', 0, b'X') => self.primary = Some(n as u16),
            (b')', 0, b'X') => self.secondary = Some(n as u16),
            // ---- rectangles
            (b'*', b'c', b'A') => self.rect_w = n * IU / self.units,
            (b'*', b'c', b'B') => self.rect_h = n * IU / self.units,
            (b'*', b'c', b'H') => self.rect_w = (val.v * IU as f64 / 720.0) as i64,
            (b'*', b'c', b'V') => self.rect_h = (val.v * IU as f64 / 720.0) as i64,
            (b'*', b'c', b'G') => self.pattern_id = n,
            (b'*', b'c', b'P') => self.fill_rect(n),
            // everything else (symbol sets, internal font attributes, duplex, ...) is ignored
            _ => {
                if t == b'W' {
                    // unknown binary transfer: skip its data
                    let (_, end) = take(n);
                    return end;
                }
            }
        }
        i
    }

    fn mv(&self, cur: i64, v: Value, unit: i64) -> i64 {
        let d = (v.v * unit as f64) as i64;
        if v.signed {
            cur + d
        } else {
            d
        }
    }
    fn mvf(&self, cur: i64, v: Value, unit: f64) -> i64 {
        let d = (v.v * unit) as i64;
        if v.signed {
            cur + d
        } else {
            d
        }
    }

    fn plot_row(&mut self, row: &[u8]) {
        let res = self.raster.resolution as i64;
        let dpi = self.dpi as i64;
        let (x0, y0) = self.dev(self.raster.left, self.y);
        let scale = dpi / res.max(1);
        let width = if self.raster.width > 0 { self.raster.width.min(row.len() * 8) } else { row.len() * 8 };
        let page = self.page();
        for x in 0..width {
            if row[x / 8] & (0x80 >> (x % 8)) != 0 {
                for sy in 0..scale.max(1) {
                    for sx in 0..scale.max(1) {
                        page.set(x0 + x as i64 * scale + sx, y0 + sy, true);
                    }
                }
            }
        }
    }

    fn fill_rect(&mut self, kind: i64) {
        let (x0, y0) = self.dev(self.x, self.y);
        let dpi = self.dpi as i64;
        let w = self.rect_w * dpi / IU;
        let h = self.rect_h * dpi / IU;
        let pid = self.pattern_id;
        let page = self.page();
        for y in 0..h {
            for x in 0..w {
                let (ax, ay) = (x0 + x, y0 + y);
                let black = match kind {
                    0 => Some(true),
                    1 => Some(false),
                    2 => Some(shade(pid, ax, ay)),
                    3 => Some(hatch(pid, ax, ay, dpi)),
                    _ => None,
                };
                match black {
                    Some(true) => page.set(ax, ay, true),
                    Some(false) if kind == 1 => page.set(ax, ay, false),
                    _ => {}
                }
            }
        }
    }

    fn font_header(&mut self, h: &[u8]) {
        let be16 = |o: usize| -> i32 { if o + 1 < h.len() { ((h[o] as i32) << 8) | h[o + 1] as i32 } else { 0 } };
        let spacing = h.get(13).copied().unwrap_or(0);
        let pitch = be16(16); // quarter dots
        let format = h.get(2).copied().unwrap_or(0);
        // format 20 (resolution specified) carries x/y resolution after the 64-byte header
        let dpi = if format == 20 && h.len() >= 68 { be16(64).max(1) as u32 } else { 300 };
        self.fonts.insert(
            self.font_id,
            SoftFont { proportional: spacing == 1, pitch_q: pitch, dpi, glyphs: HashMap::new() },
        );
    }

    fn char_data(&mut self, d: &[u8]) {
        if d.len() < 2 {
            return;
        }
        let font = self.fonts.entry(self.font_id).or_insert_with(|| SoftFont { dpi: 300, ..Default::default() });
        // continuation blocks append raw data to the last glyph
        if d[1] != 0 {
            if let Some(g) = font.glyphs.get_mut(&self.char_code) {
                g.bits.extend_from_slice(&d[2..]);
            }
            return;
        }
        if d[0] != 4 || d.len() < 16 {
            return;
        }
        let desc = d[2] as usize;
        let class = d[3];
        let s16 = |o: usize| -> i32 { (((d[o] as u16) << 8) | d[o + 1] as u16) as i16 as i32 };
        let u16_ = |o: usize| -> usize { (((d[o] as u16) << 8) | d[o + 1] as u16) as usize };
        let left = s16(6);
        let top = s16(8);
        let width = u16_(10);
        let height = u16_(12);
        let delta_q = s16(14);
        let data = &d[(2 + desc).min(d.len())..];
        let stride = width.div_ceil(8);
        let bits = if class == 2 { decode_compressed_glyph(data, width, height) } else { data.to_vec() };
        let mut bits = bits;
        bits.resize(stride * height, 0);
        font.glyphs.insert(self.char_code, Glyph { left, top, width, height, delta_q, bits });
    }
}

#[derive(Clone, Copy, Debug)]
struct Value {
    v: f64,
    signed: bool,
}

/// Class 2 (compressed) character bitmaps: per row a repeat count, then alternating
/// white/black run lengths until the row is full.
fn decode_compressed_glyph(d: &[u8], width: usize, height: usize) -> Vec<u8> {
    let stride = width.div_ceil(8);
    let mut out = vec![0u8; stride * height];
    let mut i = 0;
    let mut y = 0;
    while y < height && i < d.len() {
        let repeat = d[i] as usize;
        i += 1;
        let mut row = vec![0u8; stride];
        let mut x = 0;
        let mut black = false;
        while x < width && i < d.len() {
            let run = d[i] as usize;
            i += 1;
            if black {
                for xx in x..(x + run).min(width) {
                    row[xx / 8] |= 0x80 >> (xx % 8);
                }
            }
            x += run;
            black = !black;
        }
        for _ in 0..=repeat {
            if y < height {
                out[y * stride..(y + 1) * stride].copy_from_slice(&row);
                y += 1;
            }
        }
    }
    out
}

/// PCL shading levels (percent) as an ordered 4x4 dither.
fn shade(percent: i64, x: i64, y: i64) -> bool {
    const M: [[i64; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    let level = percent.clamp(0, 100) * 16 / 100;
    M[(y & 3) as usize][(x & 3) as usize] < level
}

/// The six PCL cross-hatch patterns, scaled to the resolution.
fn hatch(id: i64, x: i64, y: i64, dpi: i64) -> bool {
    let p = 16 * dpi / 300;
    let (xm, ym) = (x.rem_euclid(p), y.rem_euclid(p));
    let w = (dpi / 300).max(1);
    let horiz = ym < w;
    let vert = xm < w;
    let diag1 = (x + y).rem_euclid(p) < w;
    let diag2 = (x - y).rem_euclid(p) < w;
    match id {
        1 => horiz,
        2 => vert,
        3 => diag1,
        4 => diag2,
        5 => horiz || vert,
        6 => diag1 || diag2,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(s: &str) -> Vec<u8> {
        let mut v = vec![0x1b];
        v.extend_from_slice(s.as_bytes());
        v
    }

    #[test]
    fn default_paper() {
        // GlobalView sends no page size: the printer's default paper decides
        let mut j = esc("E");
        j.extend(esc("*c10a10b0P"));
        let p = render_on(&j, PAPER_A4);
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].width * 300 / p[0].dpi as usize, p[0].height * 300 / p[0].dpi as usize), (2480, 3508));
        let p = render(&j);
        assert_eq!((p[0].width * 300 / p[0].dpi as usize, p[0].height * 300 / p[0].dpi as usize), (2550, 3300));
        // a page size in the job wins
        let mut j = esc("E");
        j.extend(esc("&l26A"));
        j.extend(esc("*c10a10b0P"));
        assert_eq!(render(&j)[0].width * 300 / render(&j)[0].dpi as usize, 2480);
    }

    #[test]
    fn raster_and_text() {
        let mut j = esc("E");
        j.extend(esc("&l0O"));
        j.extend(esc("*t300R"));
        j.extend(esc("*p100x200Y"));
        j.extend(esc("*r1A"));
        j.extend(esc("*b0M"));
        j.extend(esc("*b2W"));
        j.extend([0xff, 0x00]);
        j.extend(esc("*rB"));
        // a soft font with one 8x2 glyph for 'A'
        j.extend(esc("*c5D"));
        let mut hdr = vec![0u8; 64];
        hdr[1] = 64;
        hdr[13] = 1;
        j.extend(format!("\x1b)s{}W", hdr.len()).as_bytes());
        j.extend(&hdr);
        j.extend(esc("*c65E"));
        let mut ch = vec![4, 0, 14, 1, 0, 0, 0, 0, 0, 2, 0, 8, 0, 2, 0, 40];
        ch.extend([0xff, 0xff]);
        j.extend(format!("\x1b(s{}W", ch.len()).as_bytes());
        j.extend(&ch);
        j.extend(esc("(5X"));
        j.extend(esc("*p300x600Y"));
        j.extend(b"AA");
        j.push(0x0c);
        let pages = render(&j);
        assert_eq!(pages.len(), 1);
        let p = &pages[0];
        assert_eq!((p.width, p.height), (2550, 3300));
        let get = |x: usize, y: usize| p.bits[y * p.stride() + x / 8] & (0x80 >> (x % 8)) != 0;
        // raster row at device (75+100, 200)
        assert!(get(175, 200) && get(182, 200) && !get(183, 200));
        // glyph rows at y 598, 599 (top offset 2 above the baseline), two glyphs 10 dots apart
        assert!(get(375, 598) && get(382, 599) && get(385, 598) && !get(375, 600));
        let pdf = pages_to_pdf(&pages);
        assert!(pdf.starts_with(b"%PDF-1.4"));
    }

    #[test]
    fn compressed_raster() {
        let mut st = raster::RasterState { resolution: 300, ..Default::default() };
        st.compression = 2;
        assert_eq!(st.decode(&[0xfe, 0xaa, 0x01, 1, 2]), vec![0xaa, 0xaa, 0xaa, 1, 2]);
        st.compression = 3;
        st.seed = vec![0; 4];
        // replace 1 byte at offset 2
        assert_eq!(st.decode(&[0x02, 0x55]), vec![0, 0, 0x55, 0]);
        st.compression = 1;
        assert_eq!(st.decode(&[2, 0x0f]), vec![0x0f, 0x0f, 0x0f]);
    }
}
