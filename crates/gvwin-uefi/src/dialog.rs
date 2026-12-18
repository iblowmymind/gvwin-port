//! Message boxes drawn over the workspace (GVWMAIN used Windows message boxes): the
//! Terminate warning, messages GlobalView asks the window control service to show, errors.
use crate::font::Font;

pub struct Dialog {
    pub caption: String,
    pub lines: Vec<String>,
    pub buttons: Vec<&'static str>,
    pub selected: usize,
}

type Rect = (i32, i32, i32, i32);

/// Lines of at most `width` characters, broken at spaces where possible.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split(' ') {
            if !line.is_empty() && line.len() + 1 + word.len() > width {
                out.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
            while line.len() > width {
                // at a character boundary (a long word with non-ASCII text)
                let mut at = width;
                while !line.is_char_boundary(at) {
                    at -= 1;
                }
                let rest = line.split_off(at.max(line.chars().next().map_or(1, char::len_utf8)));
                out.push(std::mem::replace(&mut line, rest));
            }
        }
        out.push(line.trim_end().to_string());
    }
    out
}

impl Dialog {
    pub fn new(caption: &str, text: &str, buttons: Vec<&'static str>) -> Dialog {
        Dialog {
            caption: caption.to_string(),
            lines: wrap(text.trim_end(), 64),
            buttons,
            selected: 0,
        }
    }

    fn layout(&self, w: usize, h: usize, f: &Font) -> (Rect, Vec<Rect>) {
        let (fw, fh) = (f.width as i32, f.height as i32);
        let chars = self
            .lines
            .iter()
            .map(|l| l.len())
            .chain([self.caption.len() + 2])
            .max()
            .unwrap_or(0) as i32;
        let bw_button = fw * 10;
        let bw = (chars * fw + 4 * fw)
            .max(self.buttons.len() as i32 * (bw_button + fw * 2) + fw * 2)
            .min(w as i32 - 8)
            .max(1);
        let bh = (fh + 8 + fh + self.lines.len() as i32 * fh + fh + fh + 16 + fh)
            .min(h as i32 - 8)
            .max(1);
        let (bx, by) = ((w as i32 - bw) / 2, (h as i32 - bh) / 2);
        let n = self.buttons.len() as i32;
        let total = n * bw_button + (n - 1).max(0) * fw * 2;
        let buttons = (0..n)
            .map(|i| {
                (
                    bx + (bw - total) / 2 + i * (bw_button + fw * 2),
                    by + bh - fh - 16 - fh / 2,
                    bw_button,
                    fh + 12,
                )
            })
            .collect();
        ((bx, by, bw, bh), buttons)
    }

    pub fn draw(&self, buf: &mut [u32], w: usize, h: usize, f: &Font) {
        let ((bx, by, bw, bh), buttons) = self.layout(w, h, f);
        let fh = f.height as i32;
        let mut rect = |x: i32, y: i32, rw: i32, rh: i32, c: u32| {
            for yy in y.max(0)..(y + rh).min(h as i32) {
                for xx in x.max(0)..(x + rw).min(w as i32) {
                    buf[yy as usize * w + xx as usize] = c;
                }
            }
        };
        rect(bx + 4, by + 4, bw, bh, 0x404040);
        rect(bx - 1, by - 1, bw + 2, bh + 2, 0x000000);
        rect(bx, by, bw, bh, 0xffffff);
        rect(bx, by, bw, fh + 8, 0x000080);
        for (i, &(x, y, rw, rh)) in buttons.iter().enumerate() {
            let frame = if i == self.selected { 3 } else { 1 };
            rect(
                x - frame,
                y - frame,
                rw + 2 * frame,
                rh + 2 * frame,
                0x000000,
            );
            rect(x, y, rw, rh, 0xe0e0e0);
        }
        f.draw(
            buf,
            w,
            h,
            bx + f.width as i32,
            by + 4,
            &self.caption,
            0xffffff,
        );
        for (i, l) in self.lines.iter().enumerate() {
            let y = by + fh + 8 + fh + i as i32 * fh;
            f.draw(buf, w, h, bx + 2 * f.width as i32, y, l, 0x000000);
        }
        for (i, &(x, y, rw, rh)) in buttons.iter().enumerate() {
            let t = self.buttons[i];
            let tx = x + (rw - (t.len() * f.width) as i32) / 2;
            f.draw(buf, w, h, tx, y + (rh - fh) / 2, t, 0x000000);
        }
    }

    /// The button under workspace position (x, y).
    pub fn hit(&self, w: usize, h: usize, f: &Font, x: i32, y: i32) -> Option<usize> {
        let (_, buttons) = self.layout(w, h, f);
        buttons
            .iter()
            .position(|&(bx, by, bw, bh)| x >= bx && x < bx + bw && y >= by && y < by + bh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping() {
        assert_eq!(wrap("a bb ccc", 4), vec!["a bb", "ccc"]);
        assert_eq!(wrap("one\n\ntwo", 10), vec!["one", "", "two"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("abcéfg", 4), vec!["abc", "éfg"]);
    }

    #[test]
    fn buttons_are_hit() {
        let d = Dialog::new("T", "text", vec!["OK", "Cancel"]);
        let f = Font::blank();
        let (_, b) = d.layout(640, 480, &f);
        assert_eq!(d.hit(640, 480, &f, b[1].0 + 1, b[1].1 + 1), Some(1));
        assert_eq!(d.hit(640, 480, &f, 0, 0), None);
        let mut buf = vec![0u32; 640 * 480];
        d.draw(&mut buf, 640, 480, &f);
    }
}
