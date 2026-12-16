//! Hand a finished PDF to the host's printing service / print dialog.
//!
//! The PDF itself is produced by `pcl2pdf` from the PCL that GVWin's LaserJet ("LP LJ2/LJ4
//! Printing") desktop-printing software writes to the parallel port. Here we only deliver the
//! file, using whatever the host OS offers to user programs (no drivers, no daemons of ours).
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrintMode {
    /// Show the host's print dialog / default PDF viewer's print UI.
    Dialog,
    /// Send straight to the default (or named) printer.
    Direct(Option<String>),
    /// Only keep the PDF (written to the spool directory).
    FileOnly,
}

impl PrintMode {
    /// config.toml `[print]`: `mode` and, for direct printing, `printer`.
    pub fn from_settings(p: &super::settings::Print) -> PrintMode {
        use super::settings::{nonempty, PrintMode as Mode};
        match p.mode {
            Mode::Dialog => PrintMode::Dialog,
            Mode::File => PrintMode::FileOnly,
            Mode::Direct => PrintMode::Direct(nonempty(&p.printer).map(str::to_string)),
        }
    }
}

/// GVWMAIN 0x8278: the spooler job's name, numbered from 1 in each session.
pub fn job_title(n: u32) -> String {
    format!("GVWin Print Job Number: {n}")
}

/// Write the PDF into `spool_dir` with a unique name and return its path.
pub fn spool(pdf: &[u8], spool_dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(spool_dir)?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let p = spool_dir.join(format!(
        "gvwin-print-{}-{:03}.pdf",
        ts.as_secs(),
        ts.subsec_millis()
    ));
    std::fs::write(&p, pdf)?;
    Ok(p)
}

/// Deliver a spooled PDF according to `mode`, as the job `title` where the print service takes
/// one. Errors are returned as text for the status line.
pub fn deliver(pdf_path: &Path, mode: &PrintMode, title: &str) -> Result<(), String> {
    let p = pdf_path.to_string_lossy().to_string();
    let run = |cmd: &mut Command| -> Result<(), String> {
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("{:?}: {e}", cmd))
    };
    match mode {
        PrintMode::FileOnly => Ok(()),
        PrintMode::Direct(printer) => {
            if cfg!(windows) {
                // The shell "printto"/"print" verbs of the registered PDF handler.
                let script = match printer {
                    Some(pr) => format!(
                        "Start-Process -FilePath '{p}' -Verb PrintTo -ArgumentList '\"{pr}\"'"
                    ),
                    None => format!("Start-Process -FilePath '{p}' -Verb Print"),
                };
                run(Command::new("powershell").args(["-NoProfile", "-Command", &script]))
            } else {
                let mut c = Command::new("lp");
                c.args(["-t", title]);
                if let Some(pr) = printer {
                    c.args(["-d", pr]);
                }
                c.arg(&p);
                run(&mut c).or_else(|_| {
                    let mut c = Command::new("lpr");
                    c.args(["-T", title]);
                    if let Some(pr) = printer {
                        c.args(["-P", pr]);
                    }
                    run(c.arg(&p))
                })
            }
        }
        PrintMode::Dialog => {
            if cfg!(windows) {
                // Opens the registered PDF application's print dialog.
                run(Command::new("powershell").args([
                    "-NoProfile",
                    "-Command",
                    &format!("Start-Process -FilePath '{p}' -Verb Print"),
                ]))
            } else if cfg!(target_os = "macos") {
                // Preview shows the standard macOS print sheet for the document.
                run(Command::new("osascript").args([
                    "-e",
                    &format!(
                        "tell application \"Preview\"\nactivate\nopen POSIX file \"{p}\"\nprint front document with print dialog\nend tell"
                    ),
                ]))
                .or_else(|_| run(Command::new("open").args(["-a", "Preview", &p])))
            } else {
                // Freedesktop: the GTK print dialog (via a PDF viewer) or the default viewer.
                run(Command::new("xdg-open").arg(&p))
            }
        }
    }
}
