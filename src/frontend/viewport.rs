//! The window onto the workspace. GVWMAIN's window could be made smaller than the workspace;
//! it then showed scroll bars and scrolled the view (0x13bf4: WM_HSCROLL / WM_VSCROLL,
//! SetScrollPos, InvalidateRect). The host's own scroll bars are used where the front end can
//! put them on the window (hostwin: Windows' window scroll bars, macOS NSScrollers); where it
//! cannot (X11 has no scroll bar of its own) they are drawn here: a 16-pixel bar on the right
//! and at the bottom when the workspace does not fit, with a thumb to drag and the track to
//! page. The mouse wheel scrolls in both cases (with Shift: sideways).
pub const BAR: usize = 16;
const TRACK: u32 = 0xc0c0c0;
const THUMB: u32 = 0x808080;
const EDGE: u32 = 0x404040;
const BACKGROUND: u32 = 0x808080;

pub struct Viewport {
    /// scroll position (content pixels)
    pub sx: usize,
    pub sy: usize,
    /// dragging a thumb: (vertical, pointer offset into the thumb)
    drag: Option<(bool, i32)>,
    /// the room a bar takes inside the window (0: the host's bars are outside the client area)
    bar: usize,
    /// the bars are drawn (and clicked) here, not by the host
    drawn: bool,
}

impl Default for Viewport {
    fn default() -> Self {
        Viewport { sx: 0, sy: 0, drag: None, bar: BAR, drawn: true }
    }
}

/// What fits: (view width, view height, horizontal bar, vertical bar).
fn layout_with(bar: usize, ww: usize, wh: usize, cw: usize, ch: usize) -> (usize, usize, bool, bool) {
    let mut h = ww < cw;
    let mut v = wh < ch;
    // a bar takes room from the other direction
    if h && !v && wh.saturating_sub(bar) < ch {
        v = true;
    }
    if v && !h && ww.saturating_sub(bar) < cw {
        h = true;
    }
    (ww - if v { bar.min(ww) } else { 0 }, wh - if h { bar.min(wh) } else { 0 }, h, v)
}

#[cfg(test)]
fn layout(ww: usize, wh: usize, cw: usize, ch: usize) -> (usize, usize, bool, bool) {
    layout_with(BAR, ww, wh, cw, ch)
}

/// Thumb (start, length) on a track of `track` pixels for `view` of `total`.
fn thumb(track: usize, view: usize, total: usize, pos: usize) -> (usize, usize) {
    if total == 0 || track == 0 {
        return (0, track);
    }
    let len = (track * view / total).clamp(BAR.min(track), track);
    let room = track - len;
    let max = total.saturating_sub(view);
    (if max == 0 { 0 } else { room * pos / max }, len)
}

impl Viewport {
    /// The host shows the scroll bars; each takes `bar` pixels of the window (0 when they lie
    /// outside the client area, as Windows' window scroll bars do).
    pub fn native(bar: usize) -> Viewport {
        Viewport { bar, drawn: false, ..Viewport::default() }
    }

    fn layout(&self, ww: usize, wh: usize, cw: usize, ch: usize) -> (usize, usize, bool, bool) {
        layout_with(self.bar, ww, wh, cw, ch)
    }

    /// The view (width, height) and which bars are needed, for the host's bars.
    pub fn bars(&mut self, ww: usize, wh: usize, cw: usize, ch: usize) -> (usize, usize, bool, bool) {
        self.clamp(ww, wh, cw, ch);
        self.layout(ww, wh, cw, ch)
    }

    /// Scroll to (x, y) as the host's bars ask (None: that bar was not moved).
    pub fn scroll_to(&mut self, x: Option<usize>, y: Option<usize>, ww: usize, wh: usize, cw: usize, ch: usize) {
        if let Some(x) = x {
            self.sx = x;
        }
        if let Some(y) = y {
            self.sy = y;
        }
        self.clamp(ww, wh, cw, ch);
    }

    fn clamp(&mut self, ww: usize, wh: usize, cw: usize, ch: usize) {
        let (vw, vh, ..) = self.layout(ww, wh, cw, ch);
        self.sx = self.sx.min(cw.saturating_sub(vw));
        self.sy = self.sy.min(ch.saturating_sub(vh));
    }

