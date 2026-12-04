//! GVWin Setup package descriptions (PACKDESC.TXT): packages, groups and modules with the
//! commands Setup executes for each module.
//!
//! Commands used by the install: `installfile <chunk>` (pre-built volume chunk, gv0000NN.dat),
//! `Data User <file>` (fetch a serialized file), `DecodeRename Fetch User <file> <name>`
//! (fetch and rename). Other commands (`Fetch User BWSGUAM.BOO`, `SET BOOT ...`, deletes) are
//! kept as text.
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Module {
    pub package: String,
    pub group: String,
    pub name: String,
    pub commands: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Install(String),
    Fetch(String, Option<String>),
    /// `Fetch User <file>`: a new boot file (InstallBootFile on an existing disk)
    BootFile(String),
}

impl Module {
    pub fn actions(&self) -> Vec<Action> {
        let mut out = Vec::new();
        for c in &self.commands {
            let t: Vec<&str> = c.split_whitespace().collect();
            if t.is_empty() {
                continue;
            }
            if t[0].eq_ignore_ascii_case("installfile") && t.len() > 1 {
                out.push(Action::Install(t[1].to_string()));
            } else if t.len() >= 3 && t[0] == "Data" && t[1] == "User" {
                out.push(Action::Fetch(t[2].to_string(), None));
            } else if t.len() == 3 && t[0] == "Fetch" && t[1] == "User" {
                out.push(Action::BootFile(t[2].to_string()));
            } else if t.len() >= 5 && t[0] == "DecodeRename" && t[1] == "Fetch" && t[2] == "User" {
                out.push(Action::Fetch(t[3].to_string(), Some(t[4..].join(" "))));
            }
        }
        out
    }
}

/// Parse PACKDESC.TXT (latin-1).
pub fn parse(text: &[u8]) -> Vec<Module> {
    let text: String = text.iter().map(|&b| b as char).collect();
    let mut mods: Vec<Module> = Vec::new();
    let (mut package, mut group) = (String::new(), String::new());
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("COMMENT") {
            continue;
        }
        let (kw, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match kw {
            "PACKAGE" => package = rest.trim().to_string(),
            "GROUP" => group = rest.trim().to_string(),
            "MODULE" => mods.push(Module {
                package: package.clone(),
                group: group.clone(),
                name: rest.trim().to_string(),
                commands: Vec::new(),
            }),
            _ => {
                if let Some(m) = mods.last_mut() {
                    m.commands.push(line.to_string());
                }
            }
        }
    }
    mods
}

/// Find a file of a package directory by its real name: the CD keeps compressed files under
/// their DOS "_" names (NAME.EX_ for NAME.EXE, NAME._ for NAME).
pub fn resolve(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().to_ascii_uppercase(),
                e.path(),
            )
        })
        .collect();
    let find = |n: &str| entries.iter().find(|(f, _)| f == n).map(|(_, p)| p.clone());
    let n = name.to_ascii_uppercase();
    if let Some(p) = find(&n) {
        return Some(p);
    }
    let cand = match n.rsplit_once('.') {
        None => format!("{n}._"),
        Some((_, ext)) if ext.len() < 3 => format!("{n}_"),
        Some(_) => format!("{}_", &n[..n.len() - 1]),
    };
    find(&cand)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_modules() {
        let t = b"COMMENT x\nPACKAGE WORKSPLS WorksPlus\n    GROUP GV Workspace\n        MODULE Workspace Essentials\n            installfile gv000001.dat\n            Data User 1BASDIR.MES\n            DecodeRename Fetch User 1KEYPAD.BTY Keypad.geometry\n        MODULE Other\n            Data User X.Y\n";
        let m = parse(t);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].group, "GV Workspace");
        assert_eq!(
            m[0].actions(),
            vec![
                Action::Install("gv000001.dat".into()),
                Action::Fetch("1BASDIR.MES".into(), None),
                Action::Fetch("1KEYPAD.BTY".into(), Some("Keypad.geometry".into()))
            ]
        );
    }
}
