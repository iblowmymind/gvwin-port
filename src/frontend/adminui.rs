//! GV Admin's menu (GVWADMIN.EXE "GlobalView Administration", docs/gvadmin-re.md): shown by
//! `gvwin --admin` before anything boots, as GVWADMIN ran instead of GlobalView. The tasks are
//! the installer scripts of hostsvc::admin; Boot Switches starts GlobalView once with the
//! chosen switches (GVWADMIN: gvwmain.exe /l=disk /s=...).
use crate::helpview::{font_dirs, Canvas, FontSet, Style};
use crate::hostsvc::admin::TASKS;
use minifb::{Key, MouseButton, MouseMode, Window, WindowOptions};
use std::path::Path;

pub enum Choice {
    /// run this hostsvc::admin task
    Task(&'static str),
    /// start GlobalView with these boot switches
    Start(String),
    /// GV Installer: the NS Installer from the boot stream (gvwmain /l=stream /s=u)
    Installer,
    Quit,
}

/// GVWADMIN's warning before the Error Recovery deletions (dialog 900).
const DELETE_WARNING: &str = "WARNING:  This option deletes GVWin files!!\n\
Deleting workspace software and all applications OR workspace software\n\
and basic applications will require reinstalling GVWin.  Deleting\n\
user-defined applications may require reinstalling GVWin.";

/// GVWADMIN's Boot Switches options: label, switch character.
const SWITCHES: [(&str, char); 3] = [
    ("Disable Auto-Run On All Applications", 'N'),
    ("Network System With Remote Debugging", 'd'),
    ("Create New Basic Icons", 'l'),
];

struct Page {
    caption: String,
    text: String,
    items: Vec<String>,
}

const W: usize = 640;
const ROW: i32 = 30;

impl Page {
    fn rows(&self) -> (i32, Vec<(i32, i32, i32, i32)>) {
        let top = 44 + 18 * self.text.lines().count() as i32 + if self.text.is_empty() { 0 } else { 12 };
        let r = (0..self.items.len() as i32).map(|i| (24, top + i * ROW, W as i32 - 48, ROW - 6)).collect();
        (top, r)
    }
    fn height(&self) -> usize {
        let (top, _) = self.rows();
        (top + self.items.len() as i32 * ROW + 20) as usize
    }
    fn draw(&self, fonts: &mut Option<FontSet>, hover: Option<usize>) -> Canvas {
        let h = self.height();
        let mut c = Canvas::new(W, h, 0xffffff);
        c.fill(0, 0, W as i32, 28, 0x000080);
        let (_, rows) = self.rows();
        for (i, &(x, y, w, hh)) in rows.iter().enumerate() {
            c.fill(x, y, w, hh, if hover == Some(i) { 0xc8d0f0 } else { 0xe8e8e8 });
            c.frame(x, y, w, hh, 0x404040);
        }
        if let Some(f) = fonts.as_mut() {
            f.draw(&mut c, &Style { bold: true, color: 0xffffff, ..Style::default() }, 10.0, 19.0, &self.caption);
            for (i, l) in self.text.lines().enumerate() {
                f.draw(&mut c, &Style::default(), 24.0, (56 + 18 * i as i32) as f32, l);
            }
            for (i, &(x, y, _, _)) in rows.iter().enumerate() {
                f.draw(&mut c, &Style { bold: true, ..Style::default() }, (x + 10) as f32, (y + 17) as f32, &self.items[i]);
            }
        }
        c
    }
}

/// Show a page until an item is clicked (None: window closed or Escape).
fn ask(win: &mut Option<Window>, fonts: &mut Option<FontSet>, page: &Page) -> Result<Option<usize>, String> {
    let h = page.height();
    if win.as_ref().map(|w| w.get_size() != (W, h)).unwrap_or(true) {
        *win = None;
        *win = Some(Window::new("GlobalView Administration", W, h, WindowOptions::default()).map_err(|e| e.to_string())?);
    }
    let w = win.as_mut().unwrap();
    let (_, rows) = page.rows();
    // Start from the real button state: pages that open on a mouse release would otherwise
    // mistake that same release for a new click and immediately toggle back.
    let mut was_down = w.get_mouse_down(MouseButton::Left);
    while w.is_open() && !w.is_key_down(Key::Escape) {
        let pos = w.get_mouse_pos(MouseMode::Discard).map(|(x, y)| (x as i32, y as i32));
        let hover = pos.and_then(|(x, y)| rows.iter().position(|&(rx, ry, rw, rh)| x >= rx && x < rx + rw && y >= ry && y < ry + rh));
        let c = page.draw(fonts, hover);
        w.update_with_buffer(&c.pixels, W, h).map_err(|e| e.to_string())?;
        let down = w.get_mouse_down(MouseButton::Left);
        if was_down && !down {
            if let Some(i) = hover {
                return Ok(Some(i));
            }
        }
        was_down = down;
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    Ok(None)
}

/// The GV Administration menu.
pub fn menu(gvwin_dir: &Path) -> Result<Choice, String> {
    let mut fonts = FontSet::load(&font_dirs(gvwin_dir)).ok();
    let mut win: Option<Window> = None;
    loop {
        let mut items: Vec<String> = TASKS.iter().map(|t| t.4.to_string()).collect();
        items.push("GV Installer (NS Installer from the GVWin directory)".into());
        items.push("Boot Switches (next start only)...".into());
        items.push("Start GlobalView".into());
        items.push("Cancel GV Admin".into());
        let main = Page {
            caption: "GlobalView Administration".into(),
            text: "GlobalView Administration Options:".into(),
            items,
        };
        let Some(i) = ask(&mut win, &mut fonts, &main)? else { return Ok(Choice::Quit) };
        if i < TASKS.len() {
            let (name, _, _, _, what) = TASKS[i];
            if name.starts_with("delete") {
                let confirm = Page {
                    caption: "Error Recovery Confirmation".into(),
                    text: format!("{what}\n\n{DELETE_WARNING}"),
                    items: vec!["Confirm to Delete GVWin Files".into(), "Cancel".into()],
                };
                if ask(&mut win, &mut fonts, &confirm)? != Some(0) {
                    continue;
                }
            }
            return Ok(Choice::Task(name));
        }
        match i - TASKS.len() {
            0 => return Ok(Choice::Installer),
            1 => {
                let mut on = [false; 3];
                loop {
                    let mut items: Vec<String> = SWITCHES.iter().zip(on).map(|((l, _), o)| format!("[{}]  {l}", if o { "x" } else { " " })).collect();
                    items.push("Confirm to set Boot Switches and boot GVWin".into());
                    items.push("Cancel".into());
                    let page = Page {
                        caption: "Boot Switches".into(),
                        text: "Choose one or more Boot Switch options:\nCAUTION:  Boot Switch options only take effect for the next boot.".into(),
                        items,
                    };
                    match ask(&mut win, &mut fonts, &page)? {
                        Some(k) if k < 3 => on[k] = !on[k],
                        Some(3) => {
                            let s: String = SWITCHES.iter().zip(on).filter(|(_, o)| *o).map(|((_, c), _)| *c).collect();
                            return Ok(Choice::Start(s));
                        }
                        _ => break,
                    }
                }
            }
            2 => return Ok(Choice::Start(String::new())),
            _ => return Ok(Choice::Quit),
        }
    }
}
