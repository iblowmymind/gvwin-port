//! GlobalView's in-window online help.
use super::{font_dirs, render, Canvas, FontSet, Layouter, Page, Style};
#[cfg(not(target_os = "uefi"))]
pub use minifb::{CursorStyle, Key};

/// The keys the viewer handles (the window's minifb keys elsewhere).
#[cfg(target_os = "uefi")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Escape,
    Down,
    Up,
    PageDown,
    PageUp,
    Space,
    Home,
    End,
    Backspace,
    C,
    S,
    /// any other key
    Other,
}

/// The pointer shapes the viewer asks for (bare metal draws an arrow for all of them).
#[cfg(target_os = "uefi")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorStyle {
    Arrow,
    OpenHand,
    ClosedHand,
    ResizeAll,
}
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use winhelp::{HlpFile, Item, Link, Paragraph, Picture, Topic};

const CAPTION: i32 = 24;
const BAR: i32 = CAPTION + 30;
const BG: u32 = 0xffffff;
const BAR_BG: u32 = 0xc0c0c0;
const BUTTONS: [&str; 5] = ["Contents", "Search", "Back", "<<", ">>"];
const CLOSE_WIDTH: i32 = 56;
const GRIP: i32 = 16;
/// The vertical scroll bar's width (and its arrow buttons' height).
const SB: i32 = 16;
/// Pixels an arrow click or a wheel notch scrolls.
const LINE: i32 = 24;
const DEFAULT_SIZE: (i32, i32) = (640, 520);
const MIN_SIZE: (i32, i32) = (240, 160);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn local(self, (x, y): (i32, i32)) -> Option<(i32, i32)> {
        let (x, y) = (x - self.x, y - self.y);
        (x >= 0 && y >= 0 && x < self.w && y < self.h).then_some((x, y))
    }

    fn grip(self, x: i32, y: i32) -> bool {
        x >= self.w - GRIP && y >= BAR.max(self.h - GRIP)
    }
}

struct Geometry {
    size: (i32, i32),
    origin: Option<(i32, i32)>,
}

impl Default for Geometry {
    fn default() -> Self {
        Self { size: DEFAULT_SIZE, origin: None }
    }
}

impl Geometry {
    fn rect(&self, (vw, vh): (i32, i32)) -> Rect {
        let mx = (vw / 10).min(12);
        let my = (vh / 10).min(12);
        let w = self.size.0.clamp(0, vw - 2 * mx);
        let h = self.size.1.clamp(0, vh - 2 * my);
        let (x, y) = self.origin.unwrap_or(((vw - w) / 2, (vh - h) / 2));
        Rect { x: x.clamp(mx, vw - w - mx), y: y.clamp(my, vh - h - my), w, h }
    }

    fn drag(&mut self, start: Rect, (dx, dy): (i32, i32), resize: bool, (vw, vh): (i32, i32)) {
        if resize {
            let max_w = vw - start.x - (vw / 10).min(12);
            let max_h = vh - start.y - (vh / 10).min(12);
            self.size = (
                (start.w + dx).clamp(MIN_SIZE.0.min(max_w), max_w),
                (start.h + dy).clamp(MIN_SIZE.1.min(max_h), max_h),
            );
            self.origin = Some((start.x, start.y));
        } else {
            self.origin = Some((start.x + dx, start.y + dy));
            let r = self.rect((vw, vh));
            self.origin = Some((r.x, r.y));
        }
    }
}

struct Drag {
    point: (i32, i32),
    rect: Rect,
    viewport: (i32, i32),
    resize: bool,
}

pub struct Panel {
    viewer: Viewer,
    geometry: Geometry,
    drag: Option<Drag>,
    /// the scroll bar's thumb is being dragged: (pointer y, scroll) when it started
    thumb: Option<(i32, i32)>,
    canvas: Canvas,
    dirty: bool,
}

impl Panel {
    pub fn new(viewer: Viewer) -> Self {
        Self { viewer, geometry: Geometry::default(), drag: None, thumb: None, canvas: Canvas::new(0, 0, BG), dirty: true }
    }

    pub fn cancel_drag(&mut self) {
        self.drag = None;
        self.thumb = None;
    }

