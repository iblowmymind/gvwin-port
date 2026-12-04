//! Constants from the *Mesa Processor Principles of Operation Version 4.0
//! (May85)* ("PrincOps") and the *Changed Chapters* document, plus the
//! Pilot specific constants needed by the engine.
//!
//! Ported from Dwarf's `PrincOpsDefs.java` and `PilotDefs.java`
//! (Copyright (c) 2017, Dr. Hans-Walter Latz, BSD-3-Clause).

/*
 * basic sizes
 */
pub const WORD_BITS: u32 = 16;
pub const ADDRESSBITS_IN_PAGE: u32 = 8;
pub const WORDS_PER_PAGE: u32 = 256;
pub const BYTES_PER_PAGE: u32 = 512;
pub const PAGES_PER_SEGMENT: u32 = 256;

pub const FALSE: u16 = 0;
pub const TRUE: u16 = 1;

/// cSS: Mesa evaluation stack depth
pub const C_STACK_LENGTH: usize = 14;
/// cSV: state vector size
pub const C_STATE_VECTOR_SIZE: u32 = 18;
/// cWDC: minimal wake-up disable counter, `WDC_MAX` is the value used here
pub const C_WAKEUP_DISABLE_COUNTER: u16 = 7;
pub const WDC_MAX: u16 = 64;
pub const C_TICK_MIN: u32 = 15;
pub const C_TICK_MAX: u32 = 60;
/// TYPE CodeSegment: 4 words available at the begin
pub const C_CODESEGMENT_SIZE: u32 = 4;

/*
 * constant memory locations
 */

/// mPDA: process data area (LONG POINTER)
pub const M_PROCESS_DATA_AREA: u32 = 0x0001_0000;
/// mGFT: global frame table (LONG POINTER, PrincOps post-4.0)
pub const M_GLOBAL_FRAME_TABLE: u32 = 0x0002_0000;
/// mAV: allocation vector (POINTER, MDS relative)
pub const M_ALLOCATION_VECTOR: u16 = 0x0100;
const M_SYSTEM_DATA_TBL: u16 = 0x0200;
const M_ESC_TRAP_TBL: u16 = 0x0400;

/// MDS pointer of the system data table entry `index`
#[inline]
pub fn sd_mds_ptr(index: u32) -> u16 {
    M_SYSTEM_DATA_TBL + ((index & 0xFF) as u16) * 2
}

/// MDS pointer of the ESC trap table entry `index`
#[inline]
pub fn ett_mds_ptr(index: u32) -> u16 {
    M_ESC_TRAP_TBL + ((index & 0xFF) as u16) * 2
}

/*
 * fault queue indexes
 */
pub const Q_FRAME_FAULT: u32 = 0;
pub const Q_PAGE_FAULT: u32 = 1;
pub const Q_WRITE_PROTECT_FAULT: u32 = 2;

/*
 * system data table indexes
 */
pub const S_BOOT: u32 = 1;
pub const S_BOUNDS_TRAP: u32 = 14;
pub const S_BREAK_TRAP: u32 = 0;
pub const S_CODE_TRAP: u32 = 7;
pub const S_CONTROL_TRAP: u32 = 6;
pub const S_DIV_CHECK_TRAP: u32 = 11;
pub const S_DIV_ZERO_TRAP: u32 = 10;
pub const S_INTERRUPT_ERROR: u32 = 12;
pub const S_HARDWARE_ERROR: u32 = 8;
pub const S_OPCODE_TRAP: u32 = 5;
pub const S_POINTER_TRAP: u32 = 15;
pub const S_PROCESS_TRAP: u32 = 13;
pub const S_RESCHEDULE_ERROR: u32 = 3;
pub const S_STACK_ERROR: u32 = 2;
pub const S_UNBOUND_TRAP: u32 = 9;
pub const S_XFER_TRAP: u32 = 4;

/*
 * VM map flags
 */
pub const MAPFLAGS_MASK: u16 = 0x0007;
pub const MAPFLAGS_CLEAR: u16 = 0x0000;
pub const MAPFLAGS_PROTECTED: u16 = 0x0004;
pub const MAPFLAGS_DIRTY: u16 = 0x0002;
pub const MAPFLAGS_REFERENCED: u16 = 0x0001;
/// PROTECTED and DIRTY but not REFERENCED
pub const MAPFLAGS_VACANT: u16 = 0x0006;

