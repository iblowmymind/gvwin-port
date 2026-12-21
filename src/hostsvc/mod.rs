//! Native replacements for GVWin's host-service programs (the PC side of the stream agent).
//! Each was a separate 16-bit Windows application registered with STREAM.DLL for a server ID;
//! here they are [`mesa::agents::StreamService`] objects created by the front end's host.
pub mod admin;
pub mod cutpaste;
#[cfg(not(target_os = "uefi"))]
pub mod dba;
pub mod dde;
pub mod dospath;
pub mod dragdrop;
pub mod help;
pub mod install;
pub mod keep;
pub mod launcher;
pub mod mslink;
pub mod pcfile;
pub mod window;
pub mod xccs;

/// Stream server IDs the GVWin service programs accept (StrAccept argument).
pub mod server {
    /// GVWHELP.EXE: on-line help (WinHelp), tutorial, about box.
    /// PCFILACC.EXE: PC File Access.
    pub const PCFILE: u32 = 1;
    /// CUTPASTE.EXE: Cut & Paste with the Windows clipboard.
    pub const CUTPASTE: u32 = 0x65;
    pub const HELP: u32 = 0x69;
    /// WNDCTRL.EXE: window control (Pilot connects at boot).
    pub const WINDOW: u32 = 0x6c;
    /// INSTALAG.EXE: install agent (reads PC files for GlobalView's installation).
    pub const INSTALL: u32 = 0x6f;
    /// LAUNCHER.EXE: open PC files / programs.
    pub const LAUNCHER: u32 = 0xc8;
}

/// Little-endian dword at `off` (the services exchange x86 structures through the stream).
pub(crate) fn le32(b: &[u8], off: usize) -> u32 {
    let mut v = [0u8; 4];
    for (i, x) in v.iter_mut().enumerate() {
        *x = b.get(off + i).copied().unwrap_or(0);
    }
    u32::from_le_bytes(v)
}
