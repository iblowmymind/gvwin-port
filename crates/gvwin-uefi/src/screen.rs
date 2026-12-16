//! The workspace on the screen. The display bitmap is converted to pixels (`base`), the
//! pointer and any dialog are drawn over a copy (`comp`), and only the rows that differ from
//! what is on the screen (`shown`) are written, as rectangles spanning the changed columns.
//! The workspace is centred on the screen and may be scaled by a whole number.
use gvwin::frontend::display;

/// Where pixels go (the GOP, or a recorder in tests).
pub trait Sink {
    #[allow(clippy::too_many_arguments)]
    fn blt(
        &self,
        buf: &[u32],
        stride: usize,
        sx: usize,
        sy: usize,
        dx: usize,
        dy: usize,
        w: usize,
        h: usize,
    );
    fn fill(&self, rgb: u32, x: usize, y: usize, w: usize, h: usize);
}

#[cfg(target_os = "uefi")]
impl Sink for crate::video::Gop {
    fn blt(
        &self,
        buf: &[u32],
        stride: usize,
        sx: usize,
        sy: usize,
        dx: usize,
        dy: usize,
        w: usize,
        h: usize,
    ) {
        crate::video::Gop::blt(self, buf, stride, sx, sy, dx, dy, w, h)
    }
    fn fill(&self, rgb: u32, x: usize, y: usize, w: usize, h: usize) {
        crate::video::Gop::fill(self, rgb, x, y, w, h)
    }
}

/// The pointer image.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cursor {
    /// Pilot's 16x16 cursor (1 = ink), top-left corner at the pointer.
    Pilot { pattern: [u16; 16], ink: u32 },
    /// A maintenance-panel code, centred on the pointer (GVWMAIN's MP cursor).
    Mp(u16),
    /// An arrow, for the front end's own dialogs.
    Arrow,
}

const ARROW_MASK: [u16; 16] = [
    0x8000, 0xC000, 0xE000, 0xF000, 0xF800, 0xFC00, 0xFE00, 0xFF00, 0xFF80, 0xFFC0, 0xFE00, 0xEF00,
    0xCF00, 0x8780, 0x0780, 0x0300,
];
const ARROW_INK: [u16; 16] = [
    0x8000, 0xC000, 0xA000, 0x9000, 0x8800, 0x8400, 0x8200, 0x8100, 0x8080, 0x83C0, 0x9200, 0xA900,
    0xC900, 0x8480, 0x0480, 0x0300,
];

/// Rows [y0, y1) and columns [x0, x1) touched by the cursor at (x, y) (wide enough for the
/// 32x32 MP cursor centred on the pointer, too).
fn cursor_rows(x: i32, y: i32) -> (i32, i32, i32, i32) {
    (x - 16, y - 16, x + 32, y + 32)
}

/// Draws over the workspace pixels (width, height): a dialog.
pub type Overlay<'a> = &'a mut dyn FnMut(&mut [u32], usize, usize);

pub struct Screen {
    pub width: usize,
    pub height: usize,
    pub scale: usize,
    /// top-left corner of the workspace on the screen
    pub ox: usize,
    pub oy: usize,
    screen_w: usize,
    screen_h: usize,
    pub words: Vec<u16>,
    /// the display memory and colours `base` was converted from
    prev_words: Vec<u16>,
    prev_lut: Option<([u32; 256], bool)>,
    pub base: Vec<u32>,
    comp: Vec<u32>,
    shown: Vec<u32>,
    /// the screen must be redrawn completely (first frame, after the firmware drew on it)
    invalid: bool,
    cursor_at: Option<(i32, i32)>,
    tmp: Vec<u32>,
}

/// Never a converted pixel (those have a zero top byte): forces a row to be written.
const STALE: u32 = 0xff00_0000;
const BACKGROUND: u32 = 0x202020;

impl Screen {
    pub fn new(
        width: usize,
        height: usize,
        scale: usize,
        screen_w: usize,
        screen_h: usize,
    ) -> Screen {
        let scale = scale.max(1);
        Screen {
            width,
            height,
            scale,
            ox: screen_w.saturating_sub(width * scale) / 2,
            oy: screen_h.saturating_sub(height * scale) / 2,
            screen_w,
            screen_h,
            words: Vec::new(),
            prev_words: Vec::new(),
            prev_lut: None,
            base: vec![0; width * height],
            comp: vec![0; width * height],
            shown: vec![STALE; width * height],
            invalid: true,
            cursor_at: None,
            tmp: Vec::new(),
        }
    }

