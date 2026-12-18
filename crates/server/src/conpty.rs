//! ConPTY — the Windows pseudo terminal.
//!
//! This is the port's own backend (ADR 016); upstream has no pty. It creates a
//! pseudoconsole, starts the client attached to it, and keeps the two pipe ends
//! the terminal reads and writes.
//!
//! `unsafe` is confined to this module by the allow on its declaration in
//! `lib.rs`.

#[cfg(feature = "conhost")]
use std::cell::RefCell;
use std::ffi::{OsStr, OsString, c_void};
use std::fs::File;
use std::io::{self, Read, Write};
use std::mem::{self, size_of};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::os::windows::process::ExitStatusExt;
use std::process::ExitStatus;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(feature = "conhost")]
use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, HANDLE_FLAG_INHERIT, SetHandleInformation};
#[cfg(feature = "conhost")]
use windows_sys::Win32::Storage::FileSystem::{SYNCHRONIZE, WriteFile};
use windows_sys::Win32::System::Console::HPCON;
use windows_sys::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole};
#[cfg(feature = "conhost")]
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
    GetProcessId, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess,
    UpdateProcThreadAttribute, WaitForSingleObject,
};

use crate::device_comm::DeviceComm;
use crate::pty::{PtyCommand, PtySize};

#[cfg(feature = "conhost")]
use std::os::windows::io::OwnedHandle;
#[cfg(feature = "conhost")]
use std::rc::Rc;

#[cfg(feature = "conhost")]
use host::console_arguments::ConsoleArguments;
#[cfg(feature = "conhost")]
use host::console_information::ConsoleInformation;
#[cfg(feature = "conhost")]
use host::delegation_config::DelegationPair;

#[cfg(feature = "conhost")]
use crate::api_table::ApiTable;
#[cfg(feature = "conhost")]
use crate::condrv_device_comm::ConDrvDeviceComm;
#[cfg(feature = "conhost")]
use crate::console_abi::condrv::CdIoServerInformation;
#[cfg(feature = "conhost")]
use crate::console_defaults::{DefaultSettings, NoIoHost, NoScreenBuffers};
#[cfg(feature = "conhost")]
use crate::console_io::ConsoleIo;
#[cfg(feature = "conhost")]
use crate::console_loop::run_with_driver;
#[cfg(feature = "conhost")]
use crate::console_object::ClientObject;
#[cfg(feature = "conhost")]
use crate::device_comm::IDeviceComm;
#[cfg(feature = "conhost")]
use crate::driver_reader::DriverReader;
#[cfg(feature = "conhost")]
use crate::host_routines::HostRoutines;
#[cfg(feature = "conhost")]
use crate::input_pump::InputPump;
#[cfg(feature = "conhost")]
use crate::interact::ConsoleState;
#[cfg(feature = "conhost")]
use crate::paint_loop::VtPaint;
#[cfg(feature = "conhost")]
use crate::process_list::ConsoleProcessList;
#[cfg(feature = "conhost")]
use crate::signal_pump::SignalPump;
#[cfg(feature = "conhost")]
use windows_sys::Win32::System::Threading::{CreateEventW, PROCESS_ALL_ACCESS};

/// A running client attached to a ConPTY pseudoconsole.
pub struct Pty {
    /// The write end of the client's input pipe.
    input: File,
    /// The read end of the client's output pipe.
    output: File,
    /// The pseudoconsole; closed once, after the client exits.
    console: Console,
    /// The client process.
    process: HANDLE,
    /// Whether the client has been waited for.
    reaped: bool,
}

// SAFETY: a Win32 handle names a kernel object for the whole process and may be
// used from any thread; this struct owns its handles, so moving it to another
// thread moves that ownership rather than sharing it. The `File`s are already
// `Send`, and reading and writing stay behind `&mut self`.
#[allow(unsafe_code)]
unsafe impl Send for Pty {}

/// The console host behind a pty.
enum Console {
    /// The inbox `CreatePseudoConsole`.
    Inbox(HPCON),
    /// The console host served by this process itself. The server handle is the
    /// terminal's own; a thread runs the ported `console_loop` over it.
    #[cfg(feature = "conhost")]
    InProcess(InProcess),
}

/// A console handle moved to the host thread. `HANDLE` is `*mut c_void`, which
/// is not `Send`; the handle is used only by the thread that owns it.
#[cfg(feature = "conhost")]
struct ThreadHandle(HANDLE);
// SAFETY: every handle is uniquely owned by the thread it is moved into.
#[cfg(feature = "conhost")]
unsafe impl Send for ThreadHandle {}

/// The in-process console host: the pty's attribute value and the thread that
/// serves the server handle.
#[cfg(feature = "conhost")]
struct InProcess {
    /// The `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` value.
    packed: Packed,
    /// The host thread. It exits when the server breaks (the last reference
    /// closes).
    thread: Option<std::thread::JoinHandle<()>>,
    /// The process ids attached to the console. The host keeps it current on
    /// every connect; closing the console must tell these processes to exit,
    /// as upstream's signal thread does through `SendCloseEvent`.
    attached: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
}

/// The ABI `HPCON` points at.
///
/// The OS reads the reference handle out of this structure when it processes
/// `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`, which is how the client gets its
/// console. `winconpty` uses the same layout.
#[cfg(feature = "conhost")]
#[repr(C)]
struct Packed {
    /// The out-of-band signal pipe, our side.
    signal: HANDLE,
    /// What console clients inherit; closing it lets the host exit.
    reference: HANDLE,
    /// The console host process.
    host: HANDLE,
}

impl Console {
    /// The value `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` takes.
    ///
    /// It is only valid while the `Console` is alive and has not moved, which
    /// is the duration of one `CreateProcessW` call.
    fn attribute(&self) -> HPCON {
        match self {
            Console::Inbox(pseudo_console) => *pseudo_console,
            #[cfg(feature = "conhost")]
            Console::InProcess(in_process) => std::ptr::from_ref(&in_process.packed) as HPCON,
        }
    }

    fn resize(&mut self, size: PtySize) -> io::Result<()> {
        match self {
            Console::Inbox(pseudo_console) => {
                // SAFETY: the pseudoconsole is live until `close`.
                let result = unsafe { ResizePseudoConsole(*pseudo_console, coord(size)) };
                if result < 0 { Err(hresult_error(result)) } else { Ok(()) }
            }
            #[cfg(feature = "conhost")]
            Console::InProcess(in_process) => write_resize(in_process.packed.signal, size),
        }
    }

