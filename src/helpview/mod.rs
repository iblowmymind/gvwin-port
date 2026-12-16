//! Help viewer engine: lays out WinHelp topics ([`winhelp`]) and draws them into a pixel
//! buffer with the Xerox TrueType fonts GVWin installs (Xerox Modern for sans-serif faces,
//! Xerox Classic for serif ones). Used by the bundled viewer, which plays the part the
//! Windows WinHelp engine played for GVWin's on-line help.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use winhelp::{HlpFile, Item, Link, Paragraph, Picture, Topic};

pub mod about;
pub mod viewer;

/// Pixels per help unit (half a point) at 96 dpi.
const UNIT: f32 = 96.0 / 144.0;
pub const LINK_COLOR: u32 = 0x008000;

// ------------------------------------------------------------------ fonts

/// The four styles of a family.
pub struct Family {
    pub faces: [Option<fontdue::Font>; 4],
}
impl Family {
    fn get(&self, bold: bool, italic: bool) -> Option<&fontdue::Font> {
        let i = (bold as usize) | (italic as usize) << 1;
        self.faces[i].as_ref().or(self.faces[i & 1].as_ref()).or(self.faces[0].as_ref())
    }
}

pub struct FontSet {
    pub sans: Family,
    pub serif: Family,
    cache: HashMap<(bool, u8, u32, char), (fontdue::Metrics, Vec<u8>)>,
}

/// Directories searched for the Xerox TrueType fonts: `GVWIN_FONTS`, the directory of the help
/// file / GVWin, its FONTS subdirectory, and FONTS next to this executable.
pub fn font_dirs(near: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("GVWIN_FONTS") {
        v.push(PathBuf::from(d));
    }
    v.push(near.join("FONTS"));
    v.push(near.to_path_buf());
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            v.push(d.join("FONTS"));
        }
    }
    v
}

