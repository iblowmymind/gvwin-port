//! GVWin virtual disk (GVWIN001.DSK) construction: a Rust port of the Mesa-side install code of
//! GVWin Setup (NATIVINS.DLL), see docs/nativins-re.md. Every routine names the NATIVINS
//! address it reproduces; results are checked byte for byte against the original code run
//! under the RE oracle.

pub mod page;
pub mod makevol;

pub use page::{copy_pages, open_disk, DynamicDisk, PageStore, RawDisk, PAGE};
pub mod nativins;
pub mod x86;
pub mod timeparams;
pub use timeparams::TimeParams;
