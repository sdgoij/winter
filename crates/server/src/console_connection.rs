//! The console's connect information.
//!
//! Ported from `host/srvinit.cpp`'s `ConsoleInitializeConnectInfo` and
//! `host/conserv.h`'s `CONSOLE_API_CONNECTINFO`. A client's first IO carries a
//! `CONSOLE_SERVER_MSG` — the startup sizes, the hot key, the title and the
//! application name — which this module validates and turns into the settings a
//! new console starts with.
//!
//! The lengths in that message are byte counts, which is why the checks divide
//! by the width of a `WCHAR` when they index the buffers.
//!
//! `ConsoleAllocateConsole` and the handoff follow the parsed information; those
//! need the renderer and the input thread, so they land with them.

use core::mem::size_of;

use host::settings::Settings;
use types::NtStatus;
use utils::{Point, Size};

use crate::api_message::ApiMessage;
use crate::console_abi::conmsgl1::{ConsoleServerMsg, MAX_PATH};

/// The application name buffer's length in `WCHAR`s.
const APP_NAME_LENGTH: usize = 128;

/// `CONSOLE_API_CONNECTINFO`: what a connecting client asked a new console to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleApiConnectInfo {
    /// `ConsoleInfo`, the settings the client started with.
    pub console_info: Settings,
    /// `ConsoleApp`, false when the client attached rather than started one.
    pub console_app: bool,
    /// `WindowVisible`.
    pub window_visible: bool,
    /// `ProcessGroupId`.
    pub process_group_id: u32,
    /// `TitleLength`, in bytes.
    pub title_length: u32,
    /// `Title`, null-terminated.
    pub title: [u16; MAX_PATH + 1],
    /// `AppNameLength`, in bytes.
    pub app_name_length: u32,
    /// `AppName`, null-terminated.
    pub app_name: [u16; APP_NAME_LENGTH],
    /// `CurDirLength`, in bytes.
    pub cur_dir_length: u32,
    /// `CurDir`, null-terminated.
    pub cur_dir: [u16; MAX_PATH + 1],
}