impl FontSet {
    /// Load XMM/XMB/XMI/XMBI (Xerox Modern) and XCM/XCB/XCI/XCBI (Xerox Classic), Latin set 000.
    pub fn load(dirs: &[PathBuf]) -> Result<FontSet, String> {
        let find = |stem: &str| -> Option<fontdue::Font> {
            for d in dirs {
                let Ok(rd) = std::fs::read_dir(d) else { continue };
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().to_ascii_uppercase();
                    if n.starts_with(&format!("{stem}_000.")) {
                        let data = std::fs::read(e.path()).ok()?;
                        return fontdue::Font::from_bytes(data, fontdue::FontSettings::default()).ok();
                    }
                }
            }
            None
        };
        let fam = |p: &str| Family { faces: [find(&format!("{p}M")), find(&format!("{p}B")), find(&format!("{p}I")), find(&format!("{p}BI"))] };
        let sans = fam("XM");
        let serif = fam("XC");
        if sans.faces[0].is_none() && serif.faces[0].is_none() {
            return Err(format!(
                "the Xerox TrueType fonts (XMM_000.TTF ...) were not found in {}",
                dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
            ));
        }
        Ok(FontSet { sans, serif, cache: HashMap::new() })
    }

    fn font(&self, s: &Style) -> &fontdue::Font {
        let (a, b) = if s.serif { (&self.serif, &self.sans) } else { (&self.sans, &self.serif) };
        a.get(s.bold, s.italic).or_else(|| b.get(s.bold, s.italic)).expect("a font")
    }

    pub fn advance(&mut self, s: &Style, c: char) -> f32 {
        self.glyph(s, c).0.advance_width
    }
    pub fn line_metrics(&self, s: &Style) -> (f32, f32) {
        let f = self.font(s);
        match f.horizontal_line_metrics(s.px) {
            Some(m) => (m.ascent, m.ascent - m.descent + m.line_gap.max(0.0)),
            None => (s.px * 0.8, s.px * 1.2),
        }
    }
    fn glyph(&mut self, s: &Style, c: char) -> &(fontdue::Metrics, Vec<u8>) {
        let key = (s.serif, (s.bold as u8) | (s.italic as u8) << 1, (s.px * 4.0) as u32, c);
        if !self.cache.contains_key(&key) {
            let g = self.font(s).rasterize(c, s.px);
            self.cache.insert(key, g);
        }
        &self.cache[&key]
    }
    pub fn text_width(&mut self, s: &Style, t: &str) -> f32 {
        t.chars().map(|c| self.advance(s, c)).sum()
    }
    /// Draw `t` with its baseline at (x, y).
    pub fn draw(&mut self, canvas: &mut Canvas, s: &Style, mut x: f32, y: f32, t: &str) {
        for c in t.chars() {
            let (m, bm) = self.glyph(s, c).clone();
            let gx = (x + m.xmin as f32).round() as i32;
            let gy = (y - m.height as f32 - m.ymin as f32).round() as i32;
            for row in 0..m.height {
                for col in 0..m.width {
                    let a = bm[row * m.width + col];
                    if a > 0 {
                        canvas.blend(gx + col as i32, gy + row as i32, s.color, a);
                    }
                }
            }
            x += m.advance_width;
        }
        if s.underline != 0 {
            let w = self.text_width(s, t);
            let _ = w;
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub serif: bool,
    pub bold: bool,
    pub italic: bool,
    pub px: f32,
    pub color: u32,
    /// 0 none, 1 solid (jump), 2 dotted (popup)
    pub underline: u8,
    pub small_caps: bool,
}
impl Default for Style {
    fn default() -> Self {
        Style { serif: false, bold: false, italic: false, px: 13.3, color: 0, underline: 0, small_caps: false }
    }
}

fn style_for(h: &HlpFile, n: u16) -> Style {
    let Some(f) = h.fonts.get(n as usize) else { return Style::default() };
    let face = f.face.to_ascii_lowercase();
    let serif = face.contains("tms") || face.contains("times") || face.contains("roman") || face.contains("serif") && !face.contains("sans");
    Style {
        serif,
        bold: f.bold,
        italic: f.italic,
        px: (f.half_points.max(8) as f32 / 2.0) * 96.0 / 72.0,
        color: (f.color[0] as u32) << 16 | (f.color[1] as u32) << 8 | f.color[2] as u32,
        underline: f.underline as u8,
        small_caps: f.small_caps,
    }
}

// ------------------------------------------------------------------ canvas

pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}
impl Canvas {
    pub fn new(width: usize, height: usize, bg: u32) -> Canvas {
        Canvas { width, height, pixels: vec![bg; width * height] }
    }
    pub fn blend(&mut self, x: i32, y: i32, c: u32, a: u8) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let p = &mut self.pixels[y as usize * self.width + x as usize];
        let mix = |s: u32, d: u32| -> u32 { (s * a as u32 + d * (255 - a as u32)) / 255 };
        let (sr, sg, sb) = (c >> 16 & 255, c >> 8 & 255, c & 255);
        let (dr, dg, db) = (*p >> 16 & 255, *p >> 8 & 255, *p & 255);
        *p = mix(sr, dr) << 16 | mix(sg, dg) << 8 | mix(sb, db);
    }
    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        for yy in y.max(0)..(y + h).min(self.height as i32) {
            for xx in x.max(0)..(x + w).min(self.width as i32) {
                self.pixels[yy as usize * self.width + xx as usize] = c;
            }
        }
    }
    pub fn frame(&mut self, x: i32, y: i32, w: i32, h: i32, c: u32) {
        self.fill(x, y, w, 1, c);
        self.fill(x, y + h - 1, w, 1, c);
        self.fill(x, y, 1, h, c);
        self.fill(x + w - 1, y, 1, h, c);
    }
    pub fn image(&mut self, x: i32, y: i32, p: &Picture) {
        for yy in 0..p.height {
            for xx in 0..p.width {
                let (px, py) = (x + xx as i32, y + yy as i32);
                if px >= 0 && py >= 0 && (px as usize) < self.width && (py as usize) < self.height {
                    self.pixels[py as usize * self.width + px as usize] = p.pixels[yy * p.width + xx];
                }
            }
        }
    }
}

