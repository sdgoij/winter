//! `ConsoleObjectHeader` — the handle count and sharing rules of one console
//! object.
//!
//! Ported from `src/server/ObjectHeader.h` and `ObjectHeader.cpp`. Every input
//! buffer and screen buffer has one header; it counts the handles attached to
//! the object, refuses a new handle that would break an existing holder's
//! sharing, and knows when the last handle has gone.
//!
//! Upstream's header passes `this` as the client pointer, relying on the object
//! deriving from the header and on a virtual destructor to keep the pointer
//! honest. The port asks the caller for the client object instead, so there is
//! no pointer arithmetic to get wrong.

use types::HResult;

use crate::object_handle::{ConsoleHandleData, HandleType};

/// `ERROR_SHARING_VIOLATION`.
const ERROR_SHARING_VIOLATION: u32 = 32;

/// `ConsoleObjectHeader`.
#[derive(Debug, Default)]
pub struct ConsoleObjectHeader {
    open_count: u32,
    reader_count: u32,
    writer_count: u32,
    read_share_count: u32,
    write_share_count: u32,
}

impl ConsoleObjectHeader {
    /// Creates a header with no handles attached.
    pub fn new() -> Self {
        Self::default()
    }

    /// `AllocateIoHandle`. Grants a handle of `handle_type` with the requested
    /// access and sharing, or `ERROR_SHARING_VIOLATION` when an existing holder
    /// forbids it.
    pub fn allocate_io_handle<Client>(
        &mut self,
        handle_type: HandleType,
        access: u32,
        share_access: u32,
        client: Client,
    ) -> Result<ConsoleHandleData<Client>, HResult> {
        // Upstream validates this in `Initialize`, after it has counted the
        // handle; refusing first keeps the counts honest.
        if handle_type == HandleType::NotReady {
            return Err(HResult::E_INVALIDARG);
        }

        let mut handle = ConsoleHandleData::new(access, share_access);

        // The four share rules, in upstream's order: a reader needs the object
        // to have been shared for reading by every open handle; an unshared
        // handle cannot join existing readers or writers.
        if (handle.is_read_allowed() && self.open_count > self.read_share_count)
            || (!handle.is_read_shared() && self.reader_count > 0)
            || (handle.is_write_allowed() && self.open_count > self.write_share_count)
            || (!handle.is_write_shared() && self.writer_count > 0)
        {
            return Err(HResult::from_win32(ERROR_SHARING_VIOLATION));
        }

        self.open_count += 1;
        if handle.is_read_allowed() {
            self.reader_count += 1;
        }
        if handle.is_read_shared() {
            self.read_share_count += 1;
        }
        if handle.is_write_allowed() {
            self.writer_count += 1;
        }
        if handle.is_write_shared() {
            self.write_share_count += 1;
        }

        handle.initialize(handle_type, client)?;
        Ok(handle)
    }

    /// `FreeIoHandle`. Releases a handle's share of the object.
    pub fn free_io_handle<Client>(&mut self, handle: &ConsoleHandleData<Client>) -> HResult {
        if self.open_count == 0 {
            return HResult::E_NOT_VALID_STATE;
        }

        self.open_count -= 1;
        // Upstream decrements `ULONG` counts; the open count is the invariant,
        // so a mismatch wraps exactly as the C code does.
        if handle.is_read_allowed() {
            self.reader_count = self.reader_count.wrapping_sub(1);
        }
        if handle.is_read_shared() {
            self.read_share_count = self.read_share_count.wrapping_sub(1);
        }
        if handle.is_write_allowed() {
            self.writer_count = self.writer_count.wrapping_sub(1);
        }
        if handle.is_write_shared() {
            self.write_share_count = self.write_share_count.wrapping_sub(1);
        }

        HResult::S_OK
    }

    /// Whether any handle still names the object.
    pub const fn has_any_open_handles(&self) -> bool {
        self.open_count != 0
    }

    /// How many handles name the object.
    pub const fn open_count(&self) -> u32 {
        self.open_count
    }

