//! What PC File Access is about to destroy, kept. GlobalView can ask it to delete a file
//! (command 6: also the second half of a Move) or to replace one (command 0xa), and PCFILACC
//! did so for good. Here a deleted file moves to `DELETED\<date>` in the GVWin directory and a
//! file about to be replaced is copied there first; when neither works the request fails and
//! the file stays as it is. Every deletion and replacement is a line of `DELETED\LOG.TXT`.
//!
//! `[files] keep_deleted = false` goes back to deleting for good (the log is still written).
//! Nothing is ever removed from the directory here; a file deleted from inside it is gone.
//!
//! The log also tells what led to a loss: the requests before a deletion or replacement, and
//! the files of a folder that are missing from a listing although no request removed them
//! (GlobalView lists the whole folder before and after each copy to it).
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The directory's name in the GVWin directory.
pub const DIR: &str = "DELETED";
pub const LOG: &str = "LOG.TXT";

#[derive(Clone, Debug)]
pub struct Keep {
    dir: PathBuf,
    files: bool,
    seen: Rc<RefCell<Seen>>,
}

/// Requests remembered for the log.
const REQUESTS: usize = 40;

/// What the connections (they share it) have asked for and been shown.
#[derive(Debug, Default)]
struct Seen {
    /// the latest requests that are not in the log yet
    requests: VecDeque<String>,
    /// the names in each folder when it was last listed, less those deleted by request since
    folders: HashMap<PathBuf, BTreeSet<String>>,
}

/// UTC date and time of now: ("2026-12-21", "20:06:28").
fn now() -> (String, String) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    // civil-from-days (H. Hinnant)
    let z = (secs / 86400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let s = secs % 86400;
    (format!("{y:04}-{m:02}-{d:02}"), format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60))
}

/// Copy with the modification time; an incomplete copy is removed and is an error.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let meta = std::fs::metadata(from)?;
    let done = std::fs::copy(from, to).and_then(|n| {
        if n == meta.len() && std::fs::metadata(to)?.len() == n {
            Ok(())
        } else {
            Err(io::Error::other("incomplete copy"))
        }
    });
    if let Err(e) = done {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    if let (Ok(t), Ok(f)) = (meta.modified(), std::fs::File::options().write(true).open(to)) {
        let _ = f.set_modified(t);
    }
    Ok(())
}

impl Keep {
    /// `gvwin_dir`: where the directory goes; `files`: keep the files, not only the log.
    pub fn new(gvwin_dir: &Path, files: bool) -> Keep {
        Keep { dir: gvwin_dir.join(DIR), files, seen: Default::default() }
    }

    /// Remember a request for the log.
    pub fn request(&self, text: String) {
        let mut s = self.seen.borrow_mut();
        if s.requests.len() == REQUESTS {
            s.requests.pop_front();
        }
        s.requests.push_back(format!("{}Z {text}", now().1));
    }

    /// The whole folder `dir` was listed as `names`: log the files that have gone since the last
    /// time without a request for it.
    pub fn listed(&self, dir: &Path, names: BTreeSet<String>) {
        let gone: Vec<String> = match self.seen.borrow_mut().folders.insert(dir.to_path_buf(), names.clone()) {
            Some(old) => old.difference(&names).cloned().collect(),
            None => return,
        };
        for n in gone {
            self.log("gone, but not by a request from GlobalView", &dir.join(n), None);
        }
    }

    /// `p` was deleted by request.
    fn forget(&self, p: &Path) {
        if let (Some(d), Some(n)) = (p.parent(), p.file_name()) {
            if let Some(f) = self.seen.borrow_mut().folders.get_mut(d) {
                f.remove(&*n.to_string_lossy());
            }
        }
    }

    /// A file in the directory itself is not kept a second time.
    fn inside(&self, p: &Path) -> bool {
        let full = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        full(p).starts_with(full(&self.dir))
    }

    /// An unused name for `p` in today's directory.
    fn slot(&self, p: &Path) -> io::Result<PathBuf> {
        let dir = self.dir.join(now().0);
        std::fs::create_dir_all(&dir)?;
        let name = p.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy().to_string();
        // the number goes before the extension, so that the file still opens
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => name.split_at(i),
            _ => (name.as_str(), ""),
        };
        let mut to = dir.join(&name);
        let mut n = 2;
        while std::fs::symlink_metadata(&to).is_ok() {
            to = dir.join(format!("{stem}~{n}{ext}"));
            n += 1;
        }
        Ok(to)
    }

    fn log(&self, what: &str, p: &Path, kept: Option<&Path>) {
        let (date, time) = now();
        let kept = kept.map(|k| format!(" -> {}", k.display())).unwrap_or_default();
        let line = format!("{date} {time}Z {what}: {}{kept}", p.display());
        eprintln!("pc file access: {line}");
        // the requests that led here, once
        let before: String = self.seen.borrow_mut().requests.drain(..).map(|r| format!("    {r}\r\n")).collect();
        let r = std::fs::create_dir_all(&self.dir)
            .and_then(|_| std::fs::File::options().create(true).append(true).open(self.dir.join(LOG)))
            .and_then(|mut f| f.write_all(format!("{before}{line}\r\n").as_bytes()));
        if let Err(e) = r {
            eprintln!("pc file access: {}: {e}", self.dir.join(LOG).display());
        }
    }

    /// Delete `p` as GlobalView asked. `read`: the same connection read the file before, as a
    /// Move does. On an error `p` is still there.
    pub fn delete(&self, p: &Path, read: bool) -> io::Result<()> {
        let what = if read { "deleted after being read (moved?)" } else { "deleted" };
        if !self.files || self.inside(p) {
            std::fs::remove_file(p)?;
            self.forget(p);
            self.log(what, p, None);
            return Ok(());
        }
        let to = self.slot(p)?;
        if std::fs::rename(p, &to).is_err() {
            // another volume
            copy(p, &to)?;
            if let Err(e) = std::fs::remove_file(p) {
                let _ = std::fs::remove_file(&to);
                return Err(e);
            }
        }
        self.forget(p);
        self.log(what, p, Some(&to));
        Ok(())
    }

    /// Call before `p`, an existing file, is truncated; on an error it must not be.
    pub fn replace(&self, p: &Path) -> io::Result<()> {
        if !self.files || self.inside(p) || std::fs::metadata(p)?.len() == 0 {
            self.log("replaced", p, None);
            return Ok(());
        }
        let to = self.slot(p)?;
        copy(p, &to)?;
        self.log("replaced", p, Some(&to));
        Ok(())
    }

    /// An empty directory was removed.
    pub fn removed_dir(&self, p: &Path) {
        self.forget(p);
        self.log("removed the empty directory", p, None);
    }
}
