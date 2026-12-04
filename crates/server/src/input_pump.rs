//! Reads the terminal's input pipe into the console's input buffer.
//!
//! Ported from `src/host/VtInputThread.cpp`. Upstream runs this on its own
//! thread and shares the console under a lock; the in-process host already owns
//! the console on one thread, so the pump runs where the driver loop would
//! otherwise block: while a read is queued, the host polls the pty's input pipe
//! and feeds each chunk to the input state machine.
//!
//! Polling costs a millisecond of latency. The host loop polls the terminal only
//! while a read is queued and waits on the driver between polls, so a client
//! that reads on one thread and writes on another is served on both sides
//! (the driver read runs on its own thread; see `DriverReader`).
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::cell::RefCell;
use std::fs::File;
use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::ptr;
use std::rc::Rc;
use std::time::Duration;

use host::input_state_machine_engine::InputStateMachineEngine;
use vt::StateMachine;
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

use crate::console_io::ConsoleIo;
use crate::console_loop::InputSource;
use crate::interact::{ConsoleInteractDispatch, ConsoleState};

/// How long the pump waits before looking at the pipe again.
const POLL_INTERVAL: Duration = Duration::from_millis(1);

/// How much of the pipe one pump reads.
const READ_CHUNK: usize = 4096;

/// Feeds the pty input pipe to the input state machine.
pub struct InputPump {
    input: File,
    machine: StateMachine<InputStateMachineEngine>,
    state: Rc<RefCell<ConsoleState>>,
}

impl InputPump {
    /// Creates a pump reading `input`, reporting to `state`.
    pub fn new(input: File, state: Rc<RefCell<ConsoleState>>) -> Self {
        let dispatch = Box::new(ConsoleInteractDispatch::new(Rc::clone(&state)));
        let engine = InputStateMachineEngine::new(dispatch);
        Self {
            input,
            machine: StateMachine::new(engine),
            state,
        }
    }

    /// Points the dispatcher at the console objects the client currently owns.
    fn sync_objects(&self, io: &ConsoleIo<'_>) {
        let mut state = self.state.borrow_mut();
        state.input = io.current_input.as_ref().map(|object| Rc::clone(object.buffer()));
        state.screen = io.current_output.as_ref().map(|object| Rc::clone(object.screen()));
        state.wait_queue = io.current_input.as_ref().map(|object| object.wait_queue());
        state.ctrl = Some(Rc::clone(&io.ctrl));
    }
}

impl InputSource for InputPump {
    fn sync(&mut self, io: &ConsoleIo<'_>) {
        self.sync_objects(io);
    }

    fn pump(&mut self, io: &mut ConsoleIo<'_>) -> bool {
        self.sync_objects(io);
        if self.state.borrow().input.is_none() {
            return false;
        }

        let mut available = 0u32;
        // SAFETY: the handle is live for the pump's life, and only the available
        // byte count is requested.
        let peeked = unsafe {
            PeekNamedPipe(
                self.input.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        };
        if peeked == 0 {
            // The pipe closed: the session is over.
            return false;
        }
        if available == 0 {
            std::thread::sleep(POLL_INTERVAL);
            return true;
        }

        let mut buffer = vec![0u8; (available as usize).min(READ_CHUNK)];
        match self.input.read(&mut buffer) {
            Ok(0) | Err(_) => false,
            Ok(read) => {
                self.machine.process_string(&buffer[..read]);
                true
            }
        }
    }
}
