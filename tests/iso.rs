//! Uses the real GVWin CD images when present (GVWIN_MEDIA_DIR, default /home/user/media).
#[test]
fn read_gvwin_cds() {
    let dir = std::env::var("GVWIN_MEDIA_DIR").unwrap_or("/home/user/media".into());
    let p = std::path::Path::new(&dir).join("gv21.iso.gz");
    if !p.exists() {
        eprintln!("skipped: {} missing", p.display());
        return;
    }
    let mut img = gvwin::iso9660::open_path(&p).unwrap();
    assert!(img.entries.len() > 900);
    let e = img
        .entries
        .iter()
        .find(|e| e.path == "GVWORKS/PACKDESC.TXT")
        .unwrap()
        .clone();
    let txt = img.read(&e).unwrap();
    assert!(String::from_utf8_lossy(&txt).contains("PACKAGE WORKSPLS"));
}
