//! Read or set the host clipboard (testing the Cut & Paste service):
//! `clip get` prints the text; `clip set TEXT` owns the clipboard until killed (X11).
fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let mut cb = arboard::Clipboard::new().expect("clipboard");
    match a.first().map(String::as_str) {
        Some("get") => match cb.get_text() {
            Ok(t) => println!("{t}"),
            Err(e) => eprintln!("clip: {e}"),
        },
        Some("set") => {
            let t = a[1..].join(" ");
            #[cfg(target_os = "linux")]
            {
                use arboard::SetExtLinux;
                cb.set().wait().text(t).expect("set");
            }
            #[cfg(not(target_os = "linux"))]
            cb.set_text(t).expect("set");
        }
        _ => eprintln!("usage: clip get | clip set TEXT"),
    }
}
