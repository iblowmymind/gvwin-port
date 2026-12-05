//! gvhelp: GlobalView's on-line help viewer. GVWin opened its help files (GVWIN.HLP,
//! GVSYSMSG.HLP) with the Windows WinHelp engine through GVWHELP.EXE; the port's help service
//! starts this program instead.
//!
//! ```text
//! gvhelp FILE.HLP [--context N | --hash H] [--index] [--about] [--size WxH]
//!        [--png OUT.png [--topic I] [--scroll PX]]      render one page without a window
//! ```
use gvwin::frontend::png;
use gvwin::helpview::{font_dirs, render, Canvas, FontSet, Hotspot, Layouter, Page, LINK_COLOR};
use std::collections::HashMap;
use winhelp::{HlpFile, Item, Link, Paragraph, Picture, Topic};

const BAR: i32 = 30;
const BG: u32 = 0xffffff;
const BAR_BG: u32 = 0xc0c0c0;
const BUTTONS: [&str; 5] = ["Contents", "Search", "Back", "<<", ">>"];

enum Page_ {
    Topic(usize),
    Index,
    About,
}

struct Viewer {
    help: HlpFile,
    /// directory of the help file (other help files a link names are looked up there)
    dir: std::path::PathBuf,
    fonts: FontSet,
    pictures: HashMap<u16, Option<Picture>>,
    history: Vec<usize>,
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

    fn goto(&mut self, t: usize) {
        if let Page_::Topic(cur) = self.current {
            if cur != t {
                self.history.push(cur);
            }
        }
        self.current = Page_::Topic(t);
        self.lay();
    }

    fn title(&self) -> String {
        let t = match self.current {
            Page_::Topic(i) => self.help.topics.get(i).map(|t| t.title.clone()).unwrap_or_default(),
            Page_::Index => "Search".into(),
            Page_::About => "About".into(),
        };
        format!("{} - {}", if self.help.title.is_empty() { "Help" } else { &self.help.title }, t)
    }

    fn button_rects(&mut self) -> Vec<(i32, i32, i32)> {
        let mut x = 6;
        let mut v = Vec::new();
        let st = gvwin::helpview::Style { bold: true, ..Default::default() };
        for b in BUTTONS {
            let w = self.fonts.text_width(&st, b) as i32 + 16;
            v.push((x, w, 0));
            x += w + 6;
        }
        v
    }