    pub fn mouse(
        &mut self, size: (usize, usize), point: Option<(f32, f32)>, down: bool, pressed: bool, wheel: f32,
    ) -> (bool, CursorStyle) {
        let viewport = (size.0 as i32, size.1 as i32);
        let rect = self.geometry.rect(viewport);
        if !down || self.drag.as_ref().is_some_and(|d| d.viewport != viewport) {
            self.cancel_drag();
        }
        self.dirty |= self.viewer.resize(rect.w as usize, rect.h as usize);
        let Some((x, y)) = point.map(|(x, y)| (x.floor() as i32, y.floor() as i32)) else {
            return (false, CursorStyle::Arrow);
        };
        if let Some(drag) = &self.drag {
            self.geometry.drag(drag.rect, (x - drag.point.0, y - drag.point.1), drag.resize, viewport);
            return (false, if drag.resize { CursorStyle::ResizeAll } else { CursorStyle::ClosedHand });
        }
        if let Some((y0, scroll0)) = self.thumb {
            self.viewer.drag_thumb(scroll0, y - y0);
            self.dirty = true;
            return (false, CursorStyle::Arrow);
        }
        let Some((lx, ly)) = rect.local((x, y)) else {
            return (false, CursorStyle::Arrow);
        };
        if pressed {
            match self.viewer.scroll_bar_hit(lx, ly) {
                Some(BarHit::Thumb) => {
                    self.thumb = Some((y, self.viewer.scroll));
                    return (false, CursorStyle::Arrow);
                }
                Some(hit) => {
                    self.viewer.scroll_bar_click(hit);
                    self.dirty = true;
                    return (false, CursorStyle::Arrow);
                }
                None => {}
            }
        }
        let resize = rect.grip(lx, ly);
        let title = ly < CAPTION && lx < close_left(rect.w as usize);
        if pressed && (resize || title) {
            self.drag = Some(Drag { point: (x, y), rect, viewport, resize });
            return (false, if resize { CursorStyle::ResizeAll } else { CursorStyle::ClosedHand });
        }
        if wheel != 0.0 {
            self.viewer.scroll_by((-wheel * LINE as f32) as i32);
            self.dirty = true;
        }
        let close = if pressed {
            self.dirty = true;
            self.viewer.click(lx, ly)
        } else {
            false
        };
        let cursor = if resize {
            CursorStyle::ResizeAll
        } else if title {
            CursorStyle::OpenHand
        } else if self.viewer.over_link(lx, ly) {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::Arrow
        };
        (close, cursor)
    }

    pub fn key(&mut self, key: Key) -> bool {
        self.dirty = true;
        self.viewer.key(key)
    }

    pub fn draw_over(&mut self, frame: &mut [u32], stride: usize, viewport: (usize, usize)) {
        let Rect { x, y, w, h } = self.geometry.rect((viewport.0 as i32, viewport.1 as i32));
        let (x, y, w, h) = (x as usize, y as usize, w as usize, h as usize);
        if w == 0 || h == 0 {
            return;
        }
        self.dirty |= self.viewer.resize(w, h);
        if (self.canvas.width, self.canvas.height) != (w, h) {
            self.canvas = Canvas::new(w, h, BG);
            self.dirty = true;
        }
        if self.dirty {
            self.viewer.draw(&mut self.canvas);
            self.dirty = false;
        }
        for row in 0..h {
            let at = (y + row) * stride + x;
            frame[at..at + w].copy_from_slice(&self.canvas.pixels[row * w..(row + 1) * w]);
        }
    }
}

fn close_left(width: usize) -> i32 {
    (width as i32 - CLOSE_WIDTH).max(0)
}

fn toolbar_buttons(width: usize) -> [(i32, i32); BUTTONS.len()] {
    let w = (width as i32 / BUTTONS.len() as i32).min(76);
    std::array::from_fn(|i| (i as i32 * w + 3, w - 6))
}

/// Parts of the scroll bar.
#[derive(Clone, Copy, Debug, PartialEq)]
enum BarHit {
    Up,
    Down,
    /// the track above or below the thumb
    PageUp,
    PageDown,
    Thumb,
}

#[derive(Clone, Copy, PartialEq)]
enum Page_ {
    Topic(usize),
    Index,
    About,
}

pub struct Viewer {
    help: Rc<HlpFile>,
    /// directory of the help file (other help files a link names are looked up there)
    dir: PathBuf,
    fonts: FontSet,
    pictures: HashMap<u16, Option<Picture>>,
    history: Vec<(Rc<HlpFile>, Page_, i32)>,
    current: Page_,
    page: Page,
    scroll: i32,
    popup: Option<(Page, i32, i32)>,
    width: usize,
    height: usize,
}