// ------------------------------------------------------------------ layout

#[derive(Clone, Debug)]
pub enum Op {
    Text { x: f32, y: f32, style: Style, text: String },
    Picture { x: i32, y: i32, number: u16 },
    Rule { x: i32, y: i32, w: i32, color: u32, dotted: bool },
    Frame { x: i32, y: i32, w: i32, h: i32 },
}

#[derive(Clone, Debug)]
pub struct Hotspot {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub link: Link,
}

/// A laid-out topic: drawing operations in document coordinates, its height and hotspots.
#[derive(Default)]
pub struct Page {
    pub ops: Vec<Op>,
    pub hotspots: Vec<Hotspot>,
    pub height: i32,
    pub width: i32,
}

struct Word {
    text: String,
    style: Style,
    link: Option<Link>,
    /// a space follows (break opportunity)
    space_after: bool,
    picture: Option<(u16, i32, i32)>,
    hard_break: bool,
    tab: bool,
}

pub struct Layouter<'a> {
    pub help: &'a HlpFile,
    pub fonts: &'a mut FontSet,
    pub pictures: &'a mut HashMap<u16, Option<Picture>>,
}

impl Layouter<'_> {
    fn picture_size(&mut self, n: u16) -> (i32, i32) {
        let help = self.help;
        let p = self.pictures.entry(n).or_insert_with(|| help.picture(n));
        p.as_ref().map(|p| (p.width as i32, p.height as i32)).unwrap_or((32, 32))
    }

    /// Lay out `topic` for a page `width` pixels wide with a margin.
    pub fn layout(&mut self, topic: &Topic, width: i32) -> Page {
        let margin = 8;
        let mut page = Page { width, ..Default::default() };
        let mut y = margin as f32;
        // table state: row top, row bottom, column x offset
        let mut row_top = y;
        let mut row_bottom = y;
        let mut in_table = false;
        let mut last_col: i32 = -1;
        let mut col_x = 0.0f32;
        let mut col_starts: Vec<f32> = Vec::new();
        for p in &topic.paragraphs {
            let (x0, avail) = if let Some((col, gap, w)) = p.column {
                let col = col as i32;
                if p.cell_start {
                    if !in_table || col <= last_col {
                        // a new row
                        row_top = if in_table { row_bottom } else { y };
                        row_bottom = row_top;
                        col_starts.clear();
                        col_x = 0.0;
                    }
                    while col_starts.len() <= col as usize {
                        col_starts.push(col_x);
                        col_x += (w + gap) as f32 * UNIT;
                    }
                    y = row_top;
                    in_table = true;
                    last_col = col;
                }
                let cx = col_starts.get(col as usize).copied().unwrap_or(0.0);
                (margin as f32 + cx, w as f32 * UNIT)
            } else {
                if in_table {
                    y = row_bottom;
                    in_table = false;
                    last_col = -1;
                }
                (margin as f32, (width - 2 * margin) as f32)
            };
            y = self.paragraph(p, &mut page, x0, avail, y);
            if in_table {
                row_bottom = row_bottom.max(y);
            }
        }
        if in_table {
            y = y.max(row_bottom);
        }
        page.height = y as i32 + margin;
        page
    }

    fn words(&mut self, p: &Paragraph) -> Vec<Word> {
        let mut out: Vec<Word> = Vec::new();
        let mut style = style_for(self.help, 0);
        let mut link: Option<Link> = None;
        for it in &p.items {
            match it {
                Item::Font(n) => style = style_for(self.help, *n),
                Item::LinkStart(l) => link = Some(l.clone()),
                Item::LinkEnd => link = None,
                Item::LineBreak => out.push(Word { text: String::new(), style: style.clone(), link: None, space_after: false, picture: None, hard_break: true, tab: false }),
                Item::Tab => out.push(Word { text: String::new(), style: style.clone(), link: None, space_after: false, picture: None, hard_break: false, tab: true }),
                Item::Picture { number, .. } => {
                    let (w, h) = self.picture_size(*number);
                    out.push(Word { text: String::new(), style: style.clone(), link: link.clone(), space_after: false, picture: Some((*number, w, h)), hard_break: false, tab: false });
                }
                Item::Text(t) => {
                    let mut st = style.clone();
                    if let Some(l) = &link {
                        if !matches!(l, Link::Macro(_)) {
                            st.color = LINK_COLOR;
                            st.underline = if matches!(l, Link::Popup { .. }) { 2 } else { 1 };
                        }
                    }
                    // split into words, keeping the spaces as break points
                    let mut cur = String::new();
                    for c in t.chars() {
                        if c == ' ' {
                            out.push(Word { text: std::mem::take(&mut cur), style: st.clone(), link: link.clone(), space_after: true, picture: None, hard_break: false, tab: false });
                        } else {
                            cur.push(c);
                        }
                    }
                    if !cur.is_empty() {
                        out.push(Word { text: cur, style: st.clone(), link: link.clone(), space_after: false, picture: None, hard_break: false, tab: false });
                    }
                }
            }
        }
        out
    }

    fn paragraph(&mut self, p: &Paragraph, page: &mut Page, x0: f32, avail: f32, mut y: f32) -> f32 {
        y += p.space_above as f32 * UNIT;
        let left = x0 + p.left_indent as f32 * UNIT;
        let right = x0 + avail - p.right_indent as f32 * UNIT;
        let first = left + p.first_indent as f32 * UNIT;
        let words = self.words(p);
        let base_style = style_for(self.help, 0);
        let (asc0, lh0) = self.fonts.line_metrics(&base_style);
        if words.is_empty() {
            return y + lh0 + p.space_below as f32 * UNIT;
        }
        // build lines: (items with x offsets), measured
        struct Placed {
            x: f32,
            w: f32,
            word: usize,
        }
        let mut lines: Vec<(Vec<Placed>, f32, f32)> = Vec::new(); // items, ascent, height
        let mut cur: Vec<Placed> = Vec::new();
        let mut x = first;
        let (mut asc, mut lh) = (0.0f32, 0.0f32);
        let mut line_start = first;
        let tabs: Vec<f32> = p.tabs.iter().map(|&t| x0 + t as f32 * UNIT).collect();
        for (i, w) in words.iter().enumerate() {
            if w.hard_break {
                if lh == 0.0 {
                    let m = self.fonts.line_metrics(&w.style);
                    asc = m.0;
                    lh = m.1;
                }
                lines.push((std::mem::take(&mut cur), asc, lh));
                x = left;
                line_start = left;
                asc = 0.0;
                lh = 0.0;
                continue;
            }
            if w.tab {
                let next = tabs.iter().copied().find(|&t| t > x + 1.0).unwrap_or_else(|| {
                    let step = 36.0 * UNIT;
                    x0 + (((x - x0) / step).floor() + 1.0) * step
                });
                x = next;
                continue;
            }
            let (ww, wa, wh) = if let Some((_, pw, ph)) = w.picture {
                (pw as f32, ph as f32, ph as f32 + 2.0)
            } else {
                let m = self.fonts.line_metrics(&w.style);
                (self.fonts.text_width(&w.style, &w.text), m.0, m.1)
            };
            let space = if w.space_after { self.fonts.advance(&w.style, ' ') } else { 0.0 };
            if x + ww > right && x > line_start + 0.5 && !cur.is_empty() {
                lines.push((std::mem::take(&mut cur), asc, lh));
                x = left;
                line_start = left;
                asc = 0.0;
                lh = 0.0;
            }
            cur.push(Placed { x, w: ww + space, word: i });
            asc = asc.max(wa);
            lh = lh.max(wh);
            x += ww + space;
        }
        if !cur.is_empty() || lines.is_empty() {
            lines.push((cur, if asc == 0.0 { asc0 } else { asc }, if lh == 0.0 { lh0 } else { lh }));
        }
        if p.box_border {
            let h: f32 = lines.iter().map(|l| l.2).sum();
            page.ops.push(Op::Frame { x: left as i32 - 3, y: y as i32 - 2, w: (right - left) as i32 + 6, h: h as i32 + 4 });
        }
        for (items, asc, lh) in lines {
            let lh = if p.line_spacing > 0 { lh.max(p.line_spacing as f32 * UNIT) } else { lh };
            let used = items.last().map(|l| l.x + l.w - items[0].x).unwrap_or(0.0);
            let shift = match p.align {
                1 => (right - (items.first().map(|f| f.x).unwrap_or(left) + used)).max(0.0),
                2 => ((right - (items.first().map(|f| f.x).unwrap_or(left) + used)) / 2.0).max(0.0),
                _ => 0.0,
            };
            let base = y + asc;
            for pl in &items {
                let w = &words[pl.word];
                let px = pl.x + shift;
                if let Some((n, pw, ph)) = w.picture {
                    let top = (base - ph as f32) as i32;
                    page.ops.push(Op::Picture { x: px as i32, y: top, number: n });
                    // the picture's own clickable regions (SHG) come first, then a link around it
                    if let Some(Some(pic)) = self.pictures.get(&n) {
                        for (hx, hy, hw, hh, l) in &pic.hotspots {
                            page.hotspots.push(Hotspot { x: px as i32 + hx, y: top + hy, w: *hw, h: *hh, link: l.clone() });
                        }
                    }
                    if let Some(l) = &w.link {
                        page.hotspots.push(Hotspot { x: px as i32, y: top, w: pw, h: ph, link: l.clone() });
                    }
                    continue;
                }
                if !w.text.is_empty() {
                    page.ops.push(Op::Text { x: px, y: base, style: w.style.clone(), text: w.text.clone() });
                }
                let tw = self.fonts.text_width(&w.style, &w.text) + if w.space_after { self.fonts.advance(&w.style, ' ') } else { 0.0 };
                if w.style.underline != 0 && !w.text.is_empty() {
                    let uw = if w.space_after && words.get(pl.word + 1).is_some_and(|n| n.link == w.link && n.link.is_some()) { tw } else { self.fonts.text_width(&w.style, &w.text) };
                    page.ops.push(Op::Rule { x: px as i32, y: base as i32 + 2, w: uw.ceil() as i32, color: w.style.color, dotted: w.style.underline == 2 });
                }
                if let Some(l) = &w.link {
                    page.hotspots.push(Hotspot { x: px as i32, y: y as i32, w: tw.ceil() as i32, h: lh as i32, link: l.clone() });
                }
            }
            y += lh;
        }
        y + p.space_below as f32 * UNIT
    }
}