    fn draw(&mut self) -> Canvas {
        let mut c = Canvas::new(self.width, self.height, BG);
        render(&self.page, &self.help, &mut self.fonts, &mut self.pictures, &mut c, 0, BAR, self.scroll);
        // button bar
        c.fill(0, 0, self.width as i32, BAR, BAR_BG);
        c.fill(0, BAR - 1, self.width as i32, 1, 0x808080);
        let st = gvwin::helpview::Style { bold: true, ..Default::default() };
        let rects = self.button_rects();
        for (i, (x, w, _)) in rects.iter().enumerate() {
            let enabled = match i {
                2 => !self.history.is_empty(),
                3 | 4 => matches!(self.current, Page_::Topic(_)),
                _ => true,
            };
            c.fill(*x, 4, *w, BAR - 9, 0xe0e0e0);
            c.frame(*x, 4, *w, BAR - 9, 0x404040);
            let col = if enabled { 0 } else { 0x909090 };
            let s = gvwin::helpview::Style { color: col, ..st.clone() };
            self.fonts.draw(&mut c, &s, (*x + 8) as f32, (BAR - 10) as f32, BUTTONS[i]);
        }
        if let Some((pg, px, py)) = &self.popup {
            let (w, h) = (pg.width, pg.height);
            c.fill(px + 4, py + 4, w, h, 0x606060);
            c.fill(*px, *py, w, h, 0xffffe8);
            c.frame(*px, *py, w, h, 0);
            render(pg, &self.help, &mut self.fonts, &mut self.pictures, &mut c, *px, *py, 0);
        }
        c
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

    /// A link into another help file: WinHelp opens that file at the topic; here a second
    /// viewer window does (the file is looked up next to this one, any case).
    fn open_other(&mut self, file: &str, hash: u32) {
        let name = file.rsplit(['\\', '/', ':']).next().unwrap_or(file);
        let path = std::fs::read_dir(&self.dir)
            .ok()
            .and_then(|rd| rd.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(name)))
            .map(|e| e.path());
        let Some(path) = path else {
            eprintln!("gvhelp: {file} not found next to this help file");
            return;
        };
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg(&path).arg("--hash").arg(hash.to_string()).spawn();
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
            "search" => {
                self.current = Page_::Index;
                self.lay();
            }
            _ => eprintln!("gvhelp: macro not supported: {m}"),
        }
    }

    fn back(&mut self) {
        if let Some(t) = self.history.pop() {
            self.current = Page_::Topic(t);
            self.lay();
        }
    }

    fn browse(&mut self, forward: bool) {
        if let Page_::Topic(i) = self.current {
            let t = &self.help.topics[i];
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

    fn click(&mut self, x: i32, y: i32) {
        if self.popup.take().is_some() {
            return;
        }
        if y < BAR {
            let rects = self.button_rects();
            for (i, (bx, w, _)) in rects.iter().enumerate() {
                if x >= *bx && x < bx + w {
                    match i {
                        0 => {
                            let t = self.help.contents_topic();
                            self.goto(t);
                        }
                        1 => {
                            if let Page_::Topic(cur) = self.current {
                                self.history.push(cur);
                            }
                            self.current = Page_::Index;
                            self.lay();
                        }
                        2 => self.back(),
                        3 => self.browse(false),
                        4 => self.browse(true),
                        _ => {}
                    }
                }
            }
            return;
        }
        let (dx, dy) = (x, y - BAR + self.scroll);
        let hit: Option<Hotspot> = self.page.hotspots.iter().find(|h| dx >= h.x && dx < h.x + h.w && dy >= h.y && dy < h.y + h.h).cloned();
        if let Some(h) = hit {
            self.follow(&h.link, (x, y));
        }
    }

    fn over_link(&self, x: i32, y: i32) -> bool {
        let (dx, dy) = (x, y - BAR + self.scroll);
        y >= BAR && self.page.hotspots.iter().any(|h| dx >= h.x && dx < h.x + h.w && dy >= h.y && dy < h.y + h.h)
    }

    fn scroll_by(&mut self, d: i32) {
        let max = (self.page.height - (self.height as i32 - BAR)).max(0);
        self.scroll = (self.scroll + d).clamp(0, max);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut file = None;
    let mut context = None;
    let mut topic = None;
    let mut hash: Option<u32> = None;
    let mut png_out = None;
    let mut scroll = 0;
    let mut start_index = false;
    let mut about = false;
    let (mut width, mut height) = (640usize, 520usize);
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = |i: &mut usize| -> String {
            *i += 1;
            args.get(*i).cloned().unwrap_or_default()
        };
        match a {
            "--context" => context = next(&mut i).parse::<u32>().ok(),
            "--topic" => topic = next(&mut i).parse::<usize>().ok(),
            "--hash" => hash = next(&mut i).parse::<u32>().ok(),
            "--png" => png_out = Some(next(&mut i)),
            "--scroll" => scroll = next(&mut i).parse().unwrap_or(0),
            "--index" => start_index = true,
            "--about" => about = true,
            "--size" => {
                let s = next(&mut i);
                if let Some((w, h)) = s.split_once('x') {
                    width = w.parse().unwrap_or(width);
                    height = h.parse().unwrap_or(height);
                }
            }
            _ => file = Some(a.to_string()),
        }
        i += 1;
    }
    let help = match &file {
        Some(f) => match HlpFile::open(f) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("gvhelp: {e}");
                std::process::exit(1);
            }
        },
        None if about => HlpFile::parse(Vec::new()).unwrap_or_else(|_| {
            eprintln!("usage: gvhelp FILE.HLP [--context N] [--index] [--about] [--png OUT [--topic I]]");
            std::process::exit(2)
        }),
        None => {
            eprintln!("usage: gvhelp FILE.HLP [--context N] [--index] [--about] [--png OUT [--topic I]]");
            std::process::exit(2);
        }
    };
    let near = file.as_ref().and_then(|f| std::path::Path::new(f).parent().map(|p| p.to_path_buf())).unwrap_or_default();
    let fonts = match FontSet::load(&font_dirs(if near.as_os_str().is_empty() { std::path::Path::new(".") } else { &near })) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("gvhelp: {e}");
            std::process::exit(1);
        }
    };
    let first = if about {
        Page_::About
    } else if start_index {
        Page_::Index
    } else if let Some(t) = topic {
        Page_::Topic(t)
    } else if let Some(t) = hash.and_then(|h| help.topic_by_hash(h)) {
        Page_::Topic(t)
    } else if let Some(n) = context {
        Page_::Topic(help.topic_by_number(n).unwrap_or_else(|| help.contents_topic()))
    } else {
        Page_::Topic(help.contents_topic())
    };
    let mut v = Viewer { help, dir: if near.as_os_str().is_empty() { ".".into() } else { near.clone() }, fonts, pictures: HashMap::new(), history: Vec::new(), current: first, page: Page::default(), scroll: 0, popup: None, width, height };
    v.lay();
    if let Some(out) = png_out {
        v.scroll_by(scroll);
        let c = v.draw();
        if let Err(e) = std::fs::write(&out, png::encode(&c.pixels, c.width, c.height)) {
            eprintln!("gvhelp: {out}: {e}");
            std::process::exit(1);
        }
        println!("{}", v.title());
        return;
    }
    run_window(v);
}