fn index_topic(help: &HlpFile) -> Topic {
    let mut t = Topic { title: "Search".into(), ..Default::default() };
    let mut head = Paragraph { space_below: 12, ..Default::default() };
    head.items.push(Item::Font(3.min(help.fonts.len().saturating_sub(1)) as u16));
    head.items.push(Item::Text("Search: select a keyword".into()));
    t.paragraphs.push(head);
    for (word, topics) in help.keywords() {
        let mut p = Paragraph { left_indent: 18, ..Default::default() };
        p.items.push(Item::Font(0));
        if let Some(&first) = topics.first() {
            p.items.push(Item::LinkStart(Link::Macro(format!("#topic {first}"))));
            p.items.push(Item::Text(word));
            p.items.push(Item::LinkEnd);
        } else {
            p.items.push(Item::Text(word));
        }
        t.paragraphs.push(p);
    }
    t
}

fn about_topic() -> Topic {
    let mut t = Topic { title: "About".into(), ..Default::default() };
    for (s, sz) in [
        ("GlobalView for Windows", 3u16),
        ("Help viewer of the GVWin-RS port (replaces the Windows WinHelp engine).", 0),
        ("GlobalView is a trademark of Xerox Corporation.", 0),
    ] {
        let mut p = Paragraph { space_below: 10, ..Default::default() };
        p.items.push(Item::Font(sz));
        p.items.push(Item::Text(s.into()));
        t.paragraphs.push(p);
    }
    t
}

impl Viewer {
    pub fn open(path: &Path, context: Option<u32>, about: bool) -> Result<Self, String> {
        let help = Rc::new(HlpFile::open(path).map_err(|e| format!("{}: {e}", path.display()))?);
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let fonts = FontSet::load(&font_dirs(dir)).map_err(|e| e.to_string())?;
        let current = if about {
            Page_::About
        } else {
            Page_::Topic(context.and_then(|n| help.topic_by_number(n)).unwrap_or_else(|| help.contents_topic()))
        };
        Ok(Self {
            help, dir: dir.into(), fonts, current, pictures: HashMap::new(), history: Vec::new(),
            page: Page::default(), scroll: 0, popup: None, width: 0, height: 0,
        })
    }

    fn resize(&mut self, width: usize, height: usize) -> bool {
        if (width, height) == (self.width, self.height) {
            return false;
        }
        let scroll = self.scroll;
        let reflow = width != self.width;
        self.width = width;
        self.height = height;
        if reflow {
            self.lay();
        }
        self.scroll = 0;
        self.scroll_by(scroll);
        self.popup = None;
        true
    }

    fn lay(&mut self) {
        let topic = match self.current {
            Page_::Topic(i) => self.help.topics.get(i).cloned().unwrap_or_default(),
            Page_::Index => index_topic(&self.help),
            Page_::About => about_topic(),
        };
        let width = self.content_width();
        let mut l = Layouter { help: &self.help, fonts: &mut self.fonts, pictures: &mut self.pictures };
        self.page = l.layout(&topic, width);
        self.scroll = 0;
        self.popup = None;
    }

    fn navigate(&mut self, page: Page_) {
        if self.current != page {
            self.remember();
        }
        self.current = page;
        self.lay();
    }

    fn remember(&mut self) {
        self.history.push((self.help.clone(), self.current, self.scroll));
    }

    fn goto(&mut self, t: usize) {
        self.navigate(Page_::Topic(t));
    }

    fn title(&self) -> String {
        let t = match self.current {
            Page_::Topic(i) => self.help.topics.get(i).map(|t| t.title.clone()).unwrap_or_default(),
            Page_::Index => "Search".into(),
            Page_::About => "About".into(),
        };
        format!("{} - {}", if self.help.title.is_empty() { "Help" } else { &self.help.title }, t)
    }