/*
 * AV item tags
 */
pub const AVITEM_FRAME: u16 = 0;
pub const AVITEM_EMPTY: u16 = 1;
pub const AVITEM_INDIRECT: u16 = 2;
pub const AVITEM_UNUSED: u16 = 3;

/*
 * frame overheads
 */
pub const GLOBALOVERHEAD40_SIZE: i32 = 4;
pub const GLOBAL_OVERHEAD40_WORD: i32 = -3;
pub const GLOBAL_OVERHEAD40_CODEBASE: i32 = -2;

pub const GLOBALOVERHEAD4X_SIZE: i32 = 2;
pub const GLOBAL_OVERHEAD4X_WORD: i32 = -1;

pub const GLOBAL_LINKAGE_CODE_LINKS: u16 = 0x0001;
pub const GLOBAL_LINKAGE_TRAP_XFERS: u16 = 0x0002;

pub const LOCALOVERHEAD_SIZE: i32 = 4;
pub const LOCAL_OVERHEAD_WORD: i32 = -4;
pub const LOCAL_OVERHEAD_RETURNLINK: i32 = -3;
pub const LOCAL_OVERHEAD_GLOBALLINK: i32 = -2;
pub const LOCAL_OVERHEAD_PC: i32 = -1;

/*
 * GFT items
 */
pub const GFT_ITEM_SIZE: u32 = 4;
pub const GFT_ITEM_GLOBAL_FRAME: u32 = 0;
pub const GFT_ITEM_CODEBASE: u32 = 2;

/*
 * port links
 */
pub const PORT_INPORT: i32 = 0;
pub const PORT_OUTPORT: i32 = 2;

/*
 * state vector / transfer descriptor layout
 */
pub const STATE_VECTOR_STATE_WORD: u32 = 14;
pub const STATE_VECTOR_FRAME: u32 = 15;
pub const STATE_VECTOR_DATA: u32 = 16;
pub const TRANSFER_DESCRIPTOR_SRC: i32 = 0;
pub const TRANSFER_DESCRIPTOR_DST: i32 = 2;

/*
 * implementation limits (Dwarf)
 */

/// minimal real memory: 1024 pages = 256 kwords
pub const MIN_REAL_PAGES: u32 = 1024;
/// maximal real memory: 32768 pages = 8 Mwords = 16 MBytes
pub const MAX_REAL_PAGES: u32 = 32768;
/// maximal virtual memory: 131072 pages = 32 Mwords = 64 MBytes
pub const MAX_VIRTUAL_PAGES: u32 = 131072;

/*
 * Pilot specifics
 */

pub const AV_HEAP_SIZE: u32 = 32;
pub const LAST_AV_HEAP_SLOT: u32 = AV_HEAP_SIZE - 2;

/// local frame sizes used by Pilot at the fsi slots (data area only)
pub const FRAME_SIZE_MAP: [u32; 31] = [
    8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 68, 80, 96, 112, 128, 148, 168, 192, 224, 252, 508, 764,
    1020, 1276, 1532, 1788, 2044, 2556, 3068, 3580, 4092,
];

/// number of pre-allocated local frames for each slot
pub const FRAME_WEIGHT_MAP: [u32; 31] = [
    20, 26, 15, 16, 16, 12, 8, 8, 5, 5, 7, 2, 2, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0,
];

/// Kind of display attached to the machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisplayType {
    /// 1 bit per pixel
    Monochrome,
    /// 4 bit planes (not supported by the Guam memory setup, as in Dwarf)
    FourBitPlaneColor,
    /// 8 bits per pixel, 2 pixels per word (high byte = left pixel)
    ByteColor,
}

impl DisplayType {
    /// the display type code as used by Pilot / the display agent
    pub fn type_code(self) -> u16 {
        match self {
            DisplayType::Monochrome => 0,
            DisplayType::FourBitPlaneColor => 1,
            DisplayType::ByteColor => 2,
        }
    }

    pub fn bit_depth(self) -> u32 {
        match self {
            DisplayType::Monochrome => 1,
            DisplayType::FourBitPlaneColor => 4,
            DisplayType::ByteColor => 8,
        }
    }
}

pub const DEVICE_ANY_FLOPPY: u16 = 17;
pub const DEVICE_MICRO_FLOPPY: u16 = 23;
pub const DEVICE_ANY_PILOT_DISK: u16 = 64;
