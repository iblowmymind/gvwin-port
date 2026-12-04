//! GVWin-RS: a Rust re-implementation of Xerox GlobalView for Windows 2.2.
//!
//! * [`mesa`]    – the Mesa processor (PrincOps 4.0 + Guam extensions) that GVWMAIN.EXE emulated.
//! * [`agents`]  – the Guam "agents" (disk, floppy, network, keyboard, mouse, display, stream, ...)
//!                 through which Pilot talks to the host, including all host-integration services.
//! * [`pilotfs`] – Pilot volume formatting / file installation (what GVEXTRAS.DLL + NATIVINS.DLL did),
//!                 used by `gvmkdisk` to build a bootable GVWIN001.DSK.
//! * [`print`]   – LaserJet (PCL, Xerox printer fonts) capture -> PDF -> host print service.
//! * [`ui`]      – cross-platform window, keyboard/mouse mapping, clipboard.
//! * [`szdd`]    – MS COMPRESS (SZDD) expander for the distribution media.
pub mod agents;
pub mod mesa;
pub mod pilotfs;
pub mod print;
pub mod szdd;
pub mod ui;