    fn draw(&mut self, c: &mut Canvas) {
        c.pixels.fill(BG);
        render(&self.page, &self.help, &mut self.fonts, &mut self.pictures, c, 0, BAR, self.scroll);
        c.fill(0, 0, self.width as i32, BAR, BAR_BG);
        c.fill(0, BAR - 1, self.width as i32, 1, 0x808080);
        let st = Style { bold: true, ..Default::default() };
        let title = self.title();
        c.fill(0, 0, self.width as i32, CAPTION, 0x000080);
        self.fonts.draw(c, &Style { color: BG, ..st.clone() }, 6.0, 16.0, &title);
        let close = close_left(self.width);
        c.fill(close, 0, CLOSE_WIDTH, CAPTION, 0xe0e0e0);
        c.frame(close, 0, CLOSE_WIDTH, CAPTION, 0x404040);
        self.fonts.draw(c, &st, (close + 8) as f32, 16.0, "Close");
        for (i, (x, w)) in toolbar_buttons(self.width).into_iter().enumerate() {
            let enabled = match i {
                2 => !self.history.is_empty(),
                3 | 4 => matches!(self.current, Page_::Topic(_)),
                _ => true,
            };
            c.fill(x, CAPTION + 4, w, 21, 0xe0e0e0);
            c.frame(x, CAPTION + 4, w, 21, 0x404040);
            let col = if enabled { 0 } else { 0x909090 };
            let s = Style { color: col, ..st.clone() };
            let text = BUTTONS[i];
            if self.fonts.text_width(&s, text) <= (w - 4) as f32 {
                self.fonts.draw(c, &s, (x + 2) as f32, (BAR - 10) as f32, text);
            } else {
                self.fonts.draw(c, &s, (x + 2) as f32, (BAR - 10) as f32, &text[..1]);
            }
        }
        self.draw_scroll_bar(c);
        if let Some((pg, px, py)) = &self.popup {
            let (w, h) = (pg.width, pg.height);
            c.fill(px + 4, py + 4, w, h, 0x606060);
            c.fill(*px, *py, w, h, 0xffffe8);
            c.frame(*px, *py, w, h, 0);
            render(pg, &self.help, &mut self.fonts, &mut self.pictures, c, *px, *py, 0);
        }
        let (w, h) = (self.width as i32, self.height as i32);
        let footer = BAR.max(h - GRIP);
        c.fill(0, footer, w, h - footer, BAR_BG);
        for len in [5, 9, 13] {
            for i in 0..len {
                let y = h - 3 - (len - 1 - i);
                if y >= footer {
                    c.fill(w - 3 - i, y, 1, 1, 0x404040);
                }
            }
        }
        c.frame(0, 0, w, h, 0x404040);
    }

    fn follow(&mut self, link: &Link, at: (i32, i32)) {
        match link {
            Link::Jump { hash, file: None } => {
                if let Some(t) = self.help.topic_by_hash(*hash) {
                    self.goto(t);
                }
            }
            Link::Popup { hash, file: None } => {
                if let Some(t) = self.help.topic_by_hash(*hash) {
                    let topic = self.help.topics[t].clone();
                    let w = (self.width as i32 * 2 / 3).clamp(200, 480).min((self.width as i32 - 12).max(1));
                    let mut l = Layouter { help: &self.help, fonts: &mut self.fonts, pictures: &mut self.pictures };
                    let pg = l.layout(&topic, w);
                    let x = at.0.min(self.width as i32 - w - 8).max(4);
                    let y = (at.1 + 16).min(self.height as i32 - GRIP - pg.height - 8).max(BAR + 4);
                    self.popup = Some((pg, x, y));
                }
            }
            Link::Macro(m) => {
                if let Some(n) = m.strip_prefix("#topic ").and_then(|s| s.parse().ok()) {
                    self.goto(n);
                } else {
                    self.run_macro(m);
                }
            }
            Link::Jump { hash, file: Some(f) } | Link::Popup { hash, file: Some(f) } => self.open_other(f, *hash),
        }
    }

