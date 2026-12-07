//! Reads the terminal's input pipe into the console's input buffer.
//!
//! Ported from `src/host/VtInputThread.cpp`. Upstream runs this on its own
//! thread and shares the console under a lock; the in-process host keeps the
//! console on one thread, so a [`PipeReader`] reads the pipe on a thread and
//! queues the raw bytes, and this pump drains them on the host thread. The loop
//! waits on the reader's event instead of polling, so no timer runs while the
//! session is idle (ADR 104).
//!
//! Both kinds of client are covered: one blocked in a read (whose wait queue the
//! pump notifies) and one waiting on its input handle for input to arrive before
//! it reads.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::cell::RefCell;
use std::fs::File;
use std::rc::Rc;

use host::input_state_machine_engine::InputStateMachineEngine;
use vt::StateMachine;

use crate::console_io::ConsoleIo;
use crate::console_loop::{InputSource, WaitHandle};
use crate::interact::{ConsoleInteractDispatch, ConsoleState};
use crate::pipe_reader::{PipeRead, PipeReader};

/// Feeds the pty input pipe to the input state machine.
pub struct InputPump {
    input: PipeReader,
    machine: StateMachine<InputStateMachineEngine>,
    state: Rc<RefCell<ConsoleState>>,
    /// Bytes read before a client connected, waiting to be parsed.
    pending: Vec<u8>,
}

impl InputPump {
    /// Creates a pump reading `input`, reporting to `state`.
    pub fn new(input: File, state: Rc<RefCell<ConsoleState>>) -> std::io::Result<Self> {
        let dispatch = Box::new(ConsoleInteractDispatch::new(Rc::clone(&state)));
        let engine = InputStateMachineEngine::new(dispatch);
        Ok(Self {
            input: PipeReader::spawn(input)?,
            machine: StateMachine::new(engine),
            state,
            pending: Vec::new(),
        })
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

    fn wake(&self) -> Option<WaitHandle> {
        Some(WaitHandle::new(self.input.event()))
    }

    fn pump(&mut self, io: &mut ConsoleIo<'_>) -> bool {
        self.sync_objects(io);
        // Drain the reader into the pending buffer even when no client has
        // connected, so the reader's event is consumed exactly once per chunk
        // and input typed before the client attaches is kept, not skipped.
        loop {
            match self.input.poll() {
                PipeRead::Bytes(bytes) => self.pending.extend_from_slice(&bytes),
                // The pipe closed: the session is over.
                PipeRead::Closed => return false,
                PipeRead::Empty => break,
            }
        }

        if self.state.borrow().input.is_none() {
            // No client has connected yet; keep the bytes for when it does.
            return true;
        }

        if !self.pending.is_empty() {
            let bytes = std::mem::take(&mut self.pending);
            self.machine.process_string(&bytes);
        }
        true
    }
}