    /// Closes the console exactly once; clearing the handles makes it idempotent.
    fn close(&mut self) {
        match self {
            Console::Inbox(pseudo_console) => {
                if *pseudo_console != 0 {
                    // SAFETY: the handle is live and cleared below.
                    unsafe { ClosePseudoConsole(*pseudo_console) };
                    *pseudo_console = 0;
                }
            }
            #[cfg(feature = "conhost")]
            Console::InProcess(in_process) => {
                // Upstream's `ClosePseudoConsole` ends the host, whose signal
                // thread sends `CTRL_CLOSE_EVENT` to every attached process
                // (`VtIo::SendCloseEvent` -> `CloseConsoleProcessState`). An
                // in-process host dies with its terminal, so the event is sent
                // here, while the console is still alive. This is what reaps a
                // shell's descendants: killing the shell alone leaves them
                // running with a console that no longer exists.
                let mut attached = in_process
                    .attached
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for process_id in attached.drain(..) {
                    crate::ctrl_event::end_task(
                        process_id,
                        crate::ctrl_event::CTRL_CLOSE_EVENT,
                        crate::ctrl_event::CONSOLE_CTRL_CLOSE_FLAG,
                    );
                }
                drop(attached);

                close(in_process.packed.signal);
                in_process.packed.signal = null_mut();
                close(in_process.packed.reference);
                in_process.packed.reference = null_mut();
                close(in_process.packed.host);
                in_process.packed.host = null_mut();
                // Detach rather than join: a client still holding the reference
                // would keep the server (and the thread) alive, and a terminal
                // close must not block on it. The thread ends when the last
                // reference closes.
                let _ = in_process.thread.take();
            }
        }
    }
}

