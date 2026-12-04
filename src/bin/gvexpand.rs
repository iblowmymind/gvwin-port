//! Expand a tree of SZDD-compressed files: `gvexpand <src-dir> <dst-dir>`.
use std::{fs, path::Path};

fn walk(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            walk(&p, &dst.join(&name))?;
        } else {
            let data = fs::read(&p)?;
            match gvwin::szdd::expand(&data) {
                Some(out) => fs::write(dst.join(gvwin::szdd::expanded_name(&name, &data)), out)?,
                None => fs::write(dst.join(&name), data)?,
            }
        }
    }
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 3 {
        eprintln!("usage: gvexpand <src-dir> <dst-dir>");
        std::process::exit(2);
    }
    walk(Path::new(&a[1]), Path::new(&a[2])).expect("expand failed");
}