/// Draw a laid-out page into `canvas`, scrolled by `scroll` pixels, at (ox, oy).
pub fn render(page: &Page, help: &HlpFile, fonts: &mut FontSet, pictures: &mut HashMap<u16, Option<Picture>>, canvas: &mut Canvas, ox: i32, oy: i32, scroll: i32) {
    for op in &page.ops {
        match op {
            Op::Text { x, y, style, text } => {
                let yy = *y + (oy - scroll) as f32;
                if yy < -50.0 || yy > canvas.height as f32 + 50.0 {
                    continue;
                }
                fonts.draw(canvas, style, *x + ox as f32, yy, text);
            }
            Op::Picture { x, y, number } => {
                let p = pictures.entry(*number).or_insert_with(|| help.picture(*number));
                match p {
                    Some(p) => canvas.image(x + ox, y + oy - scroll, p),
                    None => canvas.frame(x + ox, y + oy - scroll, 32, 32, 0x808080),
                }
            }
            Op::Rule { x, y, w, color, dotted } => {
                for i in 0..*w {
                    if !*dotted || i % 2 == 0 {
                        canvas.fill(x + ox + i, y + oy - scroll, 1, 1, *color);
                    }
                }
            }
            Op::Frame { x, y, w, h } => canvas.frame(x + ox, y + oy - scroll, *w, *h, 0),
        }
    }
}
