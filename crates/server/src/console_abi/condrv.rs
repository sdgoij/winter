//! The console driver's I/O structures and control codes.
//!
//! Ported from `dep/Console/condrv.h`, the DDK header the Windows Terminal repo
//! vendors. The driver and the server agree on these layouts; the FFI that
//! submits them is the future `conhost` backend (ADR 097), so this module is
//! only data.

use core::ffi::c_void;

/// The virtual size of a flexible array member, `ANYSIZE_ARRAY`.
pub const ANYSIZE_ARRAY: usize = 1;

// Functions a server can receive, used in `CdIoDescriptor::function`.
pub const CONSOLE_IO_CONNECT: u32 = 0x01;
pub const CONSOLE_IO_DISCONNECT: u32 = 0x02;
pub const CONSOLE_IO_CREATE_OBJECT: u32 = 0x03;
pub const CONSOLE_IO_CLOSE_OBJECT: u32 = 0x04;
pub const CONSOLE_IO_RAW_WRITE: u32 = 0x05;
pub const CONSOLE_IO_RAW_READ: u32 = 0x06;
pub const CONSOLE_IO_USER_DEFINED: u32 = 0x07;
pub const CONSOLE_IO_RAW_FLUSH: u32 = 0x08;

// Object types, used in `CdCreateObjectInformation::object_type`.
pub const CD_IO_OBJECT_TYPE_CURRENT_INPUT: u32 = 0x01;
pub const CD_IO_OBJECT_TYPE_CURRENT_OUTPUT: u32 = 0x02;
pub const CD_IO_OBJECT_TYPE_NEW_OUTPUT: u32 = 0x03;
pub const CD_IO_OBJECT_TYPE_GENERIC: u32 = 0x04;

/// A locally unique identifier, `LUID`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Luid {
    /// The low 32 bits.
    pub low_part: u32,
    /// The high 32 bits, signed as `LONG` is.
    pub high_part: i32,
}

impl Luid {
    /// The invalid identifier, both parts zero.
    pub const INVALID: Self = Self {
        low_part: 0,
        high_part: 0,
    };
}

/// The status half of an `IO_STATUS_BLOCK`.
///
/// A union because the kernel writes either a status or a pointer, the same way
/// upstream does.
#[repr(C)]
#[derive(Clone, Copy)]
pub union IoStatus {
    /// The NT status.
    pub status: i32,
    /// The pointer the status shares storage with.
    pub pointer: *mut c_void,
}

/// An `IO_STATUS_BLOCK`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct IoStatusBlock {
    /// The completion status.
    pub status: IoStatus,
    /// Request-dependent information, the byte count for an IO.
    pub information: usize,
}

/// The header of every IO submitted to a server, `CD_IO_DESCRIPTOR`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoDescriptor {
    /// Correlates the request with its completion.
    pub identifier: Luid,
    /// The client process.
    pub process: usize,
    /// The console object the request names.
    pub object: usize,
    /// One of the `CONSOLE_IO_*` functions.
    pub function: u32,
    /// The size of the request payload.
    pub input_size: u32,
    /// The size of the reply payload.
    pub output_size: u32,
    /// Reserved.
    pub reserved: u32,
}

/// The payload of `CONSOLE_IO_CREATE_OBJECT`, `CD_CREATE_OBJECT_INFORMATION`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdCreateObjectInformation {
    /// One of the `CD_IO_OBJECT_TYPE_*` constants.
    pub object_type: u32,
    /// The share mode the object is opened with.
    pub share_mode: u32,
    /// The access the client asked for.
    pub desired_access: u32,
}

/// The `CD_CREATE_SERVER` extended attribute.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdCreateServer {
    /// The broker handle the server starts from.
    pub broker_handle: *mut c_void,
    /// The broker request the server answers.
    pub broker_request: Luid,
}

/// The `CD_ATTACH_INFORMATION` extended attribute.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdAttachInformation {
    /// The process id to attach to, carried in a handle-sized field.
    pub process_id: *mut c_void,
}

/// The 64-bit `CD_ATTACH_INFORMATION64` extended attribute.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdAttachInformation64 {
    /// The process id to attach to.
    pub process_id: u64,
}

/// The connection information a server passes to the driver.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdConnectionInformation {
    /// The client process.
    pub process: usize,
    /// The input object.
    pub input: usize,
    /// The output object.
    pub output: usize,
}

