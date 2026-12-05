//! Dump a help file: internal files, fonts, topics as text.
use winhelp::{HlpFile, Item};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let h = HlpFile::open(&args[1]).unwrap();
    println!("title {:?} version 1.{} topics {} fonts {}", h.title, h.version_minor, h.topics.len(), h.fonts.len());
    println!("files {:?}", h.file_names());
    if args.len() > 2 && args[2] == "fonts" {
        for f in &h.fonts { println!("{f:?}"); }
        return;
    }
    if args.len() > 2 && args[2] == "check" {
        let (mut ok, mut bad) = (0, 0);
        for t in &h.topics { for p in &t.paragraphs { for it in &p.items {
            if let Item::LinkStart(winhelp::Link::Jump { hash, file: None } | winhelp::Link::Popup { hash, file: None }) = it {
                if h.topic_by_hash(*hash).is_some() { ok += 1 } else { bad += 1 }
            }
        }}}
        println!("links resolved {ok}, unresolved {bad}");
        for n in [0xc002u32, 0xc014, 0xc004] {
            println!("context {n:#x} -> {:?}", h.topic_by_number(n).map(|i| &h.topics[i].title));
        }
        println!("contents -> {:?}", h.topics[h.contents_topic()].title);
        let kw = h.keywords();
        println!("keywords {}: {:?}", kw.len(), kw.iter().take(5).map(|(k, t)| (k, t.iter().map(|&i| &h.topics[i].title).collect::<Vec<_>>())).collect::<Vec<_>>());
        for i in 0..60u16 { if let Some(f) = h.file(&format!("|bm{i}")) { println!("bm{i}: {:02x?} -> {:?}", &f[..f.len().min(40)], h.picture(i).map(|p| (p.width, p.height))); } }
        for i in 0..60u16 {
            if let Some(p) = h.picture(i) {
                for (x, y, w, hh, l) in &p.hotspots {
                    let to = match l {
                        winhelp::Link::Jump { hash, .. } | winhelp::Link::Popup { hash, .. } => h.topic_by_hash(*hash).map(|t| h.topics[t].title.clone()),
                        _ => None,
                    };
                    println!("bm{i} hotspot {x},{y} {w}x{hh} {l:?} -> {to:?}");
                }
            }
        }
        return;
    }
    let only: Option<usize> = args.get(2).and_then(|s| s.parse().ok());
    for (i, t) in h.topics.iter().enumerate() {
        if only.is_some_and(|o| o != i) { continue; }
        println!("== topic {i} @{:#x} {:?} macros {:?}", t.offset, t.title, t.macros);
        if only.is_none() && i > 3 && std::env::var_os("ALL").is_none() { continue; }
        for p in &t.paragraphs {
            let mut s = String::new();
            for it in &p.items {
                match it {
                    Item::Text(t) => s.push_str(t),
                    Item::Font(f) => s.push_str(&format!("{{f{f}}}")),
                    Item::LineBreak => s.push_str("\\n"),
                    Item::Tab => s.push('\t'),
                    Item::Picture { number, align } => s.push_str(&format!("{{bm{number}/{align}}}")),
                    Item::LinkStart(l) => s.push_str(&format!("{{{l:?}}}")),
                    Item::LinkEnd => s.push_str("{/}"),
                }
            }
            println!("  [{} li{} fi{}] {s}", p.align, p.left_indent, p.first_indent);
        }
    }
}
#[allow(dead_code)]
fn unused() {}
