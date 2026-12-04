//! The console's connect information.
//!
//! Ported from `host/srvinit.cpp`'s `ConsoleInitializeConnectInfo`,
//! `host/conserv.h`'s `CONSOLE_API_CONNECTINFO`, and the creation half of
//! `IoDispatchers::ConsoleHandleConnectionRequest`. A client's first IO carries
//! a `CONSOLE_SERVER_MSG` — the startup sizes, the hot key, the title and the
//! application name — which this module validates, turns into the settings a new
//! console starts with, and uses to build the console a client attaches to.
//!
//! The lengths in that message are byte counts, which is why the checks divide
//! by the width of a `WCHAR` when they index the buffers.
//!
//! What upstream's connect also does and this module does not: the handoff, the
//! accessibility notifier, the console control's focus grant, `ConsoleControl`'s
//! window creation and the ETW trace. The attach path, where the console is
//! already initialized, is not modelled — the portable console is created once.

use core::mem::size_of;

use host::settings::Settings;
use types::NtStatus;
use utils::{Point, Size};

use crate::api_message::ApiMessage;
use crate::console_abi::conmsgl1::{ConsoleServerMsg, MAX_PATH};

#[cfg(all(windows, feature = "conhost"))]
use core::cell::RefCell;
#[cfg(all(windows, feature = "conhost"))]
use std::rc::Rc;

#[cfg(all(windows, feature = "conhost"))]
use host::console_information::{ConsoleFlags, ConsoleInformation};
#[cfg(all(windows, feature = "conhost"))]
use host::input_buffer::InputBuffer;
#[cfg(all(windows, feature = "conhost"))]
use host::screen_info::ScreenInformation;
#[cfg(all(windows, feature = "conhost"))]
use types::HResult;

#[cfg(all(windows, feature = "conhost"))]
use crate::console_abi::condrv::CdConnectionInformation;
#[cfg(all(windows, feature = "conhost"))]
use crate::console_object::{ClientObject, ConsoleInputObject, ConsoleOutputObject};
#[cfg(all(windows, feature = "conhost"))]
use crate::device_comm::IDeviceComm;
#[cfg(all(windows, feature = "conhost"))]
use crate::object_handle::{FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE};
#[cfg(all(windows, feature = "conhost"))]
use crate::process_list::{AllocProcessData, ConsoleProcessList};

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

/// What [`create_console_connection`] produced: the objects the client's handles
/// name and the information the connect reply carries.
#[cfg(all(windows, feature = "conhost"))]
pub struct ConsoleConnection {
    /// The console's input object.
    pub input: Rc<ConsoleInputObject>,
    /// The console's output object, the main screen.
    pub output: Rc<ConsoleOutputObject>,
    /// The process, input and output handles, exchanged through the driver.
    pub information: CdConnectionInformation,
}

/// `ConsoleHandleConnectionRequest`'s creation half. The first client creates
/// the console and its screen objects; a later client attaches to the same
/// input and output objects, which is how one console serves several processes
/// (upstream allocates the console under `CONSOLE_INITIALIZED` and hands every
/// process handles on `gci.pInputBuffer` and the active output buffer).
#[cfg(all(windows, feature = "conhost"))]
#[allow(clippy::too_many_arguments)]
pub fn create_console_connection(
    processes: &Rc<std::cell::RefCell<ConsoleProcessList<ClientObject>>>,
    device_comm: &dyn IDeviceComm,
    info: &ConsoleApiConnectInfo,
    process_id: u32,
    thread_id: u32,
    title: &str,
    settings: &Settings,
    current_input: Option<&Rc<ConsoleInputObject>>,
    current_output: Option<&Rc<ConsoleOutputObject>>,
    console: &mut ConsoleInformation,
) -> Result<ConsoleConnection, NtStatus> {
    let mut list = processes.borrow_mut();
    let process = match list.alloc_process_data(process_id, thread_id, info.process_group_id) {
        AllocProcessData::New(process) => process,
        // Upstream reports S_FALSE here and then carries on with a null process;
        // the port refuses the duplicate instead.
        AllocProcessData::AlreadyAttached => return Err(NtStatus::from_hresult(HResult::E_UNEXPECTED)),
    };
    // Only the connection that creates the console owns it.
    let initialized = console.flags().contains(ConsoleFlags::INITIALIZED);
    process.root_process = !initialized;

    let (input, output) = if initialized {
        // An attach: reuse the console's existing objects rather than replacing
        // the screen the terminal is painting.
        match (current_input, current_output) {
            (Some(input), Some(output)) => (Rc::clone(input), Rc::clone(output)),
            _ => return Err(NtStatus::from_hresult(HResult::E_UNEXPECTED)),
        }
    } else {
        console.set_system_root(&windows_directory());
        let state = console.allocate_console(title, settings);

        let input = ConsoleInputObject::create(Rc::new(RefCell::new(InputBuffer::new())));
        let output = ConsoleOutputObject::create(Rc::new(RefCell::new(ScreenInformation::from_initial_state(&state))));
        console.flags_mut().insert(ConsoleFlags::INITIALIZED);
        (input, output)
    };

    let access = GENERIC_READ | GENERIC_WRITE;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let input_handle = input
        .allocate_io_handle(access, share)
        .map_err(NtStatus::from_hresult)?;
    let output_handle = output
        .allocate_io_handle(access, share)
        .map_err(NtStatus::from_hresult)?;
    process.input_handle = Some(input_handle);
    process.output_handle = Some(output_handle);

    console.allocate_command_history(&application_name(info), settings);

    Ok(ConsoleConnection {
        input,
        output,
        information: process.get_connection_information(device_comm),
    })
}

