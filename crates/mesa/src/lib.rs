//! Mesa processor (PrincOps 4.0 + post-4.0 + Guam extensions) as implemented by Xerox
//! GlobalView for Windows' GVWMAIN.EXE. The reverse-engineered behaviour is documented in
//! docs/gvwmain-re.md; the Dwarf (BSD-3, Dr. Hans-Walter Latz) and mesa-emulator-unix (BSD-3,
//! Yasuhiro Hasegawa) emulators were used as secondary references.
pub mod clock;
pub mod consts;
pub mod mem;
pub mod machine;
pub use machine::{AgentBus, Ex, Machine, NullAgents, StopReason, R};
pub mod bitblt;
pub mod esc;
pub mod ops;
pub mod boot;
pub mod agents;
pub mod snapshot;