    fn open_other(&mut self, file: &str, hash: u32) {
        let name = file.rsplit(['\\', '/', ':']).next().unwrap_or(file);
        let path = std::fs::read_dir(&self.dir)
            .ok()
            .and_then(|rd| rd.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)))
            .map(|e| e.path());
        let Some(path) = path else {
            eprintln!("gvwin help: {file} not found next to this help file");
            return;
        };
        match HlpFile::open(&path) {
            Ok(help) => {
                self.remember();
                self.current = Page_::Topic(help.topic_by_hash(hash).unwrap_or_else(|| help.contents_topic()));
                self.help = Rc::new(help);
                self.pictures.clear();
                self.lay();
            }
            Err(e) => eprintln!("gvwin help: {}: {e}", path.display()),
        }
    }

    /// The few WinHelp macros a hotspot may run.
    fn run_macro(&mut self, m: &str) {
        let name: String = m.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        let arg = m.split(['`', '"', '\'']).nth(1).unwrap_or("").to_string();
        match name.to_ascii_lowercase().as_str() {
            "jumpcontents" | "contents" => {
                let t = self.help.contents_topic();
                self.goto(t);
            }
            "back" => self.back(),
            "jumpid" | "ji" => {
                let ctx = m.split(',').nth(1).map(|s| s.trim_matches(|c: char| c == ')' || c == '"' || c == '`' || c == '\'' || c.is_whitespace())).unwrap_or(&arg).to_string();
                if let Some(t) = self.help.topic_by_hash(winhelp::context_hash(&ctx)) {
                    self.goto(t);
                }
            }
            "search" => self.navigate(Page_::Index),
            _ => eprintln!("gvwin help: macro not supported: {m}"),
        }
    }

    fn back(&mut self) {
        if let Some((help, page, scroll)) = self.history.pop() {
            if !Rc::ptr_eq(&self.help, &help) {
                self.pictures.clear();
            }
            self.help = help;
            self.current = page;
            self.lay();
            self.scroll_by(scroll);
        }
    }

    fn browse(&mut self, forward: bool) {
        if let Page_::Topic(i) = self.current {
            let Some(t) = self.help.topics.get(i) else { return };
            let target = if forward { t.browse_next } else { t.browse_prev };
            let next = target.and_then(|o| self.help.topic_at(o)).or_else(|| {
                if forward {
                    (i + 1 < self.help.topics.len()).then_some(i + 1)
                } else {
                    i.checked_sub(1)
                }
            });
            if let Some(n) = next {
                self.goto(n);
            }
        }
    }

    fn click(&mut self, x: i32, y: i32) -> bool {
        if y < CAPTION && x >= close_left(self.width) {
            return true;
        }
        if self.popup.take().is_some() {
            return false;
        }
        if y >= self.height as i32 - GRIP {
            return false;
        }
        if x >= self.content_width() && y >= BAR {
            return false;
        }
        if y < BAR {
            for (i, (bx, w)) in toolbar_buttons(self.width).into_iter().enumerate() {
                if (CAPTION + 4..CAPTION + 25).contains(&y) && (bx..bx + w).contains(&x) {
                    match i {
                        0 => {
                            let t = self.help.contents_topic();
                            self.goto(t);
                        }
                        1 => self.navigate(Page_::Index),
                        2 => self.back(),
                        3 => self.browse(false),
                        4 => self.browse(true),
                        _ => {}
                    }
                }
            }
            return false;
        }
        let (dx, dy) = (x, y - BAR + self.scroll);
        let hit = self.page.hotspots.iter().find(|h| dx >= h.x && dx < h.x + h.w && dy >= h.y && dy < h.y + h.h).cloned();
        if let Some(h) = hit {
            self.follow(&h.link, (x, y));
        }
        false
    }

    fn over_link(&self, x: i32, y: i32) -> bool {
        let (dx, dy) = (x, y - BAR + self.scroll);
        self.popup.is_none() && x < self.content_width() && (BAR..self.height as i32 - GRIP).contains(&y) && self.page.hotspots.iter().any(|h| dx >= h.x && dx < h.x + h.w && dy >= h.y && dy < h.y + h.h)
    }

    fn scroll_by(&mut self, d: i32) {
        self.scroll = self.scroll.saturating_add(d).clamp(0, self.max_scroll());
    }

    /// The width text is laid out in (the scroll bar is on the right).
    fn content_width(&self) -> i32 {
        (self.width as i32 - SB).max(1)
    }

    /// The height of the visible part of the page.
    fn view_height(&self) -> i32 {
        (self.height as i32 - BAR - GRIP).max(0)
    }

    fn max_scroll(&self) -> i32 {
        (self.page.height - self.view_height()).max(0)
    }

    /// The scroll bar's track (between the arrows), and the thumb in it: (track top, track
    /// height, thumb top, thumb height), in panel coordinates.
    fn thumb(&self) -> (i32, i32, i32, i32) {
        let track_y = BAR + SB;
        let track_h = (self.view_height() - 2 * SB).max(0);
        let max = self.max_scroll();
        if max == 0 || self.page.height <= 0 {
            return (track_y, track_h, track_y, track_h);
        }
        let th = (track_h as i64 * self.view_height() as i64 / self.page.height as i64).clamp(12.min(track_h as i64), track_h as i64) as i32;
        let ty = track_y + ((track_h - th) as i64 * self.scroll as i64 / max as i64) as i32;
        (track_y, track_h, ty, th)
    }

    fn scroll_bar_hit(&self, x: i32, y: i32) -> Option<BarHit> {
        if x < self.content_width() || !(BAR..BAR + self.view_height()).contains(&y) || self.popup.is_some() {
            return None;
        }
        let (track_y, track_h, ty, th) = self.thumb();
        Some(if y < track_y {
            BarHit::Up
        } else if y >= track_y + track_h {
            BarHit::Down
        } else if y < ty {
            BarHit::PageUp
        } else if y >= ty + th {
            BarHit::PageDown
        } else {
            BarHit::Thumb
        })
    }

    fn scroll_bar_click(&mut self, hit: BarHit) {
        let page = (self.view_height() - LINE).max(LINE);
        match hit {
            BarHit::Up => self.scroll_by(-LINE),
            BarHit::Down => self.scroll_by(LINE),
            BarHit::PageUp => self.scroll_by(-page),
            BarHit::PageDown => self.scroll_by(page),
            BarHit::Thumb => {}
        }
    }

    /// The thumb was dragged `dy` pixels from where it was at scroll position `from`.
    fn drag_thumb(&mut self, from: i32, dy: i32) {
        let (_, track_h, _, th) = self.thumb();
        let room = (track_h - th).max(1);
        let max = self.max_scroll();
        self.scroll = (from as i64 + dy as i64 * max as i64 / room as i64).clamp(0, max as i64) as i32;
    }

    fn draw_scroll_bar(&self, c: &mut Canvas) {
        let x = self.content_width();
        let vh = self.view_height();
        if vh <= 0 {
            return;
        }
        c.fill(x, BAR, SB, vh, 0xe8e8e8);
        c.fill(x, BAR, 1, vh, 0x808080);
        let (track_y, track_h, ty, th) = self.thumb();
        // the arrows: buttons with a triangle each
        for (top, up) in [(BAR, true), (BAR + vh - SB, false)] {
            c.fill(x + 1, top, SB - 1, SB, 0xd0d0d0);
            c.frame(x, top, SB, SB, 0x404040);
            let enabled = if up { self.scroll > 0 } else { self.scroll < self.max_scroll() };
            let ink = if enabled { 0x000000 } else { 0x909090 };
            for i in 0..4 {
                let row = if up { top + 5 + i } else { top + SB - 6 - i };
                c.fill(x + SB / 2 - i, row, 2 * i + 1, 1, ink);
            }
        }
        if self.max_scroll() > 0 && track_h > 0 {
            c.fill(x + 2, ty, SB - 3, th, 0xb0b0b0);
            c.frame(x + 1, ty, SB - 1, th, 0x404040);
        }
        let _ = track_y;
    }

    fn key(&mut self, key: Key) -> bool {
        let page = (self.height as i32 - BAR - GRIP - 20).max(1);
        match key {
            Key::Escape => return self.popup.take().is_none(),
            Key::Down => self.scroll_by(20),
            Key::Up => self.scroll_by(-20),
            Key::PageDown | Key::Space => self.scroll_by(page),
            Key::PageUp => self.scroll_by(-page),
            Key::Home => self.scroll = 0,
            Key::End => self.scroll_by(i32::MAX),
            Key::Backspace => self.back(),
            Key::C => self.goto(self.help.contents_topic()),
            Key::S => self.navigate(Page_::Index),
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_stay_on_screen_at_small_and_fullscreen_widths() {
        for width in [180, 1800] {
            let rects = toolbar_buttons(width);
            assert!(rects.iter().all(|&(x, w)| x >= 0 && w > 0 && x + w <= width as i32));
            assert!(rects.windows(2).all(|r| r[0].0 + r[0].1 < r[1].0));
            assert_eq!(close_left(width) + CLOSE_WIDTH, width as i32);
        }
    }

    #[test]
    fn panel_geometry_stays_inside_host_viewport() {
        let mut geometry = Geometry::default();
        let viewport = (1000, 800);
        let start = geometry.rect(viewport);
        assert_eq!(start, Rect { x: 180, y: 140, w: 640, h: 520 });
        assert_eq!(start.local((180, 140)), Some((0, 0)));
        assert_eq!(start.local((179, 140)), None);
        assert_eq!(geometry.rect((1800, 1130)), Rect { x: 580, y: 305, ..start });

        geometry.drag(start, (1000, -1000), false, viewport);
        let moved = geometry.rect(viewport);
        assert_eq!(moved, Rect { x: 348, y: 12, ..start });
        geometry.drag(moved, (-1000, 1000), true, viewport);
        let resized = geometry.rect(viewport);
        assert_eq!(resized, Rect { w: 240, h: 776, ..moved });
        assert_eq!(geometry.rect((200, 120)), Rect { x: 12, y: 12, w: 176, h: 96 });
        assert_eq!(geometry.rect(viewport), resized);
    }
}