/// Writes the host's three-`u16` resize packet.
#[cfg(feature = "conhost")]
fn write_resize(signal: HANDLE, size: PtySize) -> io::Result<()> {
    // The host reads three machine integers, not a COORD.
    let packet = [PTY_SIGNAL_RESIZE_WINDOW, size.cols, size.rows];
    let mut written = 0u32;
    // SAFETY: the signal handle is live and owned by the console.
    let result = unsafe {
        WriteFile(
            signal,
            packet.as_ptr().cast(),
            size_of::<[u16; 3]>() as u32,
            &mut written,
            null_mut(),
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

impl Pty {
    /// Starts `command` in a new pseudoconsole of `size`.
    pub fn spawn(command: &PtyCommand, size: PtySize) -> io::Result<Self> {
        let (input_read, input_write) = create_pipe()?;
        let (output_read, output_write) = create_pipe()?;

        let mut console = match create_console(size, input_read, output_write) {
            Ok(console) => console,
            Err(error) => {
                close(input_read);
                close(input_write);
                close(output_read);
                close(output_write);
                return Err(error);
            }
        };

        // The console holds its own copies; ours are no longer needed.
        close(input_read);
        close(output_write);

        let attribute = console.attribute();
        // SAFETY: `start_client` builds and deletes its own attribute list, and
        // the console — which `attribute` points into — outlives the call.
        let process = match unsafe { start_client(command, attribute) } {
            Ok(process) => process,
            Err(error) => {
                console.close();
                close(input_write);
                close(output_read);
                return Err(error);
            }
        };

        // SAFETY: both handles are valid pipe ends and are owned by the files.
        let input = unsafe { File::from_raw_handle(input_write) };
        // SAFETY: as above.
        let output = unsafe { File::from_raw_handle(output_read) };

        let mut pty = Self {
            input,
            output,
            console,
            process,
            reaped: false,
        };
        pty.resize(size)?;
        Ok(pty)
    }

    /// Returns an independent handle for reading the client's output.
    ///
    /// A terminal reads on its own thread while it waits for the client, so
    /// the read end can be duplicated and moved out of the `Pty`.
    pub fn try_clone_reader(&self) -> io::Result<PtyReader> {
        Ok(PtyReader(self.output.try_clone()?))
    }

    /// Closes the pseudoconsole and ends the read side.
    ///
    /// A reader blocked in `read` returns end of file once this is called.
    pub fn close(&mut self) {
        self.close_pseudo_console();
    }

    /// Resizes the pseudoconsole.
    pub fn resize(&mut self, size: PtySize) -> io::Result<()> {
        self.console.resize(size)
    }

    /// Returns the client's process id.
    pub fn process_id(&self) -> u32 {
        // SAFETY: the process handle is live for the pty's lifetime.
        unsafe { GetProcessId(self.process) }
    }

    /// Returns the client's process handle, for process queries.
    pub fn process_handle(&self) -> isize {
        self.process as isize
    }

    /// Returns a duplicate of the client's process handle.
    ///
    /// ConPTY keeps the output pipe open after the client exits, so a host that
    /// wants to learn about the exit without polling waits on the process. The
    /// duplicate lets a watcher thread block on it without borrowing the pty.
    /// The caller owns the handle and must pass it to [`wait_for_exit`].
    pub fn duplicate_process_handle(&self) -> io::Result<isize> {
        let mut duplicate: HANDLE = null_mut();
        // SAFETY: `self.process` is a live process handle and the out-pointer is
        // valid; the duplicate is owned by the caller.
        let duplicated = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.process,
                GetCurrentProcess(),
                &mut duplicate,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        };
        if duplicated == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(duplicate as isize)
    }

    /// Waits for the client to exit and returns its status.
    ///
    /// The pseudoconsole stays open so the output pipe can be drained to its
    /// end of file first; `Drop` closes it.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        // SAFETY: the process handle is live until the drop.
        let wait = unsafe { WaitForSingleObject(self.process, INFINITE) };
        if wait != 0 {
            return Err(io::Error::last_os_error());
        }

        let mut code: u32 = 0;
        // SAFETY: the handle and the out-pointer are valid.
        if unsafe { GetExitCodeProcess(self.process, &mut code) } == 0 {
            return Err(io::Error::last_os_error());
        }

        self.reaped = true;
        Ok(ExitStatus::from_raw(code))
    }

    /// Terminates the client.
    pub fn kill(&mut self) -> io::Result<()> {
        // SAFETY: the process handle is live.
        if unsafe { TerminateProcess(self.process, 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _ = self.wait();
        Ok(())
    }

    /// Writes one reply the terminal owes the program.
    ///
    /// The inbox ConPTY's input parser ignores every SOS/PM/APC string, so a
    /// kitty query reply written as bytes never reaches the client. It does
    /// turn Win32 input-mode records into key events, and a client reading its
    /// input receives the `UnicodeChar` those records carry, so a kitty APC is
    /// encoded one record per byte (ADR 095). The in-process host's input
    /// parser reads the APC itself, so the reply keeps its raw form there.
    pub fn write_reply(&mut self, buf: &[u8]) -> io::Result<()> {
        let wrap = match &self.console {
            Console::Inbox(_) => true,
            #[cfg(feature = "conhost")]
            Console::InProcess(_) => false,
        };
        if wrap && kitty_apc(buf) {
            self.input.write_all(&win32_input_records(buf))
        } else {
            self.input.write_all(buf)
        }
    }

    /// Returns the client's exit status once it has exited, without blocking.
    ///
    /// The pseudoconsole keeps its output pipe open after the client exits, so
    /// this is the only way to notice that the shell is gone.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // SAFETY: the process handle is live until the drop, and a zero
        // timeout makes the call a poll.
        match unsafe { WaitForSingleObject(self.process, 0) } {
            WAIT_OBJECT_0 => {
                let mut code: u32 = 0;
                // SAFETY: the handle and the out-pointer are valid.
                if unsafe { GetExitCodeProcess(self.process, &mut code) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                self.reaped = true;
                Ok(Some(ExitStatus::from_raw(code)))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Closes the pseudoconsole exactly once.
    fn close_pseudo_console(&mut self) {
        self.console.close();
    }
}

impl Read for Pty {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.output.read(buf)
    }
}

/// The read half of a [`Pty`], safe to move to another thread.
pub struct PtyReader(File);

impl Read for PtyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Pty {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.input.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.input.flush()
    }
}

/// Whether `bytes` is one complete kitty graphics APC string.
fn kitty_apc(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x1b_G") && bytes.ends_with(b"\x1b\\")
}

/// Encodes `bytes` as Win32 input-mode records, one key-down per byte.
///
/// The record is `Csi Vk ; Sc ; Uc ; Kd ; Cs ; Rc _`; a zero virtual key and
/// scan code leave the console to derive them, and `Uc` is the byte itself.
fn win32_input_records(bytes: &[u8]) -> Vec<u8> {
    use std::fmt::Write as _;

    let mut records = String::with_capacity(bytes.len() * 18);
    for &byte in bytes {
        let _ = write!(records, "\x1b[0;0;{byte};1;0;1_");
    }
    records.into_bytes()
}

impl DeviceComm for Pty {
    fn resize(&mut self, size: PtySize) -> io::Result<()> {
        Self::resize(self, size)
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if !self.reaped {
            // Closing the pseudoconsole with a live client can block, so stop
            // it first.
            let _ = self.kill();
        }
        self.close_pseudo_console();
        if !self.process.is_null() {
            close(self.process);
            self.process = null_mut();
        }
    }
}

/// Starts the client with the pseudoconsole attached.
///
/// # Safety
///
/// `pseudo_console` must be a live pseudoconsole. The attribute list, command
/// line and startup information are all live for the duration of the call.
unsafe fn start_client(command: &PtyCommand, pseudo_console: HPCON) -> io::Result<HANDLE> {
    let mut attribute_size: usize = 0;
    // SAFETY: a null list with a size pointer is the documented size query.
    unsafe { InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attribute_size) };
    if attribute_size == 0 {
        return Err(io::Error::last_os_error());
    }

    // The list is opaque; 16-byte alignment is plenty for it.
    let mut buffer = vec![0u128; attribute_size.div_ceil(size_of::<u128>())];
    let attribute_list = buffer.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

    // SAFETY: the buffer is at least `attribute_size` bytes.
    if unsafe { InitializeProcThreadAttributeList(attribute_list, 1, 0, &mut attribute_size) } == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: the list is initialized with room for one attribute, and the
    // value outlives the call.
    let updated = unsafe {
        UpdateProcThreadAttribute(
            attribute_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            pseudo_console as *const c_void,
            size_of::<HPCON>(),
            null_mut(),
            null_mut(),
        )
    };
    if updated == 0 {
        // SAFETY: the list was initialized above.
        unsafe { DeleteProcThreadAttributeList(attribute_list) };
        return Err(io::Error::last_os_error());
    }

    // SAFETY: a zeroed STARTUPINFOEXW with its cb filled in is the documented
    // initial state.
    let mut startup: STARTUPINFOEXW = unsafe { mem::zeroed() };
    startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
    // Null standard handles with this flag mean the client inherits none; the
    // pseudoconsole supplies its console handles instead. Without the flag the
    // client inherits this process's console and its output escapes the pty.
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.lpAttributeList = attribute_list;

    let mut command_line = wide(&command_line(command));
    let environment = environment_block(command);
    let current_directory = command.working_directory().map(|directory| {
        let mut wide = directory.as_os_str().encode_wide().collect::<Vec<_>>();
        wide.push(0);
        wide
    });
    // SAFETY: a zeroed PROCESS_INFORMATION is the documented initial state.
    let mut process_info: PROCESS_INFORMATION = unsafe { mem::zeroed() };

    let flags = EXTENDED_STARTUPINFO_PRESENT
        | if environment.is_some() {
            CREATE_UNICODE_ENVIRONMENT
        } else {
            0
        };

    // SAFETY: every pointer refers to live storage for the call; the command
    // line is mutable as required.
    let created = unsafe {
        CreateProcessW(
            std::ptr::null(),
            command_line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            flags,
            environment
                .as_ref()
                .map_or(std::ptr::null(), |environment| environment.as_ptr() as *const c_void),
            current_directory
                .as_ref()
                .map_or(std::ptr::null(), |directory| directory.as_ptr()),
            &startup.StartupInfo,
            &mut process_info,
        )
    };

    // SAFETY: the list was initialized above and is no longer needed.
    unsafe { DeleteProcThreadAttributeList(attribute_list) };

    if created == 0 {
        return Err(io::Error::last_os_error());
    }

    // The thread handle is not used.
    close(process_info.hThread);
    Ok(process_info.hProcess)
}

/// Builds the command line `CreateProcessW` parses.
/// Blocks until the client behind a duplicated process handle exits, then
/// closes the handle.
///
/// `handle` must come from [`Pty::duplicate_process_handle`]; the duplicate is
/// owned by the caller and this function releases it. A pty whose stream never
/// ends — ConPTY on Windows — relies on this to tell a host that the shell is
/// gone.
pub fn wait_for_exit(handle: isize) {
    // SAFETY: `handle` is a live process handle owned by the caller; the wait is
    // unbounded by design and the handle is closed afterwards.
    unsafe {
        WaitForSingleObject(handle as HANDLE, INFINITE);
        CloseHandle(handle as HANDLE);
    }
}

fn command_line(command: &PtyCommand) -> OsString {
    let mut line = quote(command.program());
    for argument in command.arguments() {
        line.push(' ');
        line.push_str(&quote(argument));
    }
    OsString::from(line)
}

/// Builds the UTF-16 environment block `CreateProcessW` takes.
///
/// Windows replaces the child's environment with the block rather than merging
/// into it, so an inherited environment is copied first and the command's own
/// variables override it. Keys are sorted case-insensitively, as the block
/// format requires. `None` means inherit the parent's environment unchanged.
fn environment_block(command: &PtyCommand) -> Option<Vec<u16>> {
    if command.inherits_environment() && !command.has_environment() && !command.has_removed_environment() {
        return None;
    }

    let mut variables: std::collections::BTreeMap<String, (OsString, OsString)> = std::collections::BTreeMap::new();
    if command.inherits_environment() {
        for (key, value) in std::env::vars_os() {
            variables.insert(key.to_string_lossy().to_uppercase(), (key, value));
        }
    }
    for key in command.removed_environment() {
        variables.remove(&key.to_string_lossy().to_uppercase());
    }
    for (key, value) in command.environment() {
        variables.insert(
            key.to_string_lossy().to_uppercase(),
            (key.to_os_string(), value.to_os_string()),
        );
    }

    let mut block = Vec::new();
    for (key, value) in variables.values() {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    Some(block)
}

/// Quotes one command-line argument.
///
/// Follows the MSVC rules: an argument with whitespace or a quote is wrapped,
/// backslashes before a quote are doubled, and trailing backslashes are doubled
/// before the closing quote.
fn quote(argument: &OsStr) -> String {
    let text = argument.to_string_lossy();
    if !text.is_empty() && !text.contains([' ', '\t', '"']) {
        return text.into_owned();
    }

    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    let mut backslashes = 0;
    for character in text.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                quoted.push(character);
                backslashes = 0;
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// Converts a size to the `COORD` ConPTY expects.
fn coord(size: PtySize) -> COORD {
    COORD {
        X: size.cols as i16,
        Y: size.rows as i16,
    }
}

/// Creates an anonymous pipe.
fn create_pipe() -> io::Result<(HANDLE, HANDLE)> {
    let mut read: HANDLE = null_mut();
    let mut write: HANDLE = null_mut();
    // SAFETY: both handles are valid out-pointers.
    if unsafe { CreatePipe(&mut read, &mut write, std::ptr::null(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((read, write))
}

/// `PTY_SIGNAL_RESIZE_WINDOW`, one of the out-of-band messages the headless
/// console host reads from its signal pipe.
#[cfg(feature = "conhost")]
const PTY_SIGNAL_RESIZE_WINDOW: u16 = 8;

/// `CREATE_UNICODE_ENVIRONMENT`: the environment block is UTF-16.
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;

/// `GENERIC_ALL`, which the console server handle is opened with.
#[cfg(feature = "conhost")]
const GENERIC_ALL: u32 = 0x1000_0000;
/// The object attributes the console device is opened with.
#[cfg(feature = "conhost")]
const OBJ_CASE_INSENSITIVE: u32 = 0x40;
#[cfg(feature = "conhost")]
const OBJ_INHERIT: u32 = 0x2;
/// The share and open options for the console device.
#[cfg(feature = "conhost")]
const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x7;
#[cfg(feature = "conhost")]
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x20;

/// `ntdll!NtOpenFile`, the only way to open a console device handle.
#[cfg(feature = "conhost")]
type NtOpenFile =
    unsafe extern "system" fn(*mut HANDLE, u32, *const ObjectAttributes, *mut IoStatusBlock, u32, u32) -> i32;

#[cfg(feature = "conhost")]
#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[cfg(feature = "conhost")]
#[repr(C)]
struct ObjectAttributes {
    length: u32,
    root_directory: HANDLE,
    object_name: *mut UnicodeString,
    attributes: u32,
    security_descriptor: *mut c_void,
    security_quality_of_service: *mut c_void,
}

#[cfg(feature = "conhost")]
#[repr(C)]
struct IoStatusBlock {
    status: isize,
    information: usize,
}

/// The inbox pseudoconsole.
fn inbox_console(size: PtySize, input: HANDLE, output: HANDLE) -> io::Result<Console> {
    let mut pseudo_console: HPCON = 0;
    // SAFETY: the handles are live pipes we own, and the out-pointer is a
    // valid HPCON slot.
    let result = unsafe { CreatePseudoConsole(coord(size), input, output, 0, &mut pseudo_console) };
    if result < 0 {
        return Err(hresult_error(result));
    }
    Ok(Console::Inbox(pseudo_console))
}

/// Creates the console behind a pty.
///
/// The console host is served in this process by default (ADR 103): the client
/// talks to the ported host over `\Device\ConDrv`, Winter's terminal answers
/// its queries, and kitty graphics and the other terminal protocols work. The
/// inbox `CreatePseudoConsole` is kept as an escape hatch
/// (`WINTER_INBOX_CONPTY`) and as the fallback when the ported host cannot
/// start; a build without the `conhost` feature has only the inbox host.
fn create_console(size: PtySize, input: HANDLE, output: HANDLE) -> io::Result<Console> {
    #[cfg(feature = "conhost")]
    if std::env::var_os("WINTER_INBOX_CONPTY").is_none()
        && let Some(console) = in_process_console(size, input, output)?
    {
        return Ok(console);
    }
    inbox_console(size, input, output)
}

/// Starts the console host in this process and returns it.
///
/// `Ok(None)` means it could not start; the caller falls back. The host must
/// register its input event before the client attaches, so this waits for the
/// thread to say it is ready.
#[cfg(feature = "conhost")]
fn in_process_console(size: PtySize, input: HANDLE, output: HANDLE) -> io::Result<Option<Console>> {
    let server = open_console_device("\\Device\\ConDrv\\Server", GENERIC_ALL, null_mut(), true, 0)?;
    let reference = match open_console_device(
        "\\Reference",
        GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
        server,
        false,
        FILE_SYNCHRONOUS_IO_NONALERT,
    ) {
        Ok(reference) => reference,
        Err(error) => {
            close(server);
            return Err(error);
        }
    };
    let (signal_host, signal_ours) = match create_signal_pipe() {
        Ok(pipe) => pipe,
        Err(error) => {
            close(server);
            close(reference);
            return Err(error);
        }
    };
    let abort = |handles: &[HANDLE]| {
        for handle in handles {
            close(*handle);
        }
        Ok(None)
    };
    let input_copy = match duplicate_inheritable(input) {
        Ok(handle) => handle,
        Err(_) => return abort(&[server, reference, signal_host, signal_ours]),
    };
    let output_copy = match duplicate_inheritable(output) {
        Ok(handle) => handle,
        Err(_) => return abort(&[server, reference, signal_host, signal_ours, input_copy]),
    };
    let host_process = match duplicate_self_process() {
        Ok(handle) => handle,
        Err(_) => {
            return abort(&[server, reference, signal_host, signal_ours, input_copy, output_copy]);
        }
    };

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let attached = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let host_attached = std::sync::Arc::clone(&attached);
    let server = ThreadHandle(server);
    let input_copy = ThreadHandle(input_copy);
    let output_copy = ThreadHandle(output_copy);
    let signal_host = ThreadHandle(signal_host);
    let thread = match std::thread::Builder::new()
        .name("winter-conhost".into())
        .spawn(move || {
            run_in_process_host(
                server,
                input_copy,
                output_copy,
                signal_host,
                size,
                ready_tx,
                host_attached,
            )
        }) {
        Ok(thread) => thread,
        Err(_) => {
            close(reference);
            close(signal_ours);
            close(host_process);
            return Ok(None);
        }
    };

    match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(true) => Ok(Some(Console::InProcess(InProcess {
            packed: Packed {
                signal: signal_ours,
                reference,
                host: host_process,
            },
            thread: Some(thread),
            attached,
        }))),
        _ => {
            // The thread owns the server and the pipe ends; detach it. Closing
            // the reference breaks the server and lets it exit.
            close(reference);
            close(signal_ours);
            close(host_process);
            drop(thread);
            Ok(None)
        }
    }
}

/// Serves the console in this process until the server breaks.
#[cfg(feature = "conhost")]
fn run_in_process_host(
    server: ThreadHandle,
    input: ThreadHandle,
    output: ThreadHandle,
    signal: ThreadHandle,
    size: PtySize,
    ready: std::sync::mpsc::Sender<bool>,
    attached: std::sync::Arc<std::sync::Mutex<Vec<u32>>>,
) {
    // SAFETY: the handles were created or opened by this process and are moved
    // here once.
    let server = unsafe { OwnedHandle::from_raw_handle(server.0) };
    // The pty's stream handles make this a ConPTY to the settings pipeline: a
    // pty client gets VT processing whatever the registry says (#1965).
    let vt_in = input.0 as usize;
    let vt_out = output.0 as usize;
    // The terminal reads the VT written to this half of the pty; the other half
    // carries its keystrokes in. `output` is the pipe's write end (the host
    // paints into it), `input` is the read end (the host reads keystrokes).
    let vt_output = unsafe { File::from_raw_handle(output.0) };
    let vt_input = unsafe { File::from_raw_handle(input.0) };
    let signal = unsafe { File::from_raw_handle(signal.0) };

    let Ok(comm) = ConDrvDeviceComm::new(server) else {
        let _ = ready.send(false);
        return;
    };
    // The driver read blocks; it runs on its own thread so this loop can keep
    // pumping the terminal's input while a client read is queued.
    let Ok(driver_server) = comm.try_clone_server() else {
        let _ = ready.send(false);
        return;
    };
    let Ok(mut driver) = DriverReader::spawn(driver_server) else {
        let _ = ready.send(false);
        return;
    };
    let device: Rc<dyn IDeviceComm> = Rc::new(comm);

    // SAFETY: no attributes, no name, initially unsignaled, and manual-reset
    // like upstream's `hInputEvent`: the input buffer drives it to the waiting
    // state, so every waiter sees input rather than one of them consuming it.
    let input_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if input_event.is_null() {
        let _ = ready.send(false);
        return;
    }
    // SAFETY: a fresh handle this process owns.
    let _input_event = unsafe { OwnedHandle::from_raw_handle(input_event) };

    // The input parser and the read path share this state, so a cooked read can
    // echo to the active screen. The pumps start before the client attaches, so
    // a failure to start a pipe reader ends the session before it begins.
    let state = Rc::new(RefCell::new(ConsoleState::default()));
    let (Ok(mut input_pump), Ok(mut signal_pump)) =
        (InputPump::new(vt_input, Rc::clone(&state)), SignalPump::new(signal))
    else {
        let _ = ready.send(false);
        return;
    };

    let _ = device.set_server_information(&CdIoServerInformation {
        input_available_event: input_event,
    });
    // The client must not attach before the driver knows the input event.
    let _ = ready.send(true);

    let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
    let console = Rc::new(RefCell::new(ConsoleInformation::new()));
    let ctrl = crate::ctrl_event::CtrlEvents::create();
    let images = Rc::new(RefCell::new(Vec::new()));
    let mut settings = DefaultSettings;
    let mut screen_buffers = NoScreenBuffers;
    let mut io_host = NoIoHost;
    let mut args = ConsoleArguments::new("", vt_in, vt_out);
    // The client's startup information names its own default window, so the
    // console the client attaches to must be told the pty's size instead: the
    // host paints the first frame at the window size, before any resize can
    // reach the terminal.
    args.set_size(
        i16::try_from(size.cols).unwrap_or(i16::MAX),
        i16::try_from(size.rows).unwrap_or(i16::MAX),
    );
    let _ = args.parse_commandline();
    // `--ambiguousIsWide` is conhost's process-wide width setting.
    types::codepoint_width::set_ambiguous_is_wide(args.ambiguous_is_wide());

    // The sorter's entries are bound to the host routines here, the way
    // upstream's `s_ConsoleDispatchTable` names a `Server*` dispatcher per row.
    let mut api = HostRoutines::with_console_and_ctrl(Rc::clone(&console), Rc::clone(&ctrl), Rc::clone(&images));
    api.set_console_state(Rc::clone(&state));
    api.set_process_list(Rc::clone(&processes));
    let replies = api.replies();

    let mut io = ConsoleIo {
        processes: Rc::clone(&processes),
        attached: &attached,
        device_comm: device.as_ref(),
        settings_source: &mut settings,
        launch: &args,
        on_desktop: true,
        input_event,
        interactive: true,
        handoff_target: false,
        delegation_pair: DelegationPair::DEFAULT,
        default_terminal_marker_check_required: false,
        console: Rc::clone(&console),
        current_input: None,
        current_output: None,
        ctrl: Rc::clone(&ctrl),
        images: Rc::clone(&images),
        replies,
        screen_buffers: &mut screen_buffers,
        io_host: &mut io_host,
        handoff: None,
    };
    let mut table = ApiTable::new(&mut api);
    let mut paint = VtPaint::new(vt_output);

    let _ = run_with_driver(
        &device,
        &mut driver,
        &mut table,
        &mut io,
        &mut paint,
        &mut input_pump,
        &mut signal_pump,
    );
}

/// A real handle to this process for `Packed.host`. The pseudo-handle would mean
/// "the current process" in whichever process reads it.
#[cfg(feature = "conhost")]
fn duplicate_self_process() -> io::Result<HANDLE> {
    let current = unsafe { GetCurrentProcess() };
    let mut duplicate: HANDLE = null_mut();
    // SAFETY: the pseudo-handle names this process, and the out-pointer is valid.
    let duplicated = unsafe { DuplicateHandle(current, current, current, &mut duplicate, PROCESS_ALL_ACCESS, 0, 0) };
    if duplicated == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(duplicate)
    }
}

/// Opens a console device object and returns its handle.
#[cfg(feature = "conhost")]
fn open_console_device(name: &str, access: u32, parent: HANDLE, inheritable: bool, options: u32) -> io::Result<HANDLE> {
    let open = nt_open_file().ok_or_else(|| io::Error::other("ntdll!NtOpenFile is missing"))?;

    let mut buffer: Vec<u16> = name.encode_utf16().collect();
    let mut object_name = UnicodeString {
        length: (buffer.len() * size_of::<u16>()) as u16,
        maximum_length: ((buffer.len() + 1) * size_of::<u16>()) as u16,
        buffer: buffer.as_mut_ptr(),
    };
    let attributes = ObjectAttributes {
        length: size_of::<ObjectAttributes>() as u32,
        root_directory: parent,
        object_name: std::ptr::from_mut(&mut object_name),
        attributes: OBJ_CASE_INSENSITIVE | if inheritable { OBJ_INHERIT } else { 0 },
        security_descriptor: null_mut(),
        security_quality_of_service: null_mut(),
    };
    let mut status = IoStatusBlock {
        status: 0,
        information: 0,
    };
    let mut handle: HANDLE = null_mut();

    // SAFETY: every pointer refers to live storage for the call; the name
    // buffer outlives it.
    let result = unsafe {
        open(
            &mut handle,
            access,
            &attributes,
            &mut status,
            FILE_SHARE_READ_WRITE_DELETE,
            options,
        )
    };
    if result < 0 {
        return Err(io::Error::other(format!("NtOpenFile({name}) failed: {result:#010x}")));
    }
    Ok(handle)
}

/// Loads `ntdll!NtOpenFile` once.
#[cfg(feature = "conhost")]
fn nt_open_file() -> Option<NtOpenFile> {
    static LOADED: std::sync::OnceLock<Option<NtOpenFile>> = std::sync::OnceLock::new();

    *LOADED.get_or_init(|| {
        // SAFETY: the module name is NUL-terminated UTF-16, and the symbol
        // has the documented NtOpenFile signature.
        unsafe {
            let ntdll_name: Vec<u16> = "ntdll.dll".encode_utf16().chain(std::iter::once(0)).collect();
            let ntdll = GetModuleHandleW(ntdll_name.as_ptr());
            if ntdll.is_null() {
                return None;
            }
            let symbol = GetProcAddress(ntdll, c"NtOpenFile".as_ptr().cast());
            symbol.map(|function| mem::transmute::<_, NtOpenFile>(function))
        }
    })
}

/// Creates the out-of-band signal pipe, with the host's end inheritable.
#[cfg(feature = "conhost")]
fn create_signal_pipe() -> io::Result<(HANDLE, HANDLE)> {
    let (host, ours) = create_pipe()?;
    // SAFETY: the handle is live and owned here.
    if unsafe { SetHandleInformation(host, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        let error = io::Error::last_os_error();
        close(host);
        close(ours);
        return Err(error);
    }
    Ok((host, ours))
}

/// Duplicates a handle so the console host can inherit it.
#[cfg(feature = "conhost")]
fn duplicate_inheritable(handle: HANDLE) -> io::Result<HANDLE> {
    let mut copy: HANDLE = null_mut();
    // SAFETY: both process handles are the current process, and the out-pointer
    // is valid.
    let result = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            handle,
            GetCurrentProcess(),
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(copy)
}

/// Closes a handle, ignoring failure.
fn close(handle: HANDLE) {
    if !handle.is_null() {
        // SAFETY: the handle is non-null and owned by the caller.
        unsafe { CloseHandle(handle) };
    }
}

/// Wraps an `OsStr` for a wide-character API.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Converts a failed HRESULT to an `io::Error`.
fn hresult_error(result: i32) -> io::Error {
    io::Error::other(format!("HRESULT {result:#010x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    fn shell() -> OsString {
        std::env::var_os("COMSPEC").unwrap_or_else(|| OsString::from("cmd.exe"))
    }

    #[test]
    fn arguments_are_quoted_for_create_process() {
        assert_eq!(quote(OsStr::new("cmd.exe")), "cmd.exe");
        assert_eq!(quote(OsStr::new("echo hi")), "\"echo hi\"");
        assert_eq!(quote(OsStr::new("")), "\"\"");
        assert_eq!(quote(OsStr::new("a\"b")), "\"a\\\"b\"");
        assert_eq!(quote(OsStr::new(r"a\b")), r"a\b");
        assert_eq!(quote(OsStr::new(r"a b\")), "\"a b\\\\\"");
    }

    #[test]
    fn a_command_line_joins_program_and_arguments() {
        let command = PtyCommand::new("program.exe").args(["one", "two words"]);
        assert_eq!(command_line(&command), OsString::from("program.exe one \"two words\""));
    }

    #[test]
    fn a_command_writes_to_its_output() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["/d", "/c", "echo hello"]),
            PtySize::default(),
        )
        .expect("spawn");

        let status = pty.wait().expect("wait");
        assert!(status.success());
        pty.close();

        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("hello"), "output was {text:?}");
    }

    #[test]
    fn the_exit_status_is_reported() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["/d", "/c", "exit 3"]),
            PtySize::default(),
        )
        .expect("spawn");

        assert_eq!(pty.wait().expect("wait").code(), Some(3));
    }

    #[test]
    fn an_environment_block_is_sorted_and_double_terminated() {
        let command = PtyCommand::new("x").env_clear().env("B", "2").env("A", "1");
        let block = environment_block(&command).expect("a block");
        let text = String::from_utf16(&block).expect("utf-16");
        assert_eq!(text, "A=1\0B=2\0\0");
    }

    #[test]
    fn an_unmodified_command_inherits_the_environment() {
        assert!(environment_block(&PtyCommand::new("x")).is_none());
    }

    #[test]
    fn a_removed_variable_is_left_out_of_the_environment_block() {
        let command = PtyCommand::new("x").env_remove("PATH");
        let block = environment_block(&command).expect("a block");
        let text = String::from_utf16(&block).expect("utf-16");
        let has_path = text
            .trim_end_matches('\0')
            .split('\0')
            .filter_map(|entry| entry.split_once('='))
            .any(|(key, _)| key.eq_ignore_ascii_case("PATH"));
        assert!(!has_path, "removed PATH remained in {text:?}");
    }

    #[test]
    fn a_command_sees_the_environment_it_was_given() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell())
                .args(["/d", "/c", "echo %WINTER_TEST_VALUE%"])
                .env("WINTER_TEST_VALUE", "present"),
            PtySize::default(),
        )
        .expect("spawn");

        let status = pty.wait().expect("wait");
        pty.close();
        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
        let text = String::from_utf8_lossy(&output);
        assert!(status.success());
        assert!(text.contains("present"), "output was {text:?}");
    }

    #[test]
    fn a_command_runs_in_the_directory_it_was_given() {
        let directory = std::env::temp_dir().canonicalize().expect("temp dir");
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell())
                .args(["/d", "/c", "cd"])
                .current_dir(&directory),
            PtySize::default(),
        )
        .expect("spawn");

        let status = pty.wait().expect("wait");
        pty.close();
        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
        let text = String::from_utf8_lossy(&output);
        assert!(status.success());
        assert!(
            text.to_lowercase().contains(
                &directory
                    .file_name()
                    .map(|name| name.to_string_lossy().to_lowercase())
                    .unwrap_or_default()
            ),
            "output was {text:?}"
        );
    }

    #[test]
    fn a_running_client_reports_its_process() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["/d", "/c", "exit 0"]),
            PtySize::default(),
        )
        .expect("spawn");

        assert_ne!(pty.process_id(), 0);
        assert_ne!(pty.process_handle(), 0);
        let _ = pty.wait();
    }

    #[test]
    fn input_reaches_the_client() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["/v:on", "/d", "/c", "set /p x= & echo got:!x!"]),
            PtySize::default(),
        )
        .expect("spawn");

        pty.write_all(b"abc\r").expect("write");

        let status = pty.wait().expect("wait");
        assert!(status.success());
        pty.close();

        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("got:abc"), "output was {text:?}");
    }

    #[test]
    fn resize_is_accepted_while_the_client_runs() {
        let mut pty = Pty::spawn(
            &PtyCommand::new(shell()).args(["/d", "/c", "set /p x="]),
            PtySize::default(),
        )
        .expect("spawn");

        pty.resize(PtySize::new(100, 30)).expect("resize");
        pty.write_all(b"\r").expect("write");
        pty.wait().expect("wait");
        pty.close();
        let mut output = Vec::new();
        pty.read_to_end(&mut output).expect("read");
    }

    /// Whether `process_id` names a live process.
    fn alive(process_id: u32) -> bool {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: opening a process by id; the handle is closed below when valid.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        // SAFETY: the handle is live and the out-pointer is valid.
        let read = unsafe { GetExitCodeProcess(handle, &mut code) };
        // SAFETY: the handle came from `OpenProcess` and is closed once.
        unsafe { CloseHandle(handle) };
        read != 0 && code == STILL_ACTIVE as u32
    }

    /// Closing the pty tells every attached process to exit, as upstream's
    /// `ClosePseudoConsole` does through `VtIo::SendCloseEvent`. Without it a
    /// shell's children outlive the pane: the user quits Winter and the video
    /// started from the shell keeps playing.
    #[test]
    fn closing_the_pty_reaps_the_clients_descendants() {
        let pid_file = std::env::temp_dir().join(format!("winter-pty-close-{}.pid", std::process::id()));
        let _ = std::fs::remove_file(&pid_file);

        // `cmd /c ping` is a grandchild of the pty client (PowerShell), so it
        // is attached to the console but is not the process the pty owns.
        let script = format!(
            "$p = Start-Process -NoNewWindow -PassThru cmd.exe -ArgumentList '/c','ping -n 30 127.0.0.1 >nul'; \
             Set-Content -Path '{}' -Value $p.Id; Wait-Process -Id $p.Id",
            pid_file.display()
        );
        let mut pty = Pty::spawn(
            &PtyCommand::new("powershell.exe").args(["-NoLogo", "-NoProfile", "-Command", &script]),
            PtySize::default(),
        )
        .expect("spawn");

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut child = 0;
        while child == 0 && Instant::now() < deadline {
            child = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .unwrap_or(0);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_ne!(child, 0, "the client reports its child's id");
        assert!(alive(child), "the child runs while the console does");

        pty.close();

        let deadline = Instant::now() + Duration::from_secs(10);
        while alive(child) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = std::fs::remove_file(&pid_file);
        assert!(!alive(child), "closing the console ends every attached process");
    }

    #[test]
    fn a_complete_kitty_apc_is_recognised() {
        assert!(kitty_apc(b"\x1b_Gi=31;OK\x1b\\"));
        assert!(!kitty_apc(b"\x1b_Gi=31;OK"), "an unterminated string is not one");
        assert!(!kitty_apc(b"\x1b[?1;2c"), "a CSI response is not an APC");
        assert!(!kitty_apc(b"typed text"));
    }

    #[test]
    fn a_kitty_reply_becomes_one_key_record_per_byte() {
        // `ESC _ G ; O K ESC \` spelled as six Win32 input records. Uc is the
        // byte, Kd is 1 (key down), and the repeat count is 1.
        assert_eq!(win32_input_records(b"\x1b_G;OK\x1b\\").as_slice(), b"\x1b[0;0;27;1;0;1_\x1b[0;0;95;1;0;1_\x1b[0;0;71;1;0;1_\x1b[0;0;59;1;0;1_\x1b[0;0;79;1;0;1_\x1b[0;0;75;1;0;1_\x1b[0;0;27;1;0;1_\x1b[0;0;92;1;0;1_".as_slice());
    }
}

