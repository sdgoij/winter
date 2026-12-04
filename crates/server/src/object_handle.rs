//! `ConsoleHandleData` — one client handle on a console object.
//!
//! Ported from `src/server/ObjectHandle.h` and `ObjectHandle.cpp`. A handle
//! records the access and sharing it was granted, the object it names, and — for
//! an input handle — the read continuation state.
//!
//! Upstream stores the client object as `PVOID`, because a handle may name an
//! input buffer or a screen buffer, and initializes it through the object
//! header. The port makes the object a type parameter, so a handle table cannot
//! silently mix the two, and passes it in on [`ConsoleHandleData::initialize`].
//!
//! Not ported here: `GetInputBuffer`, `GetScreenBuffer` and `GetWaitQueue`
//! (which need the object table and the host's buffers) and the two close
//! routines (which need the host's buffer teardown). They land with the
//! dispatchers that call them.

use host::input_read_handle_data::InputReadHandleData;
use types::HResult;

/// `GENERIC_READ`.
pub const GENERIC_READ: u32 = 0x8000_0000;
/// `GENERIC_WRITE`.
pub const GENERIC_WRITE: u32 = 0x4000_0000;
/// `FILE_SHARE_READ`.
pub const FILE_SHARE_READ: u32 = 0x1;
/// `FILE_SHARE_WRITE`.
pub const FILE_SHARE_WRITE: u32 = 0x2;

/// `ConsoleHandleData::HandleType`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum HandleType {
    /// Constructed but not attached to an object; upstream's `NotReady`.
    #[default]
    NotReady,
    /// An input buffer.
    Input,
    /// A screen buffer.
    Output,
}

/// `ConsoleHandleData`, the state one client handle keeps.
#[derive(Debug)]
pub struct ConsoleHandleData<Client> {
    access: u32,
    share_access: u32,
    handle_type: HandleType,
    client: Option<Client>,
    client_input: Option<InputReadHandleData>,
}

impl<Client> ConsoleHandleData<Client> {
    /// Creates a handle with the access and share masks the client asked for.
    /// It is not usable until it is initialized.
    pub fn new(access: u32, share_access: u32) -> Self {
        Self {
            access,
            share_access,
            handle_type: HandleType::NotReady,
            client: None,
            client_input: None,
        }
    }

    /// `Initialize`. Attaches the handle to its object once the header has
    /// confirmed the client may have it.
    pub fn initialize(&mut self, handle_type: HandleType, client: Client) -> Result<(), HResult> {
        if self.handle_type != HandleType::NotReady {
            return Err(HResult::E_NOT_VALID_STATE);
        }
        if handle_type == HandleType::NotReady {
            return Err(HResult::E_INVALIDARG);
        }

        self.handle_type = handle_type;
        self.client = Some(client);

        if handle_type == HandleType::Input {
            self.client_input = Some(InputReadHandleData::new());
        }

        Ok(())
    }

    /// The handle's type.
    pub const fn handle_type(&self) -> HandleType {
        self.handle_type
    }

    /// Whether this handle names an input buffer.
    pub const fn is_input(&self) -> bool {
        matches!(self.handle_type, HandleType::Input)
    }

    /// Whether this handle names a screen buffer.
    pub const fn is_output(&self) -> bool {
        matches!(self.handle_type, HandleType::Output)
    }

    /// Whether the handle was granted `GENERIC_READ`.
    pub const fn is_read_allowed(&self) -> bool {
        self.access & GENERIC_READ != 0
    }

    /// Whether every access bit in `requested` was granted.
    pub const fn allows(&self, requested: u32) -> bool {
        self.access & requested == requested
    }

    /// Whether the client allowed the object to be read by other handles.
    pub const fn is_read_shared(&self) -> bool {
        self.share_access & FILE_SHARE_READ != 0
    }

    /// Whether the handle was granted `GENERIC_WRITE`.
    pub const fn is_write_allowed(&self) -> bool {
        self.access & GENERIC_WRITE != 0
    }

    /// Whether the client allowed the object to be written by other handles.
    pub const fn is_write_shared(&self) -> bool {
        self.share_access & FILE_SHARE_WRITE != 0
    }

    /// The object the handle names, once initialized.
    pub const fn client(&self) -> Option<&Client> {
        self.client.as_ref()
    }

    /// The read continuation state, for an input handle.
    pub const fn client_input(&self) -> Option<&InputReadHandleData> {
        self.client_input.as_ref()
    }

    /// The read continuation state, for an input handle.
    pub fn client_input_mut(&mut self) -> Option<&mut InputReadHandleData> {
        self.client_input.as_mut()
    }

    /// Leaks the handle into a raw pointer the driver can carry between
    /// messages, as `PutHandle` does upstream.
    pub fn into_raw(self) -> *mut Self {
        Box::into_raw(Box::new(self))
    }

    /// Recovers a handle from a pointer [`into_raw`](Self::into_raw) produced.
    ///
    /// # Safety
    ///
    /// `pointer` must have come from `into_raw` on this same type, and must not
    /// already have been recovered.
    pub unsafe fn from_raw(pointer: *mut Self) -> Box<Self> {
        // SAFETY: the caller guarantees the pointer came from `into_raw` and
        // has not been reclaimed.
        unsafe { Box::from_raw(pointer) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_handle_is_not_ready() {
        let handle: ConsoleHandleData<()> = ConsoleHandleData::new(GENERIC_READ, 0);

        assert_eq!(handle.handle_type(), HandleType::NotReady);
        assert!(!handle.is_input());
        assert!(!handle.is_output());
        assert_eq!(handle.client(), None);
        assert_eq!(handle.client_input(), None);
    }

    #[test]
    fn the_access_and_share_masks_are_reported() {
        let access = GENERIC_READ | GENERIC_WRITE;
        let handle: ConsoleHandleData<()> = ConsoleHandleData::new(access, FILE_SHARE_READ);

        assert!(handle.is_read_allowed());
        assert!(handle.is_write_allowed());
        assert!(handle.is_read_shared());
        assert!(!handle.is_write_shared());
    }

    #[test]
    fn initializing_input_creates_the_read_state() {
        let mut handle: ConsoleHandleData<&str> = ConsoleHandleData::new(GENERIC_READ, 0);

        assert_eq!(handle.initialize(HandleType::Input, "input"), Ok(()));
        assert!(handle.is_input());
        assert_eq!(handle.client(), Some(&"input"));
        assert!(handle.client_input().is_some());
    }

    #[test]
    fn initializing_output_does_not_create_read_state() {
        let mut handle: ConsoleHandleData<&str> = ConsoleHandleData::new(GENERIC_WRITE, 0);

        assert_eq!(handle.initialize(HandleType::Output, "screen"), Ok(()));
        assert!(handle.is_output());
        assert_eq!(handle.client_input(), None);
    }

    #[test]
    fn a_handle_can_only_be_initialized_once() {
        let mut handle: ConsoleHandleData<()> = ConsoleHandleData::new(GENERIC_READ, 0);
        let _ = handle.initialize(HandleType::Input, ());

        assert_eq!(
            handle.initialize(HandleType::Input, ()),
            Err(HResult::E_NOT_VALID_STATE)
        );
    }

    #[test]
    fn the_not_ready_type_cannot_be_initialized() {
        let mut handle: ConsoleHandleData<()> = ConsoleHandleData::new(GENERIC_READ, 0);

        assert_eq!(handle.initialize(HandleType::NotReady, ()), Err(HResult::E_INVALIDARG));
    }
}