    /// The frame for a `ww` x `wh` window from `cw` x `ch` content.
    pub fn compose(&mut self, content: &[u32], cw: usize, ch: usize, out: &mut Vec<u32>, ww: usize, wh: usize) {
        self.clamp(ww, wh, cw, ch);
        let (vw, vh, hb, vb) = self.layout(ww, wh, cw, ch);
        let (hb, vb) = (hb && self.drawn, vb && self.drawn);
        out.clear();
        out.resize(ww * wh, BACKGROUND);
        let w = vw.min(cw.saturating_sub(self.sx));
        for y in 0..vh.min(ch.saturating_sub(self.sy)) {
            let src = (self.sy + y) * cw + self.sx;
            out[y * ww..y * ww + w].copy_from_slice(&content[src..src + w]);
        }
        let mut rect = |x0: usize, y0: usize, w: usize, h: usize, c: u32| {
            for y in y0..(y0 + h).min(wh) {
                for x in x0..(x0 + w).min(ww) {
                    out[y * ww + x] = c;
                }
            }
        };
        if vb {
            rect(vw, 0, BAR, vh, TRACK);
            rect(vw, 0, 1, vh, EDGE);
            let (s, l) = thumb(vh, vh, ch, self.sy);
            rect(vw + 2, s + 1, BAR - 4, l.saturating_sub(2), THUMB);
        }
        if hb {
            rect(0, vh, vw, BAR, TRACK);
            rect(0, vh, vw, 1, EDGE);
            let (s, l) = thumb(vw, vw, cw, self.sx);
            rect(s + 1, vh + 2, l.saturating_sub(2), BAR - 4, THUMB);
        }
        if hb && vb {
            rect(vw, vh, BAR, BAR, TRACK);
        }
    }

    /// Window point -> content point (None over the scroll bars).
    pub fn to_content(&self, x: f32, y: f32, ww: usize, wh: usize, cw: usize, ch: usize) -> Option<(usize, usize)> {
        let (vw, vh, ..) = self.layout(ww, wh, cw, ch);
        let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
        (x < vw && y < vh).then(|| ((x + self.sx).min(cw.saturating_sub(1)), (y + self.sy).min(ch.saturating_sub(1))))
    }

    /// Whether a window point is over either scroll bar's strip.
    pub fn on_bar(&self, x: f32, y: f32, ww: usize, wh: usize, cw: usize, ch: usize) -> bool {
        let (vw, vh, hb, vb) = self.layout(ww, wh, cw, ch);
        let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
        (vb && x >= vw && x < vw + self.bar && y < wh) || (hb && y >= vh && y < vh + self.bar && x < ww)
    }

    /// Content point -> window point (for pointer warps).
    pub fn to_window(&self, x: usize, y: usize) -> (i32, i32) {
        (x as i32 - self.sx as i32, y as i32 - self.sy as i32)
    }

    /// The pointer and left button over the window: returns true when the scroll bars take
    /// them (the workspace does not see the click).
    pub fn mouse(&mut self, x: f32, y: f32, down: bool, pressed: bool, ww: usize, wh: usize, cw: usize, ch: usize) -> bool {
        if !self.drawn {
            return false;
        }
        let (vw, vh, hb, vb) = self.layout(ww, wh, cw, ch);
        let (xi, yi) = (x as i32, y as i32);
        if !down {
            let was = self.drag.take().is_some();
            return was;
        }
        if let Some((vertical, grab)) = self.drag {
            if vertical {
                let (_, l) = thumb(vh, vh, ch, self.sy);
                let room = vh.saturating_sub(l).max(1) as i32;
                self.sy = ((yi - grab).clamp(0, room) as usize * ch.saturating_sub(vh)) / room as usize;
            } else {
                let (_, l) = thumb(vw, vw, cw, self.sx);
                let room = vw.saturating_sub(l).max(1) as i32;
                self.sx = ((xi - grab).clamp(0, room) as usize * cw.saturating_sub(vw)) / room as usize;
            }
            self.clamp(ww, wh, cw, ch);
            return true;
        }
        if !pressed {
            return false;
        }
        if vb && xi >= vw as i32 && yi < vh as i32 {
            let (s, l) = thumb(vh, vh, ch, self.sy);
            let y = yi as usize;
            if y < s {
                self.sy = self.sy.saturating_sub(vh);
            } else if y >= s + l {
                self.sy += vh;
            } else {
                self.drag = Some((true, yi - s as i32));
            }
            self.clamp(ww, wh, cw, ch);
            return true;
        }
        if hb && yi >= vh as i32 && xi < vw as i32 {
            let (s, l) = thumb(vw, vw, cw, self.sx);
            let x = xi as usize;
            if x < s {
                self.sx = self.sx.saturating_sub(vw);
            } else if x >= s + l {
                self.sx += vw;
            } else {
                self.drag = Some((false, xi - s as i32));
            }
            self.clamp(ww, wh, cw, ch);
            return true;
        }
        xi >= vw as i32 || yi >= vh as i32
    }