    /// Workspace coordinates of a screen position (clamped to the workspace).
    pub fn to_workspace(&self, sx: i64, sy: i64) -> (i32, i32) {
        let x = (sx - self.ox as i64).div_euclid(self.scale as i64);
        let y = (sy - self.oy as i64).div_euclid(self.scale as i64);
        (
            x.clamp(0, self.width as i64 - 1) as i32,
            y.clamp(0, self.height as i64 - 1) as i32,
        )
    }

    pub fn screen_size(&self) -> (usize, usize) {
        (self.screen_w, self.screen_h)
    }

    /// Redraw everything on the next frame.
    pub fn invalidate(&mut self) {
        self.invalid = true;
    }

    /// Convert the scan lines of the display bitmap (`words`) that changed since the last
    /// call into `base`; the rows converted, if any. A new colour table converts everything.
    pub fn convert(&mut self, kind: display::DisplayKind, stride: usize, lut: &[u32; 256], invert: bool) -> Option<(usize, usize)> {
        let (w, h) = (self.width, self.height);
        let all = self.prev_lut != Some((*lut, invert)) || self.prev_words.len() != self.words.len();
        let mut rows: Option<(usize, usize)> = None;
        for y in 0..h {
            let line = y * stride..((y + 1) * stride).min(self.words.len());
            if line.start >= line.end {
                break;
            }
            if !all && self.words[line.clone()] == self.prev_words[line.clone()] {
                continue;
            }
            display::convert(kind, w, 1, stride, &self.words[line.clone()], lut, invert, &mut self.base[y * w..(y + 1) * w]);
            rows = Some(rows.map_or((y, y + 1), |(a, _)| (a, y + 1)));
        }
        self.prev_lut = Some((*lut, invert));
        std::mem::swap(&mut self.prev_words, &mut self.words);
        rows
    }

    /// Compose and show a frame: rows `changed` of `base` (from convert) and wherever the
    /// pointer was and is. `overlay` draws over the workspace (a dialog).
    pub fn frame(&mut self, sink: &dyn Sink, cursor: Option<(Cursor, i32, i32)>, overlay: Option<Overlay>, changed: Option<(usize, usize)>) {
        let (w, h) = (self.width, self.height);
        // a dialog is drawn over every row (it is modal: the cost does not matter)
        let (y0, y1) = if self.invalid || overlay.is_some() {
            (0, h)
        } else {
            let mut r: Option<(i32, i32)> = changed.map(|(a, b)| (a as i32, b as i32));
            for p in [self.cursor_at, cursor.map(|c| (c.1, c.2))]
                .into_iter()
                .flatten()
            {
                let (_, a, _, b) = cursor_rows(p.0, p.1);
                r = Some(r.map_or((a, b), |(c, d)| (c.min(a), d.max(b))));
            }
            match r {
                Some((a, b)) => (a.clamp(0, h as i32) as usize, b.clamp(0, h as i32) as usize),
                None => return,
            }
        };
        if y0 >= y1 {
            return;
        }
        self.comp[y0 * w..y1 * w].copy_from_slice(&self.base[y0 * w..y1 * w]);
        if let Some(o) = overlay {
            o(&mut self.comp, w, h);
        }
        if let Some((c, x, y)) = cursor {
            draw_cursor(&mut self.comp, w, h, c, x, y);
        }
        self.cursor_at = cursor.map(|c| (c.1, c.2));
        if self.invalid {
            self.invalid = false;
            self.shown.fill(STALE);
            self.borders(sink);
        }
        self.present(sink, y0, y1);
    }

    fn borders(&self, sink: &dyn Sink) {
        let (ww, wh) = (self.width * self.scale, self.height * self.scale);
        let (sw, sh) = (self.screen_w, self.screen_h);
        sink.fill(BACKGROUND, 0, 0, sw, self.oy);
        sink.fill(
            BACKGROUND,
            0,
            self.oy + wh,
            sw,
            sh.saturating_sub(self.oy + wh),
        );
        sink.fill(BACKGROUND, 0, self.oy, self.ox, wh);
        sink.fill(
            BACKGROUND,
            self.ox + ww,
            self.oy,
            sw.saturating_sub(self.ox + ww),
            wh,
        );
    }

