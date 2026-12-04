//! The hidden window a headless console exposes through `GetConsoleWindow`.
//!
//! Ported from `InteractivityFactory::CreatePseudoWindow`,
//! `ServiceLocator::LocatePseudoWindow` and the headless half of
//! `ConsoleInputThreadProcWin32` (GH#13066). A pseudoconsole has no real window,
//! but Cygwin and its derivatives use `GetConsoleWindow` to tell a console from
//! a file: given a null handle they silently discard output and reads. Upstream
//! therefore creates a real, invisible window and returns it.
//!
//! Upstream creates the window on the console input thread, which pumps window
//! messages, because a window created on a thread without a pump can hang an
//! owner on a DPI change. This port gives the window its own thread with the
//! same pump.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

#![allow(unsafe_code)]

use core::mem::size_of;
use core::ptr;
use std::sync::mpsc;
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostThreadMessageW,
    RegisterClassExW, TranslateMessage, WM_QUIT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

/// The class upstream registers, `PSEUDO_WINDOW_CLASS`.
const PSEUDO_WINDOW_CLASS: &str = "PseudoConsoleWindow";

/// How long the host waits for its window thread to report the handle.
const CREATE_TIMEOUT: Duration = Duration::from_secs(2);

/// The invisible window `GetConsoleWindow` reports for a pseudoconsole.
pub struct PseudoWindow {
    /// The window handle the console API returns.
    hwnd: HWND,
    /// The thread that created it and pumps its messages.
    thread: Option<std::thread::JoinHandle<()>>,
    /// The pump thread's id, so the window can be asked to stop.
    thread_id: u32,
}

impl core::fmt::Debug for PseudoWindow {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("PseudoWindow")
            .field("hwnd", &self.hwnd)
            .finish_non_exhaustive()
    }
}

impl PseudoWindow {
    /// Creates the window on a thread of its own and returns it once the handle
    /// exists. `None` means the window could not be created; the console then
    /// reports no window, as it did before Cygwin support.
    pub fn create() -> Option<Self> {
        let (ready, created) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("winter-console-window".into())
            .spawn(move || run_window_thread(&ready))
            .ok()?;
        let (hwnd, thread_id) = created.recv_timeout(CREATE_TIMEOUT).ok()??;
        Some(Self {
            hwnd: hwnd as HWND,
            thread: Some(thread),
            thread_id,
        })
    }

    /// The window handle, the value `GetConsoleWindow` reports.
    pub const fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for PseudoWindow {
    fn drop(&mut self) {
        // SAFETY: the thread id belongs to the pump thread, which is still alive
        // (it is joined below), and WM_QUIT is thread-directed.
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The pump thread: register the class, create the window, report it, then
/// dispatch messages until the window is asked to stop.
fn run_window_thread(ready: &mpsc::Sender<Option<(usize, u32)>>) {
    // SAFETY: no arguments; the call reports the calling thread's id.
    let thread_id = unsafe { GetCurrentThreadId() };
    let class_name: Vec<u16> = PSEUDO_WINDOW_CLASS.encode_utf16().chain([0]).collect();
    // SAFETY: a null module name asks for this process's executable; the return
    // is only stored and passed back to the window calls.
    let instance = unsafe { GetModuleHandleW(ptr::null()) };

    let class = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(pseudo_window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: ptr::null_mut(),
        hCursor: ptr::null_mut(),
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: ptr::null_mut(),
    };
    // SAFETY: `class` is fully initialized, `cbSize` matches, and every pointer
    // it carries refers to live storage for the call.
    unsafe { RegisterClassExW(&class) };
    // A failure here is not fatal: the class may already exist from another
    // console in this process, and `CreateWindowExW` reports a real failure.

    // An owned, never-shown popup. `WS_POPUP` is load-bearing (GH#13066): without
    // it `GetAncestor(hwnd, GA_ROOTOWNER)` reports the console window itself.
    // A message-only window is not used: some applications fail on one.
    // SAFETY: the class name and instance are the ones registered above; the
    // window has no parent, menu or parameter.
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
            class_name.as_ptr(),
            ptr::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null_mut(),
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(None);
        return;
    }
    if ready.send(Some((hwnd as usize, thread_id))).is_err() {
        return;
    }

    // SAFETY: every field of `MSG` accepts an all-zero value, and the message is
    // only read after `GetMessageW` fills it.
    let mut message = unsafe { core::mem::zeroed() };
    // SAFETY: the out-pointer is a valid `MSG`; a null window asks for this
    // thread's messages. The loop ends on WM_QUIT (0) or an error (-1).
    while unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } > 0 {
        // SAFETY: `message` was filled by `GetMessageW`.
        unsafe { TranslateMessage(&message) };
        // SAFETY: the same filled message is dispatched to its window.
        unsafe { DispatchMessageW(&message) };
    }
    // SAFETY: the handle was created above on this thread and is not used after.
    unsafe { DestroyWindow(hwnd) };
}

/// The pseudo window's procedure. Upstream forwards visibility and activation
/// to the hosting terminal; a ported host has no terminal window to notify, so
/// the default procedure is enough.
unsafe extern "system" fn pseudo_window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: the system calls this with the message it dispatched to the window.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