/// The Windows directory, as `GetWindowsDirectoryW` reports it, which the
/// original title is unexpanded against.
#[cfg(all(windows, feature = "conhost"))]
#[allow(unsafe_code)]
fn windows_directory() -> String {
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;

    // `MAX_PATH` characters is what upstream gives the call.
    let mut buffer = [0u16; 260];
    // SAFETY: `buffer` is a valid writable buffer of the length passed.
    let length = unsafe { GetWindowsDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
    let length = usize::try_from(length).unwrap_or(0).min(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

/// The application name the connect message carries, as a string.
#[cfg(all(windows, feature = "conhost"))]
fn application_name(info: &ConsoleApiConnectInfo) -> String {
    let units = (usize::try_from(info.app_name_length).unwrap_or(usize::MAX) / 2).min(info.app_name.len());
    String::from_utf16_lossy(&info.app_name[..units])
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

#[cfg(all(test, windows, feature = "conhost"))]
mod connect_tests {
    use super::*;

    use crate::test_device::TestDevice;

    fn info() -> ConsoleApiConnectInfo {
        let mut app_name = [0u16; 128];
        for (slot, unit) in app_name.iter_mut().zip("cmd".encode_utf16()) {
            *slot = unit;
        }

        ConsoleApiConnectInfo {
            console_info: Settings::new(),
            console_app: true,
            window_visible: true,
            process_group_id: 7,
            title_length: 0,
            title: [0u16; MAX_PATH + 1],
            app_name_length: 6,
            app_name,
            cur_dir_length: 0,
            cur_dir: [0u16; MAX_PATH + 1],
        }
    }

    #[test]
    fn a_connection_creates_the_console_and_attaches_the_process() {
        let device = Rc::new(TestDevice::default());
        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let mut console = ConsoleInformation::new();
        let mut settings = Settings::new();
        settings.set_screen_buffer_size(Size::new(100, 30));

        let connection = create_console_connection(
            &processes,
            device.as_ref(),
            &info(),
            44,
            1,
            "Title",
            &settings,
            None,
            None,
            &mut console,
        )
        .expect("the client connects");

        assert_ne!(connection.information.process, 0);
        assert_ne!(connection.information.input, 0);
        assert_ne!(connection.information.output, 0);
        assert_eq!(
            connection.output.screen().borrow().buffer_size().size(),
            Size::new(100, 30)
        );

        let list = processes.borrow();
        let process = list.find_process_in_list(44).expect("the process is attached");
        assert!(process.root_process);
        assert!(process.input_handle.is_some());
        assert!(process.output_handle.is_some());

        assert_eq!(console.title(), "Title");
        assert_eq!(console.history().len(), 1, "a history is allocated for the application");
    }

    #[test]
    fn a_second_connection_for_the_same_process_is_refused() {
        let device = Rc::new(TestDevice::default());
        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let mut console = ConsoleInformation::new();
        let settings = Settings::new();

        create_console_connection(
            &processes,
            device.as_ref(),
            &info(),
            44,
            1,
            "Title",
            &settings,
            None,
            None,
            &mut console,
        )
        .expect("the first connection succeeds");

        let second = create_console_connection(
            &processes,
            device.as_ref(),
            &info(),
            44,
            1,
            "Title",
            &settings,
            None,
            None,
            &mut console,
        );

        let Err(status) = second else {
            panic!("the duplicate is refused");
        };
        assert_eq!(status, NtStatus::from_hresult(HResult::E_UNEXPECTED));
    }

    #[test]
    fn a_second_process_attaches_to_the_first_console() {
        let device = Rc::new(TestDevice::default());
        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let mut console = ConsoleInformation::new();
        let settings = Settings::new();

        let first = create_console_connection(
            &processes,
            device.as_ref(),
            &info(),
            44,
            1,
            "Title",
            &settings,
            None,
            None,
            &mut console,
        )
        .expect("the first client connects");

        let second = create_console_connection(
            &processes,
            device.as_ref(),
            &info(),
            45,
            2,
            "Another",
            &settings,
            Some(&first.input),
            Some(&first.output),
            &mut console,
        )
        .expect("the second client attaches");

        assert!(
            Rc::ptr_eq(&first.input, &second.input),
            "an attaching process shares the console's input buffer"
        );
        assert!(
            Rc::ptr_eq(&first.output, &second.output),
            "an attaching process shares the console's screen"
        );
        assert!(!second.output.screen().borrow().text_buffer().is_alternate());

        let list = processes.borrow();
        assert!(list.find_process_in_list(44).expect("the first process").root_process);
        assert!(!list.find_process_in_list(45).expect("the second process").root_process);
    }
}