    /// `IncrementOriginalScreenBuffer`. The original screen buffer carries a
    /// fake all-access handle so the renderer always has a current buffer.
    pub fn increment_original_screen_buffer(&mut self) {
        self.open_count += 1;
        self.reader_count += 1;
        self.read_share_count += 1;
        self.writer_count += 1;
        self.write_share_count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object_handle::{FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE};

    fn sharing_violation() -> HResult {
        HResult::from_win32(ERROR_SHARING_VIOLATION)
    }

    #[test]
    fn a_read_handle_is_counted() {
        let mut header = ConsoleObjectHeader::new();

        let handle = header.allocate_io_handle(HandleType::Input, GENERIC_READ, FILE_SHARE_READ, "input");

        let Ok(handle) = handle else {
            panic!("the first handle is always allowed");
        };
        assert_eq!(header.open_count(), 1);
        assert!(handle.is_input());
        assert_eq!(handle.client(), Some(&"input"));
    }

    #[test]
    fn shared_readers_may_attach() {
        let mut header = ConsoleObjectHeader::new();

        for _ in 0..2 {
            let handle = header.allocate_io_handle(HandleType::Input, GENERIC_READ, FILE_SHARE_READ, "input");
            assert!(handle.is_ok());
        }
        assert_eq!(header.open_count(), 2);
    }

    #[test]
    fn an_unshared_reader_blocks_the_next_reader() {
        let mut header = ConsoleObjectHeader::new();
        let _ = header
            .allocate_io_handle::<()>(HandleType::Input, GENERIC_READ, 0, ())
            .ok();

        let second = header.allocate_io_handle(HandleType::Input, GENERIC_READ, FILE_SHARE_READ, ());

        assert_eq!(second.err(), Some(sharing_violation()));
        assert_eq!(header.open_count(), 1);
    }

    #[test]
    fn a_handle_that_allows_reading_needs_every_open_handle_to_share_reading() {
        let mut header = ConsoleObjectHeader::new();
        let _ = header
            .allocate_io_handle::<()>(HandleType::Input, GENERIC_READ, 0, ())
            .ok();

        // The existing handle allowed reading but not sharing it.
        let second = header.allocate_io_handle(HandleType::Input, GENERIC_READ, FILE_SHARE_READ, ());

        assert_eq!(second.err(), Some(sharing_violation()));
    }

    #[test]
    fn a_write_handle_needs_every_open_handle_to_share_writing() {
        let mut header = ConsoleObjectHeader::new();
        let _ = header
            .allocate_io_handle::<()>(HandleType::Output, GENERIC_READ, FILE_SHARE_READ, ())
            .ok();

        let writer = header.allocate_io_handle(HandleType::Output, GENERIC_WRITE, FILE_SHARE_READ, ());

        assert_eq!(writer.err(), Some(sharing_violation()));
    }

    #[test]
    fn shared_read_and_write_handles_coexist() {
        let mut header = ConsoleObjectHeader::new();
        let shared = FILE_SHARE_READ | FILE_SHARE_WRITE;

        assert!(
            header
                .allocate_io_handle::<()>(HandleType::Output, GENERIC_READ, shared, ())
                .is_ok()
        );
        assert!(
            header
                .allocate_io_handle::<()>(HandleType::Output, GENERIC_WRITE, shared, ())
                .is_ok()
        );
        assert_eq!(header.open_count(), 2);
    }

    #[test]
    fn an_unshared_writer_blocks_a_later_writer() {
        let mut header = ConsoleObjectHeader::new();
        // The first writer allows no sharing at all.
        let _ = header
            .allocate_io_handle::<()>(HandleType::Output, GENERIC_WRITE, 0, ())
            .ok();

        let second = header.allocate_io_handle(HandleType::Output, GENERIC_WRITE, 0, ());

        assert_eq!(second.err(), Some(sharing_violation()));
    }

    #[test]
    fn the_not_ready_type_is_refused_before_counting() {
        let mut header = ConsoleObjectHeader::new();

        let result = header.allocate_io_handle(HandleType::NotReady, GENERIC_READ, 0, ());

        assert_eq!(result.err(), Some(HResult::E_INVALIDARG));
        assert_eq!(header.open_count(), 0);
    }

    #[test]
    fn freeing_the_last_handle_empties_the_header() {
        let mut header = ConsoleObjectHeader::new();
        let handle = header.allocate_io_handle(HandleType::Input, GENERIC_READ, FILE_SHARE_READ, ());
        let Ok(handle) = handle else {
            panic!("the first handle is always allowed");
        };

        assert_eq!(header.free_io_handle(&handle), HResult::S_OK);
        assert_eq!(header.open_count(), 0);
        assert!(!header.has_any_open_handles());
    }

    #[test]
    fn freeing_with_no_handles_is_an_invalid_state() {
        let mut header = ConsoleObjectHeader::new();
        let handle: ConsoleHandleData<()> = ConsoleHandleData::new(GENERIC_READ, 0);

        assert_eq!(header.free_io_handle(&handle), HResult::E_NOT_VALID_STATE);
    }

    #[test]
    fn freeing_lets_a_new_unshared_handle_attach() {
        let mut header = ConsoleObjectHeader::new();
        let handle = header.allocate_io_handle(HandleType::Input, GENERIC_READ, 0, ());
        let Ok(handle) = handle else {
            panic!("the first handle is always allowed");
        };
        let _ = header.free_io_handle(&handle);

        assert!(
            header
                .allocate_io_handle(HandleType::Input, GENERIC_READ, 0, ())
                .is_ok()
        );
    }

    #[test]
    fn the_original_screen_buffer_is_never_empty() {
        let mut header = ConsoleObjectHeader::new();

        header.increment_original_screen_buffer();

        assert!(header.has_any_open_handles());
        assert_eq!(header.open_count(), 1);
        // The fake handle counts as reader and writer, shared both ways.
        let reader =
            header.allocate_io_handle(HandleType::Output, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE, ());
        assert!(reader.is_ok());
    }
}
