//! `--selftest`: checks, on the machine itself, the PC services that run code of their own:
//! document conversion (MSLINK with the Word-for-Word filter DLLs in the 16-bit Windows
//! machine) and LaserJet printing to PDF. The results go to the log; GlobalView is not started.
use gvwin::hostsvc::mslink::MsLink;
use mesa::agents::StreamService;
use std::path::Path;

fn pad(mut b: Vec<u8>) -> Vec<u8> {
    b.resize((b.len() + 3) & !3, 0);
    b
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

/// One conversion through the MSLINK protocol: (status, result).
fn convert(
    dir: &Path,
    scratch: &Path,
    data: &[u8],
    from: &str,
    to: &str,
) -> Result<Vec<u8>, String> {
    let mut s = MsLink::with_scratch(dir.to_path_buf(), scratch.to_path_buf());
    let strings = [from, "..", to, ".."];
    let mut req = vec![0u8; 28];
    req[0] = 0x2e;
    req[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    for (i, st) in strings.iter().enumerate() {
        req[12 + 4 * i..14 + 4 * i].copy_from_slice(&(st.len() as u16).to_le_bytes());
    }
    let mut replies = s.receive(&req, None);
    replies.extend(s.receive(&pad(data.to_vec()), None));
    for st in strings {
        replies.extend(s.receive(&pad(st.as_bytes().to_vec()), None));
    }
    let r = replies.first().ok_or("no reply")?;
    let status = u16::from_le_bytes([r[0], r[1]]);
    if status != 0 || r.len() < 12 {
        return Err(format!("{from} -> {to}: status {status:#x}"));
    }
    let n = u32le(r, 4) as usize;
    Ok(r[12..12 + n].to_vec())
}

/// AUTOREC's verdict on a document: the source filter's name.
fn recognize(dir: &Path, scratch: &Path, data: &[u8]) -> Result<String, String> {
    let mut s = MsLink::with_scratch(dir.to_path_buf(), scratch.to_path_buf());
    let mut req = vec![0u8; 8];
    req[0] = 0x2f;
    req[4..8].copy_from_slice(&(data.len() as u32).to_le_bytes());
    let mut replies = s.receive(&req, None);
    replies.extend(s.receive(&pad(data.to_vec()), None));
    let r = replies.first().ok_or("no reply")?;
    let status = u16::from_le_bytes([r[0], r[1]]);
    if status != 0 {
        return Err(format!("recognition: status {status:#x}"));
    }
    let n = u16::from_le_bytes([r[4], r[5]]) as usize;
    Ok(String::from_utf8_lossy(&r[8..8 + n]).into_owned())
}

fn conversion(dir: &Path) -> Result<String, String> {
    let scratch = dir.join("TEMP");
    let _ = std::fs::create_dir_all(&scratch);
    let text = b"GlobalView on bare metal.\r\nSecond paragraph.\r\n";
    let doc = convert(dir, &scratch, text, "w4w01f", "w4w49t")?;
    let filter = recognize(dir, &scratch, &doc)?;
    let back = convert(dir, &scratch, &doc, &filter, "w4w01t")?;
    let found = String::from_utf8_lossy(&back);
    if !found.contains("GlobalView on bare metal.") || !found.contains("Second paragraph.") {
        return Err(format!("round trip gave {found:?}"));
    }
    Ok(format!(
        "ASCII -> Word for Windows 6.0 ({} bytes), recognized as {filter}, back to ASCII",
        doc.len()
    ))
}

fn printing(spool: &Path) -> Result<String, String> {
    // reset, a line of text, form feed
    let pcl = b"\x1bE\x1b&l0O\x1b(s0p10h12v0s0b3T\x1b&a10R\x1b&a10CGlobalView bare-metal print test\x0c\x1bE";
    let pdf = gvwin::pcl2pdf::convert_on(pcl, gvwin::pcl2pdf::PAPER_LETTER);
    let p = gvwin::frontend::hostprint::spool(&pdf, spool)
        .map_err(|e| format!("{}: {e}", spool.display()))?;
    let back = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if !back.starts_with(b"%PDF") || back != pdf {
        return Err(format!("{}: not the PDF written", p.display()));
    }
    Ok(format!("PCL -> {} ({} bytes)", p.display(), pdf.len()))
}

/// The help viewer: GVWIN.HLP's contents page drawn with the Xerox TrueType fonts.
fn help(dir: &Path) -> Result<String, String> {
    use gvwin::helpview::viewer::{Panel, Viewer};
    let hlp = crate::payload::dir_entries(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("GVWIN.HLP")))
        .ok_or("GVWIN.HLP not found")?;
    let mut panel = Panel::new(Viewer::open(&hlp, None)?);
    let (w, h) = (1024, 768);
    let mut buf = vec![0x123456u32; w * h];
    panel.draw_over(&mut buf, w, (w, h));
    let _ = std::fs::create_dir_all(dir.join("SPOOL"));
    let _ = std::fs::write(dir.join("SPOOL").join("HELPTEST.PNG"), gvwin::frontend::png::encode(&buf, w, h));
    let drawn = buf.iter().filter(|&&p| p != 0x123456).count();
    let colours: std::collections::HashSet<u32> = buf.iter().copied().collect();
    if drawn < 10_000 || colours.len() < 3 {
        return Err(format!("the help panel drew {drawn} pixels in {} colours", colours.len()));
    }
    // the wheel scrolls the Search page (longer than the panel)
    panel.key(gvwin::helpview::viewer::Key::S);
    panel.draw_over(&mut buf, w, (w, h));
    let _ = std::fs::write(dir.join("SPOOL").join("HELPTST1.PNG"), gvwin::frontend::png::encode(&buf, w, h));
    let top = buf.clone();
    panel.mouse((w, h), Some((w as f32 / 2.0, h as f32 / 2.0)), false, false, -3.0);
    panel.draw_over(&mut buf, w, (w, h));
    let _ = std::fs::write(dir.join("SPOOL").join("HELPTST2.PNG"), gvwin::frontend::png::encode(&buf, w, h));
    let scrolled = buf != top;
    Ok(format!("{} drawn: {drawn} pixels, {} colours; the wheel {}", hlp.display(), colours.len(), if scrolled { "scrolls" } else { "did not scroll (a short page)" }))
}

/// The About box, drawn over a grey workspace.
fn about(dir: &Path) -> Result<String, String> {
    use gvwin::helpview::about::{About, AboutInfo};
    let info = AboutInfo {
        platform: "bare metal, x86-64 UEFI".into(),
        memory_mb: 31,
        virtual_memory_mb: 64,
        workspace: (1280, 800),
        color: true,
        network: "Dodo NetHub at 10.0.2.2:3333".into(),
        directory: dir.display().to_string(),
    };
    let mut a = About::open(&info, dir)?;
    let (w, h) = (1024, 768);
    let mut buf = vec![0x808080u32; w * h];
    a.draw_over(&mut buf, w, (w, h));
    let _ = std::fs::create_dir_all(dir.join("SPOOL"));
    let _ = std::fs::write(dir.join("SPOOL").join("ABOUT.PNG"), gvwin::frontend::png::encode(&buf, w, h));
    let drawn = buf.iter().filter(|&&p| p != 0x808080).count();
    if drawn < 50_000 {
        return Err(format!("the About box drew {drawn} pixels"));
    }
    Ok(format!("{drawn} pixels"))
}

/// Run the checks; true when all passed.
pub fn run(dir: &Path, spool: &Path) -> bool {
    let mut ok = true;
    for (name, r) in [("conversion", conversion(dir)), ("printing", printing(spool)), ("help", help(dir)), ("about", about(dir))] {
        match r {
            Ok(m) => eprintln!("selftest {name}: ok: {m}"),
            Err(e) => {
                ok = false;
                eprintln!("selftest {name}: FAILED: {e}");
            }
        }
    }
    eprintln!("selftest: {}", if ok { "passed" } else { "FAILED" });
    ok
}
