//! Windows-style INI file handling for GVWIN.INI (case-insensitive sections and keys,
//! `;` comments, order-preserving so the file can be rewritten like the original did).
use std::collections::HashMap;

#[derive(Default, Clone, Debug)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        let mut cur: Option<usize> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            if line.starts_with('[') {
                if let Some(end) = line.find(']') {
                    let name = line[1..end].trim().to_string();
                    cur = Some(ini.section_index_or_insert(&name));
                }
                continue;
            }
            if let (Some(idx), Some(eq)) = (cur, line.find('=')) {
                let k = line[..eq].trim().to_string();
                let mut v = line[eq + 1..].trim().to_string();
                // GVWin's own defaults file has trailing ";comment" annotations on some values
                if let Some(sc) = v.find(" ;") {
                    v.truncate(sc);
                    v = v.trim().to_string();
                }
                let sec = &mut ini.sections[idx].1;
                match sec.iter_mut().find(|(kk, _)| kk.eq_ignore_ascii_case(&k)) {
                    Some(e) => e.1 = v,
                    None => sec.push((k, v)),
                }
            }
        }
        ini
    }

    pub fn load(path: &std::path::Path) -> std::io::Result<Ini> {
        let bytes = std::fs::read(path)?;
        Ok(Ini::parse(&String::from_utf8_lossy(&bytes)))
    }

    fn section_index_or_insert(&mut self, name: &str) -> usize {
        if let Some(i) = self
            .sections
            .iter()
            .position(|(n, _)| n.eq_ignore_ascii_case(name))
        {
            return i;
        }
        self.sections.push((name.to_string(), Vec::new()));
        self.sections.len() - 1
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.sections
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(section))?
            .1
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub fn get_or<'a>(&'a self, section: &str, key: &str, default: &'a str) -> &'a str {
        self.get(section, key).unwrap_or(default)
    }

    pub fn get_int(&self, section: &str, key: &str, default: i64) -> i64 {
        self.get(section, key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
    }

    pub fn get_bool(&self, section: &str, key: &str, default: bool) -> bool {
        match self
            .get(section, key)
            .map(|v| v.trim().to_ascii_uppercase())
        {
            Some(v) if v == "TRUE" || v == "1" || v == "YES" || v == "ON" => true,
            Some(v) if v == "FALSE" || v == "0" || v == "NO" || v == "OFF" => false,
            _ => default,
        }
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let idx = self.section_index_or_insert(section);
        let sec = &mut self.sections[idx].1;
        match sec.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
            Some(e) => e.1 = value.to_string(),
            None => sec.push((key.to_string(), value.to_string())),
        }
    }

    pub fn section(&self, section: &str) -> HashMap<String, String> {
        self.sections
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(section))
            .map(|(_, kv)| {
                kv.iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn section_entries(&self, section: &str) -> Vec<(String, String)> {
        self.sections
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(section))
            .map(|(_, kv)| kv.clone())
            .unwrap_or_default()
    }

    pub fn to_string(&self) -> String {
        let mut s = String::new();
        for (name, kv) in &self.sections {
            s.push_str(&format!("[{name}]\r\n"));
            for (k, v) in kv {
                s.push_str(&format!("{k}={v}\r\n"));
            }
            s.push_str("\r\n");
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parse_and_query() {
        let ini = Ini::parse("[GVWin]\r\nnRealPages=8192\r\n; c\r\n[Window]\r\nFullScreen=TRUE\r\nAdv=1048576 ;comment\r\n");
        assert_eq!(ini.get_int("gvwin", "NREALPAGES", 0), 8192);
        assert!(ini.get_bool("window", "fullscreen", false));
        assert_eq!(ini.get("Window", "Adv"), Some("1048576"));
    }
}