    /// Mouse wheel: scroll by lines of 48 pixels (vertical, or sideways with Shift).
    pub fn wheel(&mut self, dy: f32, sideways: bool, ww: usize, wh: usize, cw: usize, ch: usize) {
        let step = (dy.abs() * 48.0) as usize;
        let p = if sideways { &mut self.sx } else { &mut self.sy };
        *p = if dy > 0.0 { p.saturating_sub(step) } else { *p + step };
        self.clamp(ww, wh, cw, ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling() {
        let (cw, ch) = (100, 80);
        let content: Vec<u32> = (0..cw * ch).map(|i| i as u32).collect();
        let mut v = Viewport::default();
        let mut out = Vec::new();
        // fits: no bars, the content at the top left
        v.compose(&content, cw, ch, &mut out, 120, 90);
        assert_eq!(out[0], 0);
        assert_eq!(out[119], BACKGROUND);
        // smaller: both bars, scrolled with the wheel
        let (ww, wh) = (60, 50);
        v.wheel(-1.0, false, ww, wh, cw, ch);
        v.compose(&content, cw, ch, &mut out, ww, wh);
        let (vw, vh, hb, vb) = layout(ww, wh, cw, ch);
        assert!(hb && vb);
        assert_eq!((vw, vh), (44, 34));
        assert_eq!(v.sy, ch - vh);
        assert_eq!(out[0], (v.sy * cw) as u32);
        assert_eq!(v.to_content(1.0, 1.0, ww, wh, cw, ch), Some((1, v.sy + 1)));
        assert_eq!(v.to_content(50.0, 1.0, ww, wh, cw, ch), None);
        // paging the horizontal track: one view to the right
        assert!(v.mouse(40.0, 45.0, true, true, ww, wh, cw, ch));
        assert_eq!(v.sx, vw);
    }

    #[test]
    fn host_bars() {
        let (cw, ch) = (100, 80);
        let content: Vec<u32> = (0..cw * ch).map(|i| i as u32).collect();
        // Windows: the bars lie outside the client area, so the whole window is the view
        let mut v = Viewport::native(0);
        let (ww, wh) = (60, 50);
        assert_eq!(v.bars(ww, wh, cw, ch), (60, 50, true, true));
        v.scroll_to(Some(1000), Some(7), ww, wh, cw, ch);
        assert_eq!((v.sx, v.sy), (cw - ww, 7));
        let mut out = Vec::new();
        v.compose(&content, cw, ch, &mut out, ww, wh);
        // nothing drawn over the content, and the drawn bars take no clicks
        assert_eq!(out[(wh - 1) * ww + ww - 1], ((7 + wh - 1) * cw + cw - 1) as u32);
        assert!(!v.mouse(59.0, 49.0, true, true, ww, wh, cw, ch));
        assert_eq!(v.to_content(59.0, 49.0, ww, wh, cw, ch), Some((cw - 1, 7 + wh - 1)));
        // macOS: the scrollers cover a strip of the window that the view leaves free
        let mut v = Viewport::native(15);
        assert_eq!(v.bars(ww, wh, cw, ch), (45, 35, true, true));
        assert_eq!(v.to_content(50.0, 10.0, ww, wh, cw, ch), None);
        assert!(v.on_bar(50.0, 10.0, ww, wh, cw, ch));
        assert!(v.on_bar(10.0, 40.0, ww, wh, cw, ch));
        assert!(!v.on_bar(10.0, 10.0, ww, wh, cw, ch));
    }
}
