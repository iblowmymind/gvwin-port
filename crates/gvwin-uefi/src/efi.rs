//! The UEFI tables and protocols the bare-metal front end uses (UEFI 2.10 layouts), with a few
//! safe-ish helpers over the boot services. std (`std::os::uefi`) provides the system table
//! and image handle; std's own file system, time-of-day and allocator are used elsewhere.
#![allow(dead_code)]

use core::ffi::c_void;
use core::ptr::{null, null_mut, NonNull};

pub type Handle = *mut c_void;
pub type Event = *mut c_void;
pub type Status = usize;

pub const SUCCESS: Status = 0;
const ERR: usize = 1 << (usize::BITS - 1);
pub const ERR_UNSUPPORTED: Status = ERR | 3;
pub const NOT_READY: Status = ERR | 6;
pub const NOT_FOUND: Status = ERR | 14;
pub const TIMEOUT: Status = ERR | 18;

pub fn is_error(s: Status) -> bool {
    s & ERR != 0
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

pub const GRAPHICS_OUTPUT_GUID: Guid = Guid(
    0x9042a9de,
    0x23dc,
    0x4a38,
    [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
);
pub const SIMPLE_TEXT_INPUT_EX_GUID: Guid = Guid(
    0xdd9e7534,
    0x7762,
    0x4698,
    [0x8c, 0x14, 0xf5, 0x85, 0x17, 0xa6, 0x25, 0xaa],
);
pub const SIMPLE_POINTER_GUID: Guid = Guid(
    0x31878c87,
    0x0b75,
    0x11d5,
    [0x9a, 0x4f, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);
pub const ABSOLUTE_POINTER_GUID: Guid = Guid(
    0x8d59d32b,
    0xc655,
    0x4ae9,
    [0x9b, 0x15, 0xf2, 0x59, 0x04, 0x99, 0x2a, 0x43],
);
pub const USB_IO_GUID: Guid = Guid(
    0x2b2f68d6,
    0x0cd2,
    0x44cf,
    [0x8e, 0x8b, 0xbb, 0xa2, 0x0b, 0x1b, 0x5b, 0x75],
);
pub const DRIVER_BINDING_GUID: Guid = Guid(
    0x18a031ab,
    0xb443,
    0x4d1a,
    [0xa5, 0xc0, 0x0c, 0x09, 0x26, 0x1e, 0x9f, 0x71],
);
pub const DEVICE_PATH_GUID: Guid = Guid(
    0x09576e91,
    0x6d3f,
    0x11d2,
    [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
pub const SIMPLE_FILE_SYSTEM_GUID: Guid = Guid(
    0x964e5b22,
    0x6459,
    0x11d2,
    [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
pub const FILE_SYSTEM_INFO_GUID: Guid = Guid(
    0x09576e93,
    0x6d3f,
    0x11d2,
    [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
pub const DEVICE_PATH_TO_TEXT_GUID: Guid = Guid(
    0x8b843e20,
    0x8132,
    0x4852,
    [0x90, 0xcc, 0x55, 0x1a, 0x4e, 0x4a, 0x7f, 0x1c],
);
pub const LOADED_IMAGE_GUID: Guid = Guid(
    0x5b1b31a1,
    0x9562,
    0x11d2,
    [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
);
pub const RNG_GUID: Guid = Guid(
    0x3152bca5,
    0xeade,
    0x433d,
    [0x86, 0x2e, 0xc0, 0x1c, 0xdc, 0x29, 0x1f, 0x44],
);
pub const HII_FONT_GUID: Guid = Guid(
    0xe9ca4775,
    0x8657,
    0x47fc,
    [0x97, 0xe7, 0x7e, 0xd6, 0x5a, 0x08, 0x43, 0x24],
);
pub const PCI_IO_GUID: Guid = Guid(
    0x4cf5b200,
    0x68b8,
    0x4ca5,
    [0x9e, 0xec, 0xb2, 0x3e, 0x3f, 0x50, 0x02, 0x9a],
);
pub const SIMPLE_NETWORK_GUID: Guid = Guid(
    0xa19832b9,
    0xac25,
    0x11d3,
    [0x9a, 0x2d, 0x00, 0x90, 0x27, 0x3f, 0xc1, 0x4d],
);

#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut c_void,
    pub console_out_handle: Handle,
    pub con_out: *mut TextOutput,
    pub standard_error_handle: Handle,
    pub std_err: *mut TextOutput,
    pub runtime_services: *mut RuntimeServices,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut c_void,
}

#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,
    get_time: usize,
    set_time: usize,
    get_wakeup_time: usize,
    set_wakeup_time: usize,
    set_virtual_address_map: usize,
    convert_pointer: usize,
    get_variable: usize,
    get_next_variable_name: usize,
    set_variable: usize,
    get_next_high_monotonic_count: usize,
    pub reset_system: unsafe extern "efiapi" fn(u32, Status, usize, *const c_void) -> !,
}

pub const RESET_COLD: u32 = 0;
pub const RESET_SHUTDOWN: u32 = 2;

pub const TPL_APPLICATION: usize = 4;
pub const TPL_CALLBACK: usize = 8;
pub const TPL_NOTIFY: usize = 16;
pub const TPL_HIGH_LEVEL: usize = 31;

pub const EVT_TIMER: u32 = 0x8000_0000;
pub const EVT_NOTIFY_SIGNAL: u32 = 0x0000_0200;
pub const TIMER_CANCEL: u32 = 0;
pub const TIMER_PERIODIC: u32 = 1;

pub const OPEN_PROTOCOL_GET_PROTOCOL: u32 = 0x02;
pub const OPEN_PROTOCOL_BY_DRIVER: u32 = 0x10;
pub const OPEN_PROTOCOL_EXCLUSIVE: u32 = 0x20;

pub const ACCESS_DENIED: Status = ERR | 15;
pub const DEVICE_ERROR: Status = ERR | 7;
pub const ALREADY_STARTED: Status = ERR | 20;

pub const BY_PROTOCOL: u32 = 2;

#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: unsafe extern "efiapi" fn(usize) -> usize,
    pub restore_tpl: unsafe extern "efiapi" fn(usize),
    pub allocate_pages: unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status,
    free_pages: usize,
    get_memory_map: usize,
    allocate_pool: usize,
    pub free_pool: unsafe extern "efiapi" fn(*mut c_void) -> Status,
    pub create_event: unsafe extern "efiapi" fn(u32, usize, Option<unsafe extern "efiapi" fn(Event, *mut c_void)>, *mut c_void, *mut Event) -> Status,
    pub set_timer: unsafe extern "efiapi" fn(Event, u32, u64) -> Status,
    wait_for_event: usize,
    signal_event: usize,
    pub close_event: unsafe extern "efiapi" fn(Event) -> Status,
    pub check_event: unsafe extern "efiapi" fn(Event) -> Status,
    pub install_protocol_interface:
        unsafe extern "efiapi" fn(*mut Handle, *const Guid, u32, *mut c_void) -> Status,
    reinstall_protocol_interface: usize,
    pub uninstall_protocol_interface:
        unsafe extern "efiapi" fn(Handle, *const Guid, *mut c_void) -> Status,
    pub handle_protocol: unsafe extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    reserved: usize,
    register_protocol_notify: usize,
    locate_handle: usize,
    locate_device_path: usize,
    install_configuration_table: usize,
    load_image: usize,
    start_image: usize,
    exit: usize,
    unload_image: usize,
    exit_boot_services: usize,
    get_next_monotonic_count: usize,
    pub stall: unsafe extern "efiapi" fn(usize) -> Status,
    pub set_watchdog_timer: unsafe extern "efiapi" fn(usize, u64, usize, *const u16) -> Status,
    pub connect_controller:
        unsafe extern "efiapi" fn(Handle, *mut Handle, *mut c_void, bool) -> Status,
    pub disconnect_controller: unsafe extern "efiapi" fn(Handle, Handle, Handle) -> Status,
    pub open_protocol:
        unsafe extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void, Handle, Handle, u32) -> Status,
    pub close_protocol: unsafe extern "efiapi" fn(Handle, *const Guid, Handle, Handle) -> Status,
    open_protocol_information: usize,
    protocols_per_handle: usize,
    pub locate_handle_buffer: unsafe extern "efiapi" fn(
        u32,
        *const Guid,
        *const c_void,
        *mut usize,
        *mut *mut Handle,
    ) -> Status,
    pub locate_protocol:
        unsafe extern "efiapi" fn(*const Guid, *const c_void, *mut *mut c_void) -> Status,
    install_multiple_protocol_interfaces: usize,
    uninstall_multiple_protocol_interfaces: usize,
    pub calculate_crc32: unsafe extern "efiapi" fn(*const c_void, usize, *mut u32) -> Status,
    copy_mem: usize,
    set_mem: usize,
    create_event_ex: usize,
}

// ------------------------------------------------------------------------------ text output

#[repr(C)]
pub struct TextOutputMode {
    pub max_mode: i32,
    pub mode: i32,
    pub attribute: i32,
    pub cursor_column: i32,
    pub cursor_row: i32,
    pub cursor_visible: bool,
}

#[repr(C)]
pub struct TextOutput {
    pub reset: unsafe extern "efiapi" fn(*mut TextOutput, bool) -> Status,
    pub output_string: unsafe extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
    pub test_string: unsafe extern "efiapi" fn(*mut TextOutput, *const u16) -> Status,
    pub query_mode:
        unsafe extern "efiapi" fn(*mut TextOutput, usize, *mut usize, *mut usize) -> Status,
    pub set_mode: unsafe extern "efiapi" fn(*mut TextOutput, usize) -> Status,
    pub set_attribute: unsafe extern "efiapi" fn(*mut TextOutput, usize) -> Status,
    pub clear_screen: unsafe extern "efiapi" fn(*mut TextOutput) -> Status,
    pub set_cursor_position: unsafe extern "efiapi" fn(*mut TextOutput, usize, usize) -> Status,
    pub enable_cursor: unsafe extern "efiapi" fn(*mut TextOutput, bool) -> Status,
    pub mode: *mut TextOutputMode,
}

// ---------------------------------------------------------------------------- graphics (GOP)

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct PixelBitmask {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub reserved: u32,
}

pub const PIXEL_RGBX: u32 = 0;
pub const PIXEL_BGRX: u32 = 1;
pub const PIXEL_BITMASK: u32 = 2;
pub const PIXEL_BLT_ONLY: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ModeInfo {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub pixel_information: PixelBitmask,
    pub pixels_per_scan_line: u32,
}

#[repr(C)]
pub struct GopMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *mut ModeInfo,
    pub size_of_info: usize,
    pub frame_buffer_base: u64,
    pub frame_buffer_size: usize,
}

pub const BLT_VIDEO_FILL: u32 = 0;
pub const BLT_BUFFER_TO_VIDEO: u32 = 2;

#[repr(C)]
pub struct GraphicsOutput {
    pub query_mode: unsafe extern "efiapi" fn(
        *mut GraphicsOutput,
        u32,
        *mut usize,
        *mut *mut ModeInfo,
    ) -> Status,
    pub set_mode: unsafe extern "efiapi" fn(*mut GraphicsOutput, u32) -> Status,
    #[allow(clippy::type_complexity)]
    pub blt: unsafe extern "efiapi" fn(
        *mut GraphicsOutput,
        *mut u32,
        u32,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
        usize,
    ) -> Status,
    pub mode: *mut GopMode,
}

// -------------------------------------------------------------------------------- key input

pub const SHIFT_STATE_VALID: u32 = 0x8000_0000;
pub const RIGHT_SHIFT_PRESSED: u32 = 0x01;
pub const LEFT_SHIFT_PRESSED: u32 = 0x02;
pub const RIGHT_CONTROL_PRESSED: u32 = 0x04;
pub const LEFT_CONTROL_PRESSED: u32 = 0x08;
pub const RIGHT_ALT_PRESSED: u32 = 0x10;
pub const LEFT_ALT_PRESSED: u32 = 0x20;

pub const TOGGLE_STATE_VALID: u8 = 0x80;
pub const KEY_STATE_EXPOSED: u8 = 0x40;
pub const SCROLL_LOCK_ACTIVE: u8 = 0x01;
pub const NUM_LOCK_ACTIVE: u8 = 0x02;
pub const CAPS_LOCK_ACTIVE: u8 = 0x04;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyData {
    pub scan_code: u16,
    pub unicode_char: u16,
    pub key_shift_state: u32,
    pub key_toggle_state: u8,
}

#[repr(C)]
pub struct TextInputEx {
    pub reset: unsafe extern "efiapi" fn(*mut TextInputEx, bool) -> Status,
    pub read_key_stroke_ex: unsafe extern "efiapi" fn(*mut TextInputEx, *mut KeyData) -> Status,
    pub wait_for_key_ex: Event,
    pub set_state: unsafe extern "efiapi" fn(*mut TextInputEx, *const u8) -> Status,
    register_key_notify: usize,
    unregister_key_notify: usize,
}

// ------------------------------------------------------------------------------- pointers

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct SimplePointerState {
    pub relative_movement_x: i32,
    pub relative_movement_y: i32,
    pub relative_movement_z: i32,
    pub left_button: bool,
    pub right_button: bool,
}

#[repr(C)]
pub struct SimplePointerMode {
    pub resolution_x: u64,
    pub resolution_y: u64,
    pub resolution_z: u64,
    pub left_button: bool,
    pub right_button: bool,
}

#[repr(C)]
pub struct SimplePointer {
    pub reset: unsafe extern "efiapi" fn(*mut SimplePointer, bool) -> Status,
    pub get_state: unsafe extern "efiapi" fn(*mut SimplePointer, *mut SimplePointerState) -> Status,
    pub wait_for_input: Event,
    pub mode: *mut SimplePointerMode,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AbsolutePointerState {
    pub current_x: u64,
    pub current_y: u64,
    pub current_z: u64,
    pub active_buttons: u32,
}

#[repr(C)]
pub struct AbsolutePointerMode {
    pub absolute_min_x: u64,
    pub absolute_min_y: u64,
    pub absolute_min_z: u64,
    pub absolute_max_x: u64,
    pub absolute_max_y: u64,
    pub absolute_max_z: u64,
    pub attributes: u32,
}

#[repr(C)]
pub struct AbsolutePointer {
    pub reset: unsafe extern "efiapi" fn(*mut AbsolutePointer, bool) -> Status,
    pub get_state:
        unsafe extern "efiapi" fn(*mut AbsolutePointer, *mut AbsolutePointerState) -> Status,
    pub wait_for_input: Event,
    pub mode: *mut AbsolutePointerMode,
}

// ------------------------------------------------------------------------------------ USB

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct UsbDeviceRequest {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

pub const USB_DATA_IN: u32 = 0;
pub const USB_DATA_OUT: u32 = 1;
pub const USB_NO_DATA: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct UsbInterfaceDescriptor {
    pub length: u8,
    pub descriptor_type: u8,
    pub interface_number: u8,
    pub alternate_setting: u8,
    pub num_endpoints: u8,
    pub interface_class: u8,
    pub interface_sub_class: u8,
    pub interface_protocol: u8,
    pub interface: u8,
}

#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default)]
pub struct UsbEndpointDescriptor {
    pub length: u8,
    pub descriptor_type: u8,
    pub endpoint_address: u8,
    pub attributes: u8,
    pub max_packet_size: u16,
    pub interval: u8,
}

pub type UsbCallback = unsafe extern "efiapi" fn(*mut c_void, usize, *mut c_void, u32) -> Status;

#[repr(C)]
pub struct UsbIo {
    pub control_transfer: unsafe extern "efiapi" fn(
        *mut UsbIo,
        *mut UsbDeviceRequest,
        u32,
        u32,
        *mut c_void,
        usize,
        *mut u32,
    ) -> Status,
    bulk_transfer: usize,
    pub async_interrupt_transfer: unsafe extern "efiapi" fn(
        *mut UsbIo,
        u8,
        bool,
        usize,
        usize,
        Option<UsbCallback>,
        *mut c_void,
    ) -> Status,
    pub sync_interrupt_transfer: unsafe extern "efiapi" fn(
        *mut UsbIo,
        u8,
        *mut c_void,
        *mut usize,
        usize,
        *mut u32,
    ) -> Status,
    isochronous_transfer: usize,
    async_isochronous_transfer: usize,
    get_device_descriptor: usize,
    get_config_descriptor: usize,
    pub get_interface_descriptor:
        unsafe extern "efiapi" fn(*mut UsbIo, *mut UsbInterfaceDescriptor) -> Status,
    pub get_endpoint_descriptor:
        unsafe extern "efiapi" fn(*mut UsbIo, u8, *mut UsbEndpointDescriptor) -> Status,
    get_string_descriptor: usize,
    get_supported_languages: usize,
    port_reset: usize,
}

/// EfiPciIoWidthUint8 / EfiPciIoWidthUint32.
pub const PCI_WIDTH_8: u32 = 0;
pub const PCI_WIDTH_32: u32 = 2;

type PciIoMem = unsafe extern "efiapi" fn(*mut PciIo, u32, u8, u64, usize, *mut c_void) -> Status;

/// The start of EFI_PCI_IO_PROTOCOL, up to configuration-space reads.
#[repr(C)]
pub struct PciIo {
    poll_mem: usize,
    poll_io: usize,
    pub mem_read: PciIoMem,
    pub mem_write: PciIoMem,
    io_read: usize,
    io_write: usize,
    pub pci_read: unsafe extern "efiapi" fn(*mut PciIo, u32, u32, usize, *mut c_void) -> Status,
}

/// EFI_DRIVER_BINDING_PROTOCOL.
#[repr(C)]
pub struct DriverBinding {
    pub supported: unsafe extern "efiapi" fn(*mut DriverBinding, Handle, *mut c_void) -> Status,
    pub start: unsafe extern "efiapi" fn(*mut DriverBinding, Handle, *mut c_void) -> Status,
    pub stop: unsafe extern "efiapi" fn(*mut DriverBinding, Handle, usize, *mut Handle) -> Status,
    pub version: u32,
    pub image_handle: Handle,
    pub driver_binding_handle: Handle,
}

// ---------------------------------------------------------------------------- file systems

#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume:
        unsafe extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut FileProtocol) -> Status,
}

#[repr(C)]
pub struct FileProtocol {
    pub revision: u64,
    open: usize,
    pub close: unsafe extern "efiapi" fn(*mut FileProtocol) -> Status,
    delete: usize,
    read: usize,
    write: usize,
    get_position: usize,
    set_position: usize,
    pub get_info: unsafe extern "efiapi" fn(
        *mut FileProtocol,
        *const Guid,
        *mut usize,
        *mut c_void,
    ) -> Status,
}

#[repr(C)]
pub struct DevicePathToText {
    convert_device_node_to_text: usize,
    pub convert_device_path_to_text:
        unsafe extern "efiapi" fn(*const c_void, bool, bool) -> *mut u16,
}

#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    pub parent_handle: Handle,
    pub system_table: *mut c_void,
    pub device_handle: Handle,
}

// ------------------------------------------------------------------------------ HII font

/// EFI_IMAGE_OUTPUT with a bitmap (BGRX pixels).
#[repr(C)]
pub struct ImageOutput {
    pub width: u16,
    pub height: u16,
    pub bitmap: *mut u32,
}

#[repr(C)]
pub struct HiiFont {
    string_to_image: usize,
    string_id_to_image: usize,
    /// GetGlyph(This, Char, StringInfo, **Blt, *Baseline)
    pub get_glyph: unsafe extern "efiapi" fn(
        *const HiiFont,
        u16,
        *const c_void,
        *mut *mut ImageOutput,
        *mut usize,
    ) -> Status,
    get_font_info: usize,
}

// ------------------------------------------------------------------------- simple network

pub const SNP_STOPPED: u32 = 0;
pub const SNP_STARTED: u32 = 1;
pub const SNP_INITIALIZED: u32 = 2;

pub const RECEIVE_UNICAST: u32 = 0x01;
pub const RECEIVE_MULTICAST: u32 = 0x02;
pub const RECEIVE_BROADCAST: u32 = 0x04;
pub const RECEIVE_PROMISCUOUS: u32 = 0x08;
pub const RECEIVE_PROMISCUOUS_MULTICAST: u32 = 0x10;

#[repr(C)]
pub struct SimpleNetworkMode {
    pub state: u32,
    pub hw_address_size: u32,
    pub media_header_size: u32,
    pub max_packet_size: u32,
    pub nv_ram_size: u32,
    pub nv_ram_access_size: u32,
    pub receive_filter_mask: u32,
    pub receive_filter_setting: u32,
    pub max_mcast_filter_count: u32,
    pub mcast_filter_count: u32,
    pub mcast_filter: [[u8; 32]; 16],
    pub current_address: [u8; 32],
    pub broadcast_address: [u8; 32],
    pub permanent_address: [u8; 32],
    pub if_type: u8,
    pub mac_address_changeable: bool,
    pub multiple_tx_supported: bool,
    pub media_present_supported: bool,
    pub media_present: bool,
}

#[repr(C)]
pub struct SimpleNetwork {
    pub revision: u64,
    pub start: unsafe extern "efiapi" fn(*mut SimpleNetwork) -> Status,
    pub stop: unsafe extern "efiapi" fn(*mut SimpleNetwork) -> Status,
    pub initialize: unsafe extern "efiapi" fn(*mut SimpleNetwork, usize, usize) -> Status,
    reset: usize,
    pub shutdown: unsafe extern "efiapi" fn(*mut SimpleNetwork) -> Status,
    pub receive_filters: unsafe extern "efiapi" fn(
        *mut SimpleNetwork,
        u32,
        u32,
        bool,
        usize,
        *const c_void,
    ) -> Status,
    pub station_address:
        unsafe extern "efiapi" fn(*mut SimpleNetwork, bool, *const [u8; 32]) -> Status,
    statistics: usize,
    mcast_ip_to_mac: usize,
    nv_data: usize,
    pub get_status:
        unsafe extern "efiapi" fn(*mut SimpleNetwork, *mut u32, *mut *mut c_void) -> Status,
    #[allow(clippy::type_complexity)]
    pub transmit: unsafe extern "efiapi" fn(
        *mut SimpleNetwork,
        usize,
        usize,
        *const c_void,
        *const c_void,
        *const c_void,
        *const u16,
    ) -> Status,
    #[allow(clippy::type_complexity)]
    pub receive: unsafe extern "efiapi" fn(
        *mut SimpleNetwork,
        *mut usize,
        *mut usize,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut u16,
    ) -> Status,
    pub wait_for_packet: Event,
    pub mode: *mut SimpleNetworkMode,
}

// ------------------------------------------------------------------------------- helpers

pub fn system_table() -> *mut SystemTable {
    std::os::uefi::env::system_table().as_ptr().cast()
}

pub fn image_handle() -> Handle {
    std::os::uefi::env::image_handle().as_ptr()
}

pub fn boot_services() -> &'static BootServices {
    // SAFETY: the boot services stay available: this program never exits them.
    unsafe { &*(*system_table()).boot_services }
}

pub fn runtime_services() -> &'static RuntimeServices {
    // SAFETY: as above.
    unsafe { &*(*system_table()).runtime_services }
}

/// The firmware vendor string from the system table.
pub fn firmware_vendor() -> String {
    // SAFETY: firmware_vendor is a NUL-terminated UTF-16 string while boot services are active.
    unsafe {
        let p = (*system_table()).firmware_vendor;
        if p.is_null() {
            return String::new();
        }
        let mut n = 0;
        while n < 256 && *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

/// Busy-wait `us` microseconds (the boot services' Stall).
pub fn stall(us: usize) {
    // SAFETY: Stall has no preconditions.
    unsafe {
        (boot_services().stall)(us);
    }
}

/// Every handle that supports `guid`.
pub fn handles(guid: &Guid) -> Vec<Handle> {
    let bs = boot_services();
    let mut n = 0usize;
    let mut buf: *mut Handle = null_mut();
    // SAFETY: LocateHandleBuffer allocates the array, freed below after copying it.
    unsafe {
        if is_error((bs.locate_handle_buffer)(
            BY_PROTOCOL,
            guid,
            null(),
            &mut n,
            &mut buf,
        )) || buf.is_null()
        {
            return Vec::new();
        }
        let v = std::slice::from_raw_parts(buf, n).to_vec();
        (bs.free_pool)(buf.cast());
        v
    }
}

/// The protocol interface `guid` on `handle`.
pub fn protocol<T>(handle: Handle, guid: &Guid) -> Option<NonNull<T>> {
    let mut p: *mut c_void = null_mut();
    // SAFETY: HandleProtocol only writes the interface pointer.
    let s = unsafe { (boot_services().handle_protocol)(handle, guid, &mut p) };
    if is_error(s) {
        return None;
    }
    NonNull::new(p.cast())
}

/// The first interface of `guid` in the system.
pub fn locate<T>(guid: &Guid) -> Option<NonNull<T>> {
    let mut p: *mut c_void = null_mut();
    // SAFETY: LocateProtocol only writes the interface pointer.
    let s = unsafe { (boot_services().locate_protocol)(guid, null(), &mut p) };
    if is_error(s) {
        return None;
    }
    NonNull::new(p.cast())
}

/// The nodes of `handle`'s device path as (type, subtype, data).
pub fn device_path_nodes(handle: Handle) -> Vec<(u8, u8, Vec<u8>)> {
    let mut out = Vec::new();
    let Some(p) = protocol::<u8>(handle, &DEVICE_PATH_GUID) else {
        return out;
    };
    let mut p = p.as_ptr() as *const u8;
    // SAFETY: a device path is a sequence of nodes {type, subtype, u16 length, data} that ends
    // with type 0x7f; the walk is bounded in case a node is malformed.
    unsafe {
        for _ in 0..64 {
            let (t, st) = (*p, *p.add(1));
            let len = u16::from_le_bytes([*p.add(2), *p.add(3)]) as usize;
            if t == 0x7f || len < 4 {
                break;
            }
            out.push((
                t,
                st,
                std::slice::from_raw_parts(p.add(4), len - 4).to_vec(),
            ));
            p = p.add(len);
        }
    }
    out
}

/// The ACPI _HID of a device path's ACPI node (type 2, subtype 1), e.g. 0x0303 for PNP0303.
pub fn acpi_pnp_ids(handle: Handle) -> Vec<u32> {
    device_path_nodes(handle)
        .into_iter()
        .filter(|(t, st, d)| *t == 2 && *st == 1 && d.len() >= 4)
        .map(|(_, _, d)| {
            let hid = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
            // EISA ID: PNP vendor in the low word (0x41d0), the product number in the high word
            if hid & 0xffff == 0x41d0 {
                hid >> 16
            } else {
                hid
            }
        })
        .collect()
}

/// Stop every driver managing `handle` (so its device can be driven directly).
pub fn disconnect(handle: Handle) -> bool {
    // SAFETY: DisconnectController with no driver / child handle stops all drivers.
    unsafe {
        !is_error((boot_services().disconnect_controller)(
            handle,
            null_mut(),
            null_mut(),
        ))
    }
}

/// Let the firmware's drivers take `handle` again.
pub fn reconnect(handle: Handle) {
    // SAFETY: ConnectController with no driver list connects the best drivers, recursively.
    unsafe {
        (boot_services().connect_controller)(handle, null_mut(), null_mut(), true);
    }
}

/// A periodic timer event whose `notify` runs at `tpl` every `period_100ns`; None when the
/// firmware refuses one. Close it with `close_timer` before the program ends (its notify
/// function lives in this image).
pub fn periodic_timer(
    tpl: usize,
    notify: unsafe extern "efiapi" fn(Event, *mut c_void),
    period_100ns: u64,
) -> Option<Event> {
    let bs = boot_services();
    let mut ev: Event = null_mut();
    // SAFETY: CreateEvent / SetTimer with a notify function that lives as long as the event.
    unsafe {
        if is_error((bs.create_event)(EVT_TIMER | EVT_NOTIFY_SIGNAL, tpl, Some(notify), null_mut(), &mut ev)) || ev.is_null() {
            return None;
        }
        if is_error((bs.set_timer)(ev, TIMER_PERIODIC, period_100ns)) {
            (bs.close_event)(ev);
            return None;
        }
    }
    Some(ev)
}

/// Stop and close an event from `periodic_timer`.
pub fn close_timer(ev: Event) {
    let bs = boot_services();
    // SAFETY: an event this program created.
    unsafe {
        (bs.set_timer)(ev, TIMER_CANCEL, 0);
        (bs.close_event)(ev);
    }
}

/// One zeroed page below 4 GB, which a controller may write to directly (never freed).
pub fn dma_page() -> Option<NonNull<u8>> {
    let mut at = u32::MAX as u64;
    // SAFETY: AllocatePages(AllocateMaxAddress, EfiLoaderData, 1 page); the page is ours.
    unsafe {
        if is_error((boot_services().allocate_pages)(1, 2, 1, &mut at)) {
            return None;
        }
        let p = NonNull::new(at as *mut u8)?;
        p.as_ptr().write_bytes(0, 4096);
        Some(p)
    }
}

/// Raise the TPL to `tpl` for the duration of `f`.
pub fn at_tpl<T>(tpl: usize, f: impl FnOnce() -> T) -> T {
    // SAFETY: the level is restored to the one RaiseTPL returned.
    let old = unsafe { (boot_services().raise_tpl)(tpl) };
    let r = f();
    // SAFETY: as above.
    unsafe { (boot_services().restore_tpl)(old) };
    r
}

/// UTF-16, NUL-terminated.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
