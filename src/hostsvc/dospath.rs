//! DOS paths (as Pilot's PC services send them, e.g. `C:\GVWIN\README.TXT`) to host paths.
//! On Windows they are used as they are. Elsewhere each drive letter maps to a host directory:
//! config.toml `[drives]` `C = "/home/me"`; by default C: is the root of the file system,
//! Z: the user's home directory, the other letters unmapped.
//! On UEFI (bare metal) C: is the root of the volume GVWin was started from (the ESP).
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug, Default)]
pub struct Drives {
    map: HashMap<char, PathBuf>,
}

impl Drives {
    pub fn new(entries: impl IntoIterator<Item = (char, PathBuf)>) -> Drives {
        let mut map: HashMap<char, PathBuf> = entries
            .into_iter()
            .map(|(c, p)| (c.to_ascii_uppercase(), p))
            .collect();
        if cfg!(target_os = "uefi") {
            // a path starting with \ is on the volume the program was loaded from
            map.entry('C').or_insert_with(|| PathBuf::from("\\"));
            return Drives { map };
        }
        // C: is the whole file system, so any host file has a DOS path
        if !cfg!(windows) && !map.contains_key(&'C') {
            map.insert('C', PathBuf::from("/"));
        }
        // and Z: the user's home directory (as in Wine)
        if !cfg!(windows) && !map.contains_key(&'Z') {
            if let Some(h) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
                map.insert('Z', PathBuf::from(h));
            }
        }
        Drives { map }
    }

    /// Host path for a DOS path; None if its drive is not mapped.
    pub fn host(&self, dos: &str) -> Option<PathBuf> {
        if cfg!(windows) {
            return Some(PathBuf::from(dos));
        }
        let b = dos.as_bytes();
        let (drive, rest) = if b.len() >= 2 && b[1] == b':' {
            ((b[0] as char).to_ascii_uppercase(), &dos[2..])
        } else {
            ('C', dos)
        };
        let mut p = self.map.get(&drive)?.clone();
        // as on DOS, ".." at the root of a drive stays there: never above the mapped directory
        let mut depth = 0usize;
        for part in rest
            .split(['\\', '/'])
            .filter(|s| !s.is_empty() && *s != ".")
        {
            if part == ".." {
                if depth > 0 {
                    p.pop();
                    depth -= 1;
                }
                continue;
            }
            p.push(find_case_insensitive(&p, part));
            depth += 1;
        }
        Some(p)
    }

    /// The DOS path of a host file: the mapped drive whose directory holds it (the deepest
    /// one if several do). None if no drive maps it.
    pub fn dos(&self, host: &std::path::Path) -> Option<String> {
        if cfg!(windows) {
            return Some(host.to_string_lossy().to_string());
        }
        let mut best: Option<(usize, char, std::path::PathBuf)> = None;
        for (&c, root) in &self.map {
            if let Ok(rel) = host.strip_prefix(root) {
                let depth = root.components().count();
                if best.as_ref().map_or(true, |b| depth > b.0) {
                    best = Some((depth, c, rel.to_path_buf()));
                }
            }
        }
        let (_, c, rel) = best?;
        let parts: Vec<String> = rel
            .components()
            .map(|p| p.as_os_str().to_string_lossy().to_string())
            .collect();
        Some(format!("{c}:\\{}", parts.join("\\")))
    }

    pub fn drives(&self) -> Vec<char> {
        let mut v: Vec<char> = self.map.keys().copied().collect();
        v.sort();
        v
    }
}

/// DOS names are case-insensitive: use an existing entry that matches regardless of case.
fn find_case_insensitive(dir: &std::path::Path, name: &str) -> String {
    if dir.join(name).exists() {
        return name.to_string();
    }
    // a unique match regardless of case; with twins that differ only in case (impossible on
    // DOS) none is chosen, so no command can act on the wrong one
    let mut found = None;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.eq_ignore_ascii_case(name) {
                if found.is_some() {
                    return name.to_string();
                }
                found = Some(n);
            }
        }
    }
    found.unwrap_or_else(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map() {
        if cfg!(windows) {
            return;
        }
        let d = Drives::new([('d', PathBuf::from("/data"))]);
        assert_eq!(
            d.host(r"D:\X\..\Y\Z.TXT"),
            Some(PathBuf::from("/data/Y/Z.TXT"))
        );
        assert_eq!(d.host(r"Q:\A"), None);
        assert_eq!(
            d.dos(std::path::Path::new("/data/Y/Z.TXT")).as_deref(),
            Some(r"D:\Y\Z.TXT")
        );
        assert_eq!(
            d.dos(std::path::Path::new("/elsewhere/Z")).as_deref(),
            Some(r"C:\elsewhere\Z")
        );
        // ".." never climbs above the mapped directory, as DOS stops at the root
        assert_eq!(
            d.host(r"D:\..\..\etc\X"),
            Some(PathBuf::from("/data/etc/X"))
        );
        assert_eq!(d.host(r"D:\A\..\..\B"), Some(PathBuf::from("/data/B")));
    }
}