    /// Write the changed parts of rows [y0, y1).
    fn present(&mut self, sink: &dyn Sink, y0: usize, y1: usize) {
        let w = self.width;
        // the band of consecutive changed rows being collected: (first row, x0, x1)
        let mut band: Option<(usize, usize, usize)> = None;
        for y in y0..=y1 {
            let changed = if y < y1 {
                let (new, old) = (
                    &self.comp[y * w..(y + 1) * w],
                    &mut self.shown[y * w..(y + 1) * w],
                );
                if new == old {
                    None
                } else {
                    let a = (0..w).find(|&x| new[x] != old[x]).unwrap();
                    let b = (0..w).rfind(|&x| new[x] != old[x]).unwrap() + 1;
                    old[a..b].copy_from_slice(&new[a..b]);
                    Some((a, b))
                }
            } else {
                None
            };
            match (changed, band) {
                (Some((a, b)), Some((first, x0, x1))) => band = Some((first, x0.min(a), x1.max(b))),
                (Some((a, b)), None) => band = Some((y, a, b)),
                (None, Some((first, x0, x1))) => {
                    self.blt(sink, x0, first, x1 - x0, y - first);
                    band = None;
                }
                (None, None) => {}
            }
        }
    }

    fn blt(&mut self, sink: &dyn Sink, x: usize, y: usize, w: usize, h: usize) {
        let s = self.scale;
        if s == 1 {
            sink.blt(&self.comp, self.width, x, y, self.ox + x, self.oy + y, w, h);
            return;
        }
        self.tmp.clear();
        for row in y..y + h {
            let line = &self.comp[row * self.width + x..row * self.width + x + w];
            let start = self.tmp.len();
            for &p in line {
                for _ in 0..s {
                    self.tmp.push(p);
                }
            }
            for _ in 1..s {
                self.tmp.extend_from_within(start..start + w * s);
            }
        }
        sink.blt(
            &self.tmp,
            w * s,
            0,
            0,
            self.ox + x * s,
            self.oy + y * s,
            w * s,
            h * s,
        );
    }
}

fn draw_cursor(out: &mut [u32], w: usize, h: usize, c: Cursor, x: i32, y: i32) {
    match c {
        Cursor::Pilot { pattern, ink } => display::draw_cursor(out, w, h, &pattern, x, y, ink),
        Cursor::Mp(mp) => display::draw_mp_cursor(out, w, h, mp, x, y),
        Cursor::Arrow => {
            display::draw_cursor(out, w, h, &ARROW_MASK, x, y, 0xffffff);
            display::draw_cursor(out, w, h, &ARROW_INK, x, y, 0x000000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Rec(RefCell<Vec<(usize, usize, usize, usize)>>);
    impl Sink for Rec {
        fn blt(
            &self,
            _: &[u32],
            _: usize,
            _: usize,
            _: usize,
            dx: usize,
            dy: usize,
            w: usize,
            h: usize,
        ) {
            self.0.borrow_mut().push((dx, dy, w, h));
        }
        fn fill(&self, _: u32, _: usize, _: usize, _: usize, _: usize) {}
    }

    #[test]
    fn only_changes_are_written() {
        let mut s = Screen::new(100, 50, 1, 120, 50);
        let rec = Rec::default();
        s.frame(&rec, None, None, Some((0, 50)));
        // the first frame writes everything (centred: 10 pixels in)
        assert_eq!(rec.0.borrow().as_slice(), &[(10, 0, 100, 50)]);
        rec.0.borrow_mut().clear();
        s.frame(&rec, None, None, Some((0, 50)));
        assert!(rec.0.borrow().is_empty());
        s.base[20 * 100 + 30] = 0x123456;
        s.base[21 * 100 + 60] = 0x123456;
        s.frame(&rec, None, None, Some((0, 50)));
        assert_eq!(rec.0.borrow().as_slice(), &[(40, 20, 31, 2)]);
        rec.0.borrow_mut().clear();
        // a cursor: only its rows are looked at, only its pixels written
        let c = Cursor::Pilot {
            pattern: [0x8000; 16],
            ink: 0xffffff,
        };
        s.frame(&rec, Some((c, 5, 5)), None, None);
        assert_eq!(rec.0.borrow().as_slice(), &[(15, 5, 1, 16)]);
        rec.0.borrow_mut().clear();
        s.frame(&rec, Some((c, 6, 5)), None, None);
        assert_eq!(rec.0.borrow().as_slice(), &[(15, 5, 2, 16)]);
    }

    #[test]
    fn scaled_positions() {
        let s = Screen::new(100, 50, 2, 300, 100);
        assert_eq!((s.ox, s.oy), (50, 0));
        assert_eq!(s.to_workspace(50, 0), (0, 0));
        assert_eq!(s.to_workspace(249, 99), (99, 49));
        assert_eq!(s.to_workspace(0, 500), (0, 49));
    }
}