/// Phase 0 spike: does the kernel accept an in-process console host?
///
/// `winconpty.h` says the kernel uses the `\Reference` handle and that the owner
/// of the `\Device\ConDrv\Server` handle is the host; `hConPtyProcess` is only the
/// caller's bookkeeping. This test proves it: Winter's process opens the server,
/// serves it on a thread, passes `GetCurrentProcess()` as `Packed.host`, and a
/// real `cmd /c` talks to it.
///
/// It does not emit VT yet (no `VtIo`), so it asserts the client's API calls
/// reached the in-process server, not that output was painted.
#[cfg(all(test, feature = "conhost"))]
mod in_process_spike {
    use super::*;

    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use host::console_arguments::ConsoleArguments;
    use host::console_information::ConsoleInformation;
    use host::console_setup::{LinkSettings, SettingsSource};
    use host::delegation_config::DelegationPair;
    use host::registry::ConsoleSettings;
    use types::{HResult, NtStatus};

    use crate::api_message::ApiMessage;
    use crate::api_sorter::{ApiRoutines, ConsoleApiRoutine};
    use crate::condrv_device_comm::ConDrvDeviceComm;
    use crate::console_abi::condrv::CdCreateObjectInformation;
    use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
    use crate::console_io::ConsoleIo;
    use crate::console_loop::{NoInput, NoPaint, NoSignal, run};
    use crate::console_object::{ClientObject, ConsoleOutputObject, ScreenBufferFactory};
    use crate::ctrl_event::CtrlEvents;
    use crate::device_comm::IDeviceComm;
    use crate::io_dispatchers::IoHostRoutines;
    use crate::process_handle::ConsoleProcessHandle;
    use crate::process_list::ConsoleProcessList;

