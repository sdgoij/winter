//! The production [`IInteractDispatch`](adapter::IInteractDispatch).
//!
//! Ported from `src/terminal/adapter/InteractDispatch.cpp`. The input parser
//! calls this with what it decoded; this writes the records into the console's
//! input buffer, moves the cursor the terminal reported, and wakes a queued
//! read.
//!
//! Upstream reaches the console through `ServiceLocator`; the in-process host
//! already owns it, so the same state arrives through [`ConsoleState`]. The
//! state is filled in by the IO loop when a client connects, which is why every
//! object is an `Option`.

use std::cell::RefCell;
use std::rc::Rc;

use adapter::IInteractDispatch;
use host::input_buffer::InputBuffer;
use host::screen_info::ScreenInformation;
use types::dispatch_types::{VTInt, WindowManipulationType};
use types::{DeviceAttributes, InputRecord};
use utils::Point;

use crate::wait_queue::ConsoleWaitQueue;

/// The console objects the input parser reports to.
#[derive(Default)]
pub struct ConsoleState {
    /// The active input buffer, once a client connected.
    pub input: Option<Rc<RefCell<InputBuffer>>>,
    /// The active output screen, once a client connected.
    pub screen: Option<Rc<RefCell<ScreenInformation>>>,
    /// The input object's wait queue, so a queued read can be completed.
    pub wait_queue: Option<Rc<RefCell<ConsoleWaitQueue>>>,
}

/// `InteractDispatch`: the input parser's host side.
pub struct ConsoleInteractDispatch {
    state: Rc<RefCell<ConsoleState>>,
}

impl ConsoleInteractDispatch {
    /// Creates a dispatcher reporting to `state`.
    pub fn new(state: Rc<RefCell<ConsoleState>>) -> Self {
        Self { state }
    }

    /// Wakes whatever read is queued on the input object.
    fn notify_readers(&self) {
        let queue = self.state.borrow().wait_queue.clone();
        if let Some(queue) = queue {
            queue.borrow_mut().notify_waiters(false);
        }
    }

    /// Appends records, dropping the buffer borrow before readers are woken.
    fn append(&self, records: impl IntoIterator<Item = InputRecord>) {
        let input = self.state.borrow().input.clone();
        if let Some(input) = input {
            input.borrow_mut().write_events(records);
            self.notify_readers();
        }
    }
}

impl std::fmt::Debug for ConsoleState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleState")
            .field("input", &self.input.is_some())
            .field("screen", &self.screen.is_some())
            .field("wait_queue", &self.wait_queue.is_some())
            .finish()
    }
}

impl std::fmt::Debug for ConsoleInteractDispatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConsoleInteractDispatch").finish_non_exhaustive()
    }
}

impl IInteractDispatch for ConsoleInteractDispatch {
    fn is_vt_input_enabled(&self) -> bool {
        self.state
            .borrow()
            .input
            .as_ref()
            .is_some_and(|input| input.borrow().is_virtual_terminal_input())
    }

    fn write_input(&self, input_events: &[InputRecord]) {
        self.append(input_events.iter().copied());
    }

    fn write_ctrl_key(&self, event: &InputRecord) {
        // Dispatching a real interrupt needs `GenerateConsoleCtrlEvent`, which
        // the host routines do not port yet; the key reaches the client as a
        // record instead.
        self.append(std::iter::once(*event));
    }

    fn write_string(&self, string: &str) {
        // The portable input buffer holds key records, so a character is one
        // record. Upstream keeps a VT-mode string whole; the distinction only
        // matters to a client that reads input records byte for byte.
        let input = self.state.borrow().input.clone();
        if let Some(input) = input {
            input.borrow_mut().write_text(string);
            self.notify_readers();
        }
    }

    fn write_string_raw(&self, string: &str) {
        self.write_string(string);
    }

    fn window_manipulation(&self, _function: WindowManipulationType, _parameter1: VTInt, _parameter2: VTInt) {
        // A pty resize arrives on the signal pipe, not through this parser.
    }

    fn move_cursor(&self, row: VTInt, col: VTInt) {
        let screen = self.state.borrow().screen.clone();
        let Some(screen) = screen else {
            return;
        };
        let (left, top, right, bottom) = {
            let screen = screen.borrow();
            let viewport = screen.viewport();
            (
                viewport.left(),
                viewport.top(),
                viewport.right_inclusive(),
                viewport.bottom_inclusive(),
            )
        };

        // VT coordinates start at 1,1 and are relative to the viewport.
        let x = (col - 1 + left).clamp(left, right);
        let y = (row - 1 + top).clamp(top, bottom);
        let _ = screen.borrow_mut().set_cursor_position(Point::new(x, y));
    }

    fn focus_changed(&self, _focused: bool) {
        // A pty has no window focus of its own; the connected terminal reports
        // focus to the client through the input buffer, not the console.
    }

    fn set_device_attributes(&self, _attributes: DeviceAttributes) {
        // Remembering the terminal's DA1 is a parity item for the output
        // engine; the input parser only needs to report it.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::{InputRecord, KeyEventRecord};

    fn state() -> Rc<RefCell<ConsoleState>> {
        Rc::new(RefCell::new(ConsoleState {
            input: Some(Rc::new(RefCell::new(InputBuffer::new()))),
            screen: Some(Rc::new(RefCell::new(ScreenInformation::new(
                10,
                5,
                0,
                types::TextAttribute::new(),
                types::TextAttribute::new(),
            )))),
            wait_queue: None,
        }))
    }

    #[test]
    fn input_events_reach_the_buffer() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_input(&[InputRecord::Key(KeyEventRecord::pressed('a'))]);

        assert_eq!(state.borrow().input.as_ref().unwrap().borrow().len(), 1);
    }

    #[test]
    fn a_string_becomes_one_record_per_character() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_string("hi");

        assert_eq!(state.borrow().input.as_ref().unwrap().borrow().len(), 2);
    }

    #[test]
    fn a_cursor_report_moves_the_console_cursor() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.move_cursor(2, 4);

        let screen = state.borrow().screen.as_ref().unwrap().clone();
        assert_eq!(screen.borrow().cursor_position(), Point::new(3, 1));
    }

    #[test]
    fn a_cursor_report_is_clamped_to_the_viewport() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.move_cursor(99, 99);

        let screen = state.borrow().screen.as_ref().unwrap().clone();
        assert_eq!(screen.borrow().cursor_position(), Point::new(9, 4));
    }

    #[test]
    fn vt_input_mode_follows_the_buffer() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        assert!(!dispatch.is_vt_input_enabled());

        state
            .borrow()
            .input
            .as_ref()
            .unwrap()
            .borrow_mut()
            .set_modes(host::input_buffer::InputMode::VIRTUAL_TERMINAL);

        assert!(dispatch.is_vt_input_enabled());
    }

    #[test]
    fn the_input_parser_writes_through_the_dispatch() {
        use host::input_state_machine_engine::InputStateMachineEngine;
        use vt::StateMachine;

        let state = state();
        let dispatch = Box::new(ConsoleInteractDispatch::new(Rc::clone(&state)));
        let mut machine = StateMachine::new(InputStateMachineEngine::new(dispatch));

        machine.process_string(b"a");

        let input = state.borrow().input.as_ref().unwrap().clone();
        let mut input = input.borrow_mut();
        // A printable key becomes a down and an up record.
        assert_eq!(input.len(), 2);
        assert_eq!(input.read(1)[0].key().map(|key| key.character), Some('a'));
    }
}