fn run_window(mut v: Viewer) {
    use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};
    let mut win = match Window::new(&v.title(), v.width, v.height, WindowOptions { resize: true, ..WindowOptions::default() }) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("gvhelp: cannot open a window: {e}");
            std::process::exit(1);
        }
    };
    win.set_target_fps(30);
    let mut was_down = false;
    let mut dirty = true;
    let mut canvas = v.draw();
    while win.is_open() && !win.is_key_down(Key::Escape) {
        let (w, h) = win.get_size();
        if (w, h) != (v.width, v.height) && w > 100 && h > 80 {
            v.width = w;
            v.height = h;
            let keep = v.scroll;
            v.lay();
            v.scroll_by(keep);
            dirty = true;
        }
        if let Some((_, dy)) = win.get_scroll_wheel() {
            v.scroll_by((-dy * 3.0) as i32);
            dirty = true;
        }
        for k in win.get_keys_pressed(KeyRepeat::Yes) {
            match k {
                Key::Down => v.scroll_by(20),
                Key::Up => v.scroll_by(-20),
                Key::PageDown | Key::Space => v.scroll_by(v.height as i32 - BAR - 20),
                Key::PageUp => v.scroll_by(-(v.height as i32 - BAR - 20)),
                Key::Home => v.scroll = 0,
                Key::End => v.scroll_by(i32::MAX / 2),
                Key::Backspace => v.back(),
                Key::C => {
                    let t = v.help.contents_topic();
                    v.goto(t);
                }
                Key::S => {
                    v.current = Page_::Index;
                    v.lay();
                }
                _ => {}
            }
            dirty = true;
        }
        let down = win.get_mouse_down(MouseButton::Left);
        if let Some((mx, my)) = win.get_mouse_pos(MouseMode::Discard) {
            if down && !was_down {
                v.click(mx as i32, my as i32);
                dirty = true;
            }
            win.set_cursor_style(if v.over_link(mx as i32, my as i32) { minifb::CursorStyle::ClosedHand } else { minifb::CursorStyle::Arrow });
        }
        was_down = down;
        if dirty {
            canvas = v.draw();
            win.set_title(&v.title());
            dirty = false;
        }
        let _ = win.update_with_buffer(&canvas.pixels, canvas.width, canvas.height);
    }
    let _ = LINK_COLOR;
}
