//! Constants from the Mesa Processor Principles of Operation 4.0 (and the "changed chapters"
//! for the post-4.0 / MDS-relieved architecture used by Guam Pilot 15.x and GVWin).
//! Ported from Dwarf's PrincOpsDefs (Copyright (c) 2017 Dr. Hans-Walter Latz, BSD-3-Clause).

pub const WORD_BITS: u32 = 16;
pub const ADDRESSBITS_IN_PAGE: u32 = 8;
pub const WORDS_PER_PAGE: u32 = 256;
pub const BYTES_PER_PAGE: u32 = 512;
pub const PAGES_PER_SEGMENT: u32 = 256;

pub const FALSE: u16 = 0;
pub const TRUE: u16 = 1;

/// cSS: evaluation stack depth
pub const STACK_LENGTH: usize = 14;
/// cSV: state vector size
pub const STATE_VECTOR_SIZE: u32 = 18;
pub const WAKEUP_DISABLE_COUNTER: u16 = 7;
pub const CODESEGMENT_SIZE: u32 = 4;

/// mPDA: process data area (absolute)
pub const PDA: u32 = 0x0001_0000;
/// mGFT: global frame table (absolute, post-4.0)
pub const GFT: u32 = 0x0002_0000;
/// mAV: allocation vector (MDS-relative)
pub const AV: u32 = 0x0100;
/// mSD: system data table (MDS-relative)
pub const SD: u32 = 0x0200;
/// mETT: ESC trap table (MDS-relative)
pub const ETT: u32 = 0x0400;

pub fn sd_ptr(index: u32) -> u32 {
    SD + (index & 0xFF) * 2
}
pub fn ett_ptr(index: u32) -> u32 {
    ETT + (index & 0xFF) * 2
}

// fault queue indexes
pub const Q_FRAME_FAULT: u32 = 0;
pub const Q_PAGE_FAULT: u32 = 1;
pub const Q_WRITE_PROTECT_FAULT: u32 = 2;

// system data table indexes
pub const S_BREAK_TRAP: u32 = 0;
pub const S_BOOT: u32 = 1;
pub const S_STACK_ERROR: u32 = 2;
pub const S_RESCHEDULE_ERROR: u32 = 3;
pub const S_XFER_TRAP: u32 = 4;
pub const S_OPCODE_TRAP: u32 = 5;
pub const S_CONTROL_TRAP: u32 = 6;
pub const S_CODE_TRAP: u32 = 7;
pub const S_HARDWARE_ERROR: u32 = 8;
pub const S_UNBOUND_TRAP: u32 = 9;
pub const S_DIV_ZERO_TRAP: u32 = 10;
pub const S_DIV_CHECK_TRAP: u32 = 11;
pub const S_INTERRUPT_ERROR: u32 = 12;
pub const S_PROCESS_TRAP: u32 = 13;
pub const S_BOUNDS_TRAP: u32 = 14;
pub const S_POINTER_TRAP: u32 = 15;

// map flags
pub const MF_CLEAR: u16 = 0;
pub const MF_REFERENCED: u16 = 1;
pub const MF_DIRTY: u16 = 2;
pub const MF_PROTECTED: u16 = 4;
pub const MF_VACANT: u16 = 6;
pub const MF_MASK: u16 = 7;

// AV item tags
pub const AVITEM_FRAME: u16 = 0;
pub const AVITEM_EMPTY: u16 = 1;
pub const AVITEM_INDIRECT: u16 = 2;

// global frame overhead
pub const GLOBALOVERHEAD40_SIZE: u32 = 4;
pub const GO40_WORD: i32 = -3;
pub const GO40_CODEBASE: i32 = -2;
pub const GLOBALOVERHEAD4X_SIZE: u32 = 2;
pub const GO4X_WORD: i32 = -1;
pub const GL_CODELINKS: u16 = 1;
pub const GL_TRAPXFERS: u16 = 2;

// local frame overhead
pub const LOCALOVERHEAD_SIZE: u32 = 4;
pub const LO_WORD: i32 = -4;
pub const LO_RETURNLINK: i32 = -3;
pub const LO_GLOBALLINK: i32 = -2;
pub const LO_PC: i32 = -1;

// GFT items
pub const GFTITEM_SIZE: u32 = 4;
pub const GFTITEM_GLOBALFRAME: u32 = 0;
pub const GFTITEM_CODEBASE: u32 = 2;

// state vector layout
pub const SV_STATEWORD: u32 = 14;
pub const SV_FRAME: u32 = 15;
pub const SV_DATA: u32 = 16;

// implementation limits (same as Dwarf; raised virtual limit for large displays)
pub const MIN_REAL_ADDRESSBITS: u32 = 18;
pub const MAX_REAL_ADDRESSBITS: u32 = 24;
pub const MAX_VIRTUAL_ADDRESSBITS: u32 = 25;
