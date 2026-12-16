//! GVWin-RS: a Rust re-implementation of Xerox GlobalView for Windows 2.2.
//!
//! Workspace layout:
//! * `crates/mesa`    – Mesa processor (PrincOps 4.0 + Guam extensions) and the Guam agents,
//!                      i.e. what GVWMAIN.EXE implemented.
//! * `crates/pilotfs` – Pilot volume formatting / file installation (what GVEXTRAS.DLL +
//!                      NATIVINS.DLL did during Setup), used by `gvmkdisk`.
//! * `crates/pcl2pdf` – LaserJet (PCL, Xerox printer fonts) output -> PDF.
//! * this crate      – host integration, window/UI, binaries.
//!
//! Built for UEFI (`crates/gvwin-uefi`, bare-metal PCs) the library leaves out what needs a
//! hosted operating system: the window, sound, help viewer, host clipboard, ODBC, networking
//! and the packaged-build data directory.
pub mod fat32;
pub mod frontend;
pub mod helpview;
pub mod hostsvc;
pub mod hosttz;
pub mod iso9660;
pub mod packdesc;
pub mod szdd;
pub use mesa;
pub use pcl2pdf;
pub use pilotfs;