    fn shell() -> OsString {
        std::env::var_os("COMSPEC").unwrap_or_else(|| OsString::from("cmd.exe"))
    }

    struct NoSettings;
    impl SettingsSource for NoSettings {
        fn globals(&mut self) -> ConsoleSettings {
            ConsoleSettings::default()
        }
        fn defaults(&mut self) -> ConsoleSettings {
            ConsoleSettings::default()
        }
        fn link(&mut self, _: &str, _: u32) -> Option<LinkSettings> {
            None
        }
        fn for_title(&mut self, _: &str) -> ConsoleSettings {
            ConsoleSettings::default()
        }
    }

    struct NoFactory;
    impl ScreenBufferFactory for NoFactory {
        fn create_screen_buffer(
            &mut self,
            _: &mut ApiMessage,
            _: &CdCreateObjectInformation,
            _: &ConsoleCreateScreenBufferMsg,
        ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
            Err(NtStatus::UNSUCCESSFUL)
        }
    }

    struct NoIoHost;
    impl IoHostRoutines for NoIoHost {
        fn remove_console(&mut self, _: &ConsoleProcessHandle<ClientObject>) -> HResult {
            HResult::S_OK
        }
    }

    /// Records the API routine the client asks for; the host logic is not the
    /// spike.
    struct SpyApi {
        calls: Arc<Mutex<Vec<ConsoleApiRoutine>>>,
    }