/// A buffer description, `CD_IO_BUFFER`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdIoBuffer {
    /// The buffer size in bytes.
    pub size: u32,
    /// The buffer.
    pub buffer: *mut c_void,
}

/// The 64-bit `CD_IO_BUFFER64`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoBuffer64 {
    /// The buffer size in bytes.
    pub size: u32,
    /// The buffer.
    pub buffer: u64,
}

/// The `CD_USER_DEFINED_IO` request.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdUserDefinedIo {
    /// The client the IO belongs to.
    pub client: *mut c_void,
    /// How many input buffers follow.
    pub input_count: u32,
    /// How many output buffers follow.
    pub output_count: u32,
    /// The buffers, as many as the counts name (`ANYSIZE_ARRAY`).
    pub buffers: [CdIoBuffer; ANYSIZE_ARRAY],
}

/// The 64-bit `CD_USER_DEFINED_IO64`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdUserDefinedIo64 {
    /// The client the IO belongs to.
    pub client: u64,
    /// How many input buffers follow.
    pub input_count: u32,
    /// How many output buffers follow.
    pub output_count: u32,
    /// The buffers, as many as the counts name (`ANYSIZE_ARRAY`).
    pub buffers: [CdIoBuffer64; ANYSIZE_ARRAY],
}

/// One end of a console IO, `CD_IO_BUFFER_DESCRIPTOR`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdIoBufferDescriptor {
    /// The buffer.
    pub data: *mut c_void,
    /// How many bytes it holds.
    pub size: u32,
    /// Where in the message's payload it starts.
    pub offset: u32,
}

/// A completed console IO, `CD_IO_COMPLETE`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CdIoComplete {
    /// The request this completes.
    pub identifier: Luid,
    /// The status and byte count.
    pub io_status: IoStatusBlock,
    /// The reply written back to the client.
    pub write: CdIoBufferDescriptor,
}

/// One buffered console IO, `CD_IO_OPERATION`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdIoOperation {
    /// The request this belongs to.
    pub identifier: Luid,
    /// The buffer to read or write.
    pub buffer: CdIoBufferDescriptor,
}

/// The server information a host passes in, `CD_IO_SERVER_INFORMATION`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdIoServerInformation {
    /// The event the driver signals when input is available.
    pub input_available_event: *mut c_void,
}

/// The display size, `CD_IO_DISPLAY_SIZE`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoDisplaySize {
    /// The width in pixels.
    pub width: u32,
    /// The height in pixels.
    pub height: u32,
}

/// One cell as the driver carries it, `CD_IO_CHARACTER`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoCharacter {
    /// The character.
    pub character: u16,
    /// Its attribute.
    pub attribute: u16,
}

/// One row of cells and its replacement, `CD_IO_ROW_INFORMATION`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CdIoRowInformation {
    /// The row index.
    pub index: i16,
    /// The old cells.
    pub old: *const CdIoCharacter,
    /// The new cells.
    pub new: *const CdIoCharacter,
}

/// The cursor position and shape, `CD_IO_CURSOR_INFORMATION`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoCursorInformation {
    /// The column.
    pub column: u16,
    /// The row.
    pub row: u16,
    /// The cursor height in cells.
    pub height: u32,
    /// Whether the cursor is drawn.
    pub is_visible: u8,
}

/// The font size, `CD_IO_FONT_SIZE`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CdIoFontSize {
    /// The cell width in pixels.
    pub width: u32,
    /// The cell height in pixels.
    pub height: u32,
}

// IOCTL codes. `CTL_CODE(DeviceType, Function, Method, Access)` from
// `conddkrefs.h`.
const FILE_DEVICE_CONSOLE: u32 = 0x0050;
const FILE_ANY_ACCESS: u32 = 0;
const METHOD_OUT_DIRECT: u32 = 2;
const METHOD_NEITHER: u32 = 3;

const fn ctl_code(device: u32, function: u32, method: u32, access: u32) -> u32 {
    (device << 16) | (access << 14) | (function << 2) | method
}

