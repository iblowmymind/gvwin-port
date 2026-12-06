//! GlobalView's in-window online help.
use super::{font_dirs, render, Canvas, FontSet, Layouter, Page, Style};
use minifb::Key;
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

fn close_left(width: usize) -> i32 {
    (width as i32 - CLOSE_WIDTH).max(0)
}

fn toolbar_buttons(width: usize) -> [(i32, i32); BUTTONS.len()] {
    let w = (width as i32 / BUTTONS.len() as i32).min(76);
    std::array::from_fn(|i| (i as i32 * w + 3, w - 6))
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

    pub fn resize(&mut self, width: usize, height: usize) -> bool {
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
        let mut l = Layouter { help: &self.help, fonts: &mut self.fonts, pictures: &mut self.pictures };
        self.page = l.layout(&topic, self.width as i32);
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

    pub fn draw(&mut self, c: &mut Canvas) {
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
        if let Some((pg, px, py)) = &self.popup {
            let (w, h) = (pg.width, pg.height);
            c.fill(px + 4, py + 4, w, h, 0x606060);
            c.fill(*px, *py, w, h, 0xffffe8);
            c.frame(*px, *py, w, h, 0);
            render(pg, &self.help, &mut self.fonts, &mut self.pictures, c, *px, *py, 0);
        }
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
                    let w = (self.width as i32 * 2 / 3).clamp(200, 480);
                    let mut l = Layouter { help: &self.help, fonts: &mut self.fonts, pictures: &mut self.pictures };
                    let pg = l.layout(&topic, w);
                    let x = at.0.min(self.width as i32 - w - 8).max(4);
                    let y = (at.1 + 16).min(self.height as i32 - pg.height - 8).max(BAR + 4);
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

    pub fn click(&mut self, x: i32, y: i32) -> bool {
        if y < CAPTION && x >= close_left(self.width) {
            return true;
        }
        if self.popup.take().is_some() {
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

    pub fn over_link(&self, x: i32, y: i32) -> bool {
        let (dx, dy) = (x, y - BAR + self.scroll);
        self.popup.is_none() && y >= BAR && self.page.hotspots.iter().any(|h| dx >= h.x && dx < h.x + h.w && dy >= h.y && dy < h.y + h.h)
    }

    pub fn scroll_by(&mut self, d: i32) {
        let max = (self.page.height - (self.height as i32 - BAR).max(0)).max(0);
        self.scroll = self.scroll.saturating_add(d).clamp(0, max);
    }

    pub fn key(&mut self, key: Key) -> bool {
        let page = (self.height as i32 - BAR - 20).max(1);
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
}