    impl ApiRoutines for SpyApi {
        fn call(&mut self, routine: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
            self.calls.lock().expect("spy lock").push(routine);
            (HResult::E_NOTIMPL, false)
        }
    }

    /// A console handle moved to the host thread. `HANDLE` is `*mut c_void`,
    /// which is not `Send`; the handle is only used by the thread that owns it.
    struct SendHandle(HANDLE);
    // SAFETY: the handle is uniquely owned by the thread it is moved into.
    unsafe impl Send for SendHandle {}

    fn serve_host(server: SendHandle, spy: Arc<Mutex<Vec<ConsoleApiRoutine>>>, ready: std::sync::mpsc::Sender<()>) {
        // SAFETY: the handle was opened by this process and is moved here once.
        let server = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(server.0) };
        let Ok(comm) = ConDrvDeviceComm::new(server) else {
            return;
        };
        let device: Rc<dyn IDeviceComm> = Rc::new(comm);

        // The driver needs the event that wakes a blocked read.
        // SAFETY: no attributes, no name, initially unsignaled.
        // SAFETY: as `run_in_process_host`: a manual-reset input event.
        let event =
            unsafe { windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        let _event = if event.is_null() {
            None
        } else {
            // SAFETY: a fresh handle this process owns.
            Some(unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(event) })
        };
        let _ = device.set_server_information(&crate::console_abi::condrv::CdIoServerInformation {
            input_available_event: event,
        });
        // The client must not attach before the driver knows the input event.
        let _ = ready.send(());

