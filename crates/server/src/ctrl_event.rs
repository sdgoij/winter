//! Console Ctrl events.
//!
//! Ported from `src/host/input.cpp`'s `HandleCtrlEvent` and `ProcessCtrlEvents`,
//! and from `src/interactivity/win32/ConsoleControl.cpp`'s `EndTask`. A Ctrl+C
//! or Ctrl+Break the input parser decodes in processed-input mode does not
//! become an input record: it raises a console Ctrl event for the attached
//! process group.
//!
//! Delivery goes through user32's private `ConsoleControl(ConsoleEndTask)`
//! entry point, which is how conhost reaches CSRSS. A pty host has no window to
//! send `WM_CLOSE` to, and `GenerateConsoleCtrlEvent` only reaches processes
//! sharing the caller's own console, which the pty host is not a member of.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ffi::c_void;
use std::cell::RefCell;
use std::mem;
use std::rc::Rc;
use std::sync::OnceLock;

use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

/// `CTRL_C_EVENT`.
pub const CTRL_C_EVENT: u32 = 0;
/// `CTRL_BREAK_EVENT`.
pub const CTRL_BREAK_EVENT: u32 = 1;
/// `CTRL_CLOSE_EVENT`.
pub const CTRL_CLOSE_EVENT: u32 = 2;

/// `CONSOLE_CTRL_C_FLAG`.
pub const CONSOLE_CTRL_C_FLAG: u32 = 0x0000_0001;
/// `CONSOLE_CTRL_BREAK_FLAG`.
pub const CONSOLE_CTRL_BREAK_FLAG: u32 = 0x0000_0002;
/// `CONSOLE_CTRL_CLOSE_FLAG`.
pub const CONSOLE_CTRL_CLOSE_FLAG: u32 = 0x0000_0004;

/// `ConsoleControl`'s `ConsoleEndTask` command.
const CONSOLE_END_TASK: u32 = 7;

/// `CONSOLEENDTASK`, the payload of a `ConsoleEndTask` request.
#[repr(C)]
struct ConsoleEndTask {
    /// Actually a process id, despite the `HANDLE` type.
    process_id: usize,
    hwnd: usize,
    console_event_code: u32,
    console_flags: u32,
}

/// The signature of user32's private `ConsoleControl`.
type ConsoleControl = unsafe extern "system" fn(u32, *const c_void, u32) -> i32;

/// One Ctrl event waiting to be delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CtrlRequest {
    /// The Win32 Ctrl event code.
    pub event: u32,
    /// The process group to limit the event to; zero is every attached process.
    pub limiting_process_id: u32,
}

/// The console's pending Ctrl events.
///
/// Upstream keeps a `CtrlFlags` bitfield and a `LimitingProcessId` on the
/// console and drains them in `ProcessCtrlEvents`; the queue here keeps the
/// same shape, so the input parser and the API routine can both raise a request
/// and the IO loop delivers it once.
#[derive(Debug, Default)]
pub struct CtrlEvents {
    pending: Vec<CtrlRequest>,
}

impl CtrlEvents {
    /// Creates a shared queue.
    pub fn create() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self::default()))
    }

    /// Queues `event`, ignoring a code no console flag names.
    pub fn request(&mut self, event: u32, limiting_process_id: u32) {
        if ctrl_flag(event) != 0 {
            self.pending.push(CtrlRequest {
                event,
                limiting_process_id,
            });
        }
    }

    /// Takes every queued request, leaving the queue empty.
    pub fn take(&mut self) -> Vec<CtrlRequest> {
        mem::take(&mut self.pending)
    }

    /// Whether no request is queued.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// The `CONSOLE_CTRL_*_FLAG` a Ctrl event code sets, or zero for an unknown one.
pub const fn ctrl_flag(event: u32) -> u32 {
    match event {
        CTRL_C_EVENT => CONSOLE_CTRL_C_FLAG,
        CTRL_BREAK_EVENT => CONSOLE_CTRL_BREAK_FLAG,
        CTRL_CLOSE_EVENT => CONSOLE_CTRL_CLOSE_FLAG,
        _ => 0,
    }
}

/// Delivers `event` to the process with `process_id` through CSRSS.
///
/// The call is best effort, as upstream's `ConsoleControl::EndTask`: a host
/// without the entry point, or a process that has already exited, does nothing.
pub fn end_task(process_id: u32, event: u32, flags: u32) {
    let Some(console_control) = console_control() else {
        return;
    };

    let params = ConsoleEndTask {
        process_id: process_id as usize,
        hwnd: 0,
        console_event_code: event,
        console_flags: flags,
    };

    // SAFETY: `ConsoleControl(ConsoleEndTask, …)` reads a `CONSOLEENDTASK` of
    // the length passed; `params` is exactly that struct and outlives the call.
    unsafe {
        let _ = console_control(
            CONSOLE_END_TASK,
            (&raw const params).cast(),
            mem::size_of::<ConsoleEndTask>() as u32,
        );
    }
}

/// Loads user32's private `ConsoleControl` once.
fn console_control() -> Option<ConsoleControl> {
    static LOADED: OnceLock<Option<ConsoleControl>> = OnceLock::new();

    *LOADED.get_or_init(|| {
        // SAFETY: the module name is NUL-terminated UTF-16, and the resolved
        // symbol has the `NTSTATUS ConsoleControl(CONSOLECONTROL, PVOID, DWORD)`
        // signature declared in `conwinuserrefs.h`.
        unsafe {
            let user32_name: Vec<u16> = "user32.dll".encode_utf16().chain(std::iter::once(0)).collect();
            let user32 = GetModuleHandleW(user32_name.as_ptr());
            if user32.is_null() {
                return None;
            }
            let symbol = GetProcAddress(user32, c"ConsoleControl".as_ptr().cast());
            symbol.map(|function| mem::transmute::<_, ConsoleControl>(function))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_event_has_its_flag() {
        assert_eq!(ctrl_flag(CTRL_C_EVENT), CONSOLE_CTRL_C_FLAG);
        assert_eq!(ctrl_flag(CTRL_BREAK_EVENT), CONSOLE_CTRL_BREAK_FLAG);
        assert_eq!(ctrl_flag(CTRL_CLOSE_EVENT), CONSOLE_CTRL_CLOSE_FLAG);
        assert_eq!(ctrl_flag(CTRL_CLOSE_EVENT + 1), 0);
    }

    #[test]
    fn a_request_keeps_its_group() {
        let events = CtrlEvents::create();
        events.borrow_mut().request(CTRL_C_EVENT, 42);

        assert_eq!(
            events.borrow_mut().take(),
            vec![CtrlRequest {
                event: CTRL_C_EVENT,
                limiting_process_id: 42,
            }]
        );
        assert!(events.borrow().is_empty());
    }

    #[test]
    fn an_unknown_event_is_not_queued() {
        let events = CtrlEvents::create();
        events.borrow_mut().request(0xbeef, 0);

        assert!(events.borrow().is_empty());
    }
}