pub const IOCTL_CONDRV_READ_IO: u32 = ctl_code(FILE_DEVICE_CONSOLE, 1, METHOD_OUT_DIRECT, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_COMPLETE_IO: u32 = ctl_code(FILE_DEVICE_CONSOLE, 2, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_READ_INPUT: u32 = ctl_code(FILE_DEVICE_CONSOLE, 3, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_WRITE_OUTPUT: u32 = ctl_code(FILE_DEVICE_CONSOLE, 4, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_ISSUE_USER_IO: u32 = ctl_code(FILE_DEVICE_CONSOLE, 5, METHOD_OUT_DIRECT, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_DISCONNECT_PIPE: u32 = ctl_code(FILE_DEVICE_CONSOLE, 6, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_SET_SERVER_INFORMATION: u32 = ctl_code(FILE_DEVICE_CONSOLE, 7, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_GET_SERVER_PID: u32 = ctl_code(FILE_DEVICE_CONSOLE, 8, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_GET_DISPLAY_SIZE: u32 = ctl_code(FILE_DEVICE_CONSOLE, 9, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_UPDATE_DISPLAY: u32 = ctl_code(FILE_DEVICE_CONSOLE, 10, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_SET_CURSOR: u32 = ctl_code(FILE_DEVICE_CONSOLE, 11, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_ALLOW_VIA_UIACCESS: u32 = ctl_code(FILE_DEVICE_CONSOLE, 12, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_LAUNCH_SERVER: u32 = ctl_code(FILE_DEVICE_CONSOLE, 13, METHOD_NEITHER, FILE_ANY_ACCESS);
pub const IOCTL_CONDRV_GET_FONT_SIZE: u32 = ctl_code(FILE_DEVICE_CONSOLE, 14, METHOD_NEITHER, FILE_ANY_ACCESS);

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{align_of, size_of};

    // The sizes are the x64 `sizeof` from the C header. The ABI is chosen by the
    // host architecture; this test pins the one the port builds for.
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_structures_match_the_header_sizes() {
        assert_eq!(size_of::<Luid>(), 8);
        assert_eq!(size_of::<CdIoDescriptor>(), 40);
        assert_eq!(size_of::<CdCreateObjectInformation>(), 12);
        assert_eq!(size_of::<CdCreateServer>(), 16);
        assert_eq!(size_of::<CdAttachInformation>(), 8);
        assert_eq!(size_of::<CdAttachInformation64>(), 8);
        assert_eq!(size_of::<CdConnectionInformation>(), 24);
        assert_eq!(size_of::<CdIoBuffer>(), 16);
        assert_eq!(size_of::<CdIoBuffer64>(), 16);
        assert_eq!(size_of::<CdUserDefinedIo>(), 32);
        assert_eq!(size_of::<CdUserDefinedIo64>(), 32);
        assert_eq!(size_of::<CdIoBufferDescriptor>(), 16);
        assert_eq!(size_of::<CdIoComplete>(), 40);
        assert_eq!(size_of::<CdIoOperation>(), 24);
        assert_eq!(size_of::<CdIoServerInformation>(), 8);
        assert_eq!(size_of::<CdIoDisplaySize>(), 8);
        assert_eq!(size_of::<CdIoCharacter>(), 4);
        assert_eq!(size_of::<CdIoRowInformation>(), 24);
        assert_eq!(size_of::<CdIoCursorInformation>(), 12);
        assert_eq!(size_of::<CdIoFontSize>(), 8);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn the_pointer_aligned_structures_keep_their_alignment() {
        assert_eq!(align_of::<CdIoDescriptor>(), 8);
        assert_eq!(align_of::<CdIoComplete>(), 8);
        assert_eq!(align_of::<CdIoOperation>(), 8);
        assert_eq!(align_of::<CdIoBuffer>(), 8);
    }

    #[test]
    fn the_ioctl_codes_are_the_ctl_code_expansion() {
        // CTL_CODE(0x50, 1, METHOD_OUT_DIRECT, 0) = 0x0050_0006.
        assert_eq!(IOCTL_CONDRV_READ_IO, 0x0050_0006);
        // CTL_CODE(0x50, 2, METHOD_NEITHER, 0) = 0x0050_000b.
        assert_eq!(IOCTL_CONDRV_COMPLETE_IO, 0x0050_000b);
        assert_eq!(
            IOCTL_CONDRV_GET_FONT_SIZE,
            ctl_code(FILE_DEVICE_CONSOLE, 14, METHOD_NEITHER, 0)
        );
    }

    #[test]
    fn the_invalid_luid_is_zero() {
        assert_eq!(Luid::INVALID, Luid::default());
    }
}