        let processes = Rc::new(RefCell::new(ConsoleProcessList::<ClientObject>::new()));
        let console = Rc::new(RefCell::new(ConsoleInformation::new()));
        let mut settings = NoSettings;
        let mut factory = NoFactory;
        let mut io_host = NoIoHost;
        let mut args = ConsoleArguments::new("", 0, 0);
        let _ = args.parse_commandline();

        let attached = std::sync::Mutex::new(Vec::new());
        let mut io = ConsoleIo {
            processes: Rc::clone(&processes),
            attached: &attached,
            device_comm: device.as_ref(),
            settings_source: &mut settings,
            launch: &args,
            on_desktop: true,
            input_event: std::ptr::null_mut(),
            interactive: true,
            handoff_target: false,
            delegation_pair: DelegationPair::DEFAULT,
            default_terminal_marker_check_required: false,
            console: Rc::clone(&console),
            current_input: None,
            current_output: None,
            ctrl: CtrlEvents::create(),
            images: Rc::new(RefCell::new(Vec::new())),
            replies: Arc::new(Mutex::new(Vec::new())),
            screen_buffers: &mut factory,
            io_host: &mut io_host,
            handoff: None,
        };
        let mut api = SpyApi { calls: spy };
        let _ = run(&device, &mut api, &mut io, &mut NoPaint, &mut NoInput, &mut NoSignal);
    }

    #[test]
    fn an_in_process_host_serves_a_real_client() {
        let server = open_console_device("\\Device\\ConDrv\\Server", GENERIC_ALL, null_mut(), true, 0)
            .expect("the console server opens");
        let reference = open_console_device(
            "\\Reference",
            GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE,
            server,
            false,
            FILE_SYNCHRONOUS_IO_NONALERT,
        )
        .expect("the reference opens");
        let (_signal_host, signal_ours) = create_signal_pipe().expect("the signal pipe opens");

        // The server handle moves to the host thread; the parent is done with it.
        let server = SendHandle(server);
        let spy = Arc::new(Mutex::new(Vec::new()));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let host = {
            let spy = Arc::clone(&spy);
            std::thread::Builder::new()
                .name("spike-host".into())
                .spawn(move || serve_host(server, spy, ready_tx))
                .expect("the host thread starts")
        };
        // The client must not attach until the driver knows the input event.
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the host registers its input event before the client starts");

        // The pseudo-handle `GetCurrentProcess()` means "the current process" in
        // whichever process reads it, so the kernel would see the *child*. A
        // real duplicate names this process everywhere.
        let current = unsafe { GetCurrentProcess() };
        let mut host_process: HANDLE = null_mut();
        // SAFETY: the pseudo-handle names this process; the out-pointer is valid;
        // duplicating a process handle within this process is supported.
        let duplicated = unsafe {
            windows_sys::Win32::Foundation::DuplicateHandle(
                current,
                current,
                current,
                &mut host_process,
                windows_sys::Win32::System::Threading::PROCESS_ALL_ACCESS,
                0,
                0,
            )
        };
        assert!(duplicated != 0, "the self process handle duplicates");

        let packed = Packed {
            signal: signal_ours,
            reference,
            // The spike's question: does the kernel accept this process as the
            // console host?
            host: host_process,
        };
        let attribute = std::ptr::from_ref(&packed) as HPCON;

        // `chcp` asks the console for its code pages, so it reaches the server
        // even when a plain `echo` would write to a null standard handle.
        let command = PtyCommand::new(shell()).args(["/d", "/c", "chcp"]);
        // SAFETY: `packed` is live for the call and names the console.
        let created = unsafe { start_client(&command, attribute) };
        let process = match created {
            Ok(process) => process,
            Err(error) => {
                close(packed.signal);
                close(packed.reference);
                let _ = host.join();
                panic!("CreateProcess rejected the in-process host handle: {error}");
            }
        };

        // Let the client run to completion.
        // SAFETY: the process handle is live until it is closed below.
        unsafe { WaitForSingleObject(process, 10_000) };
        let mut exit_code = 0u32;
        // SAFETY: the process handle and out-pointer are valid.
        assert!(unsafe { GetExitCodeProcess(process, &mut exit_code) } != 0);
        assert_eq!(exit_code, 0, "the client ran against the in-process host");

        // Close the reference to break the server, then join the host.
        close(packed.signal);
        close(packed.reference);
        let _ = host.join();
        close(packed.host);
        close(process);

        let calls = spy.lock().expect("spy lock");
        assert!(
            !calls.is_empty(),
            "the client made console API calls through the in-process server (got {})",
            calls.len()
        );
    }
}