/// `ConsoleInitializeConnectInfo`. Reads the client's startup message, validates
/// that its names fit their buffers and are null-terminated, then copies what a
/// new console needs.
#[allow(unsafe_code)]
pub fn console_initialize_connect_info(message: &mut ApiMessage) -> Result<ConsoleApiConnectInfo, NtStatus> {
    let mut bytes = [0u8; size_of::<ConsoleServerMsg>()];
    let status = message.read_message_input(0, &mut bytes);
    if !status.is_success() {
        return Err(NtStatus::from_hresult(status));
    }

    // SAFETY: `ConsoleServerMsg` is `repr(C)` and holds only integers and arrays
    // of integers, so every bit pattern is a valid value.
    let data: ConsoleServerMsg = unsafe { core::mem::transmute(bytes) };

    // The lengths are byte counts into fixed arrays; the last element must stay
    // the terminator.
    let app_name_bytes = u32::from(data.application_name_length);
    let title_bytes = u32::from(data.title_length);
    let cur_dir_bytes = u32::from(data.current_directory_length);
    if app_name_bytes > (size_of::<[u16; APP_NAME_LENGTH]>() - 2) as u32
        || title_bytes > (size_of::<[u16; MAX_PATH + 1]>() - 2) as u32
        || cur_dir_bytes > (size_of::<[u16; MAX_PATH + 1]>() - 2) as u32
        || data.application_name[app_name_bytes as usize / 2] != 0
        || data.title[title_bytes as usize / 2] != 0
        || data.current_directory[cur_dir_bytes as usize / 2] != 0
    {
        return Err(NtStatus::INVALID_BUFFER_SIZE);
    }

    let mut console_info = Settings::new();
    console_info.set_hot_key(data.hot_key);
    console_info.set_startup_flags(data.startup_flags);
    console_info.set_fill_attribute(data.fill_attribute);
    console_info.set_show_window(u32::from(data.show_window));
    console_info.set_screen_buffer_size(Size::new(
        i32::from(data.screen_buffer_size.x),
        i32::from(data.screen_buffer_size.y),
    ));
    console_info.set_window_size(Size::new(i32::from(data.window_size.x), i32::from(data.window_size.y)));
    console_info.set_window_origin(Point::new(
        i32::from(data.window_origin.x),
        i32::from(data.window_origin.y),
    ));

    Ok(ConsoleApiConnectInfo {
        console_info,
        console_app: data.console_app != 0,
        window_visible: data.window_visible != 0,
        process_group_id: data.process_group_id,
        title_length: title_bytes,
        title: data.title,
        app_name_length: app_name_bytes,
        app_name: data.application_name,
        cur_dir_length: cur_dir_bytes,
        cur_dir: data.current_directory,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::rc::Rc;

    use crate::console_abi::conmsgl1::Coord;
    use crate::test_device::TestDevice;

    fn filled<const N: usize>(text: &str) -> [u16; N] {
        let mut buffer = [0u16; N];
        for (slot, unit) in buffer.iter_mut().zip(text.encode_utf16()) {
            *slot = unit;
        }
        buffer
    }

    fn sample() -> ConsoleServerMsg {
        ConsoleServerMsg {
            icon_id: 0,
            hot_key: 0x0041,
            startup_flags: 0x0000_0100,
            fill_attribute: 0x0007,
            show_window: 1,
            screen_buffer_size: Coord { x: 120, y: 40 },
            window_size: Coord { x: 100, y: 30 },
            window_origin: Coord { x: 2, y: 3 },
            process_group_id: 44,
            console_app: 1,
            window_visible: 1,
            title_length: 10,
            title: filled("Title"),
            application_name_length: 6,
            application_name: filled("cmd"),
            current_directory_length: 6,
            current_directory: filled("C:\\"),
        }
    }

    #[allow(unsafe_code)]
    fn payload(data: &ConsoleServerMsg) -> Vec<u8> {
        // SAFETY: `ConsoleServerMsg` is plain old data; every byte of it is
        // initialized after the struct literal above.
        unsafe {
            core::slice::from_raw_parts(
                (data as *const ConsoleServerMsg).cast::<u8>(),
                size_of::<ConsoleServerMsg>(),
            )
            .to_vec()
        }
    }

    fn message(data: &ConsoleServerMsg) -> ApiMessage {
        let bytes = payload(data);
        let device = Rc::new(TestDevice {
            payload: bytes.clone(),
            ..TestDevice::default()
        });
        let mut message = ApiMessage::new(device);
        message.packet.descriptor.input_size = bytes.len() as u32;
        message
    }

    #[test]
    fn the_connect_message_becomes_the_startup_settings() {
        let mut message = message(&sample());

        let info = console_initialize_connect_info(&mut message).expect("the message is valid");

        assert!(info.console_app);
        assert!(info.window_visible);
        assert_eq!(info.process_group_id, 44);
        assert_eq!(info.title_length, 10);
        assert_eq!(&info.title[..5], &filled::<5>("Title"));
        assert_eq!(info.app_name_length, 6);
        assert_eq!(&info.app_name[..3], &filled::<3>("cmd"));
        assert_eq!(info.cur_dir_length, 6);
        assert_eq!(&info.cur_dir[..3], &filled::<3>("C:\\"));

        assert_eq!(info.console_info.hot_key(), 0x0041);
        assert_eq!(info.console_info.startup_flags(), 0x0000_0100);
        assert_eq!(info.console_info.fill_attribute(), 0x0007);
        assert_eq!(info.console_info.show_window(), 1);
        assert_eq!(info.console_info.screen_buffer_size(), Size::new(120, 40));
        assert_eq!(info.console_info.window_size(), Size::new(100, 30));
        assert_eq!(info.console_info.window_origin(), Point::new(2, 3));
    }

    #[test]
    fn an_overlong_name_is_invalid() {
        let mut data = sample();
        data.application_name_length = 256;
        let mut message = message(&data);

        assert_eq!(
            console_initialize_connect_info(&mut message),
            Err(NtStatus::INVALID_BUFFER_SIZE)
        );
    }

    #[test]
    fn an_unterminated_title_is_invalid() {
        let mut data = sample();
        data.title_length = 2;
        data.title[1] = 0x0041;
        let mut message = message(&data);

        assert_eq!(
            console_initialize_connect_info(&mut message),
            Err(NtStatus::INVALID_BUFFER_SIZE)
        );
    }

    #[test]
    fn a_zero_length_name_is_accepted() {
        let mut data = sample();
        data.application_name_length = 0;
        data.application_name[0] = 0;
        let mut message = message(&data);

        let info = console_initialize_connect_info(&mut message).expect("an empty name is valid");

        assert_eq!(info.app_name_length, 0);
    }
}
