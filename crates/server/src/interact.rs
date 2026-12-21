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
use host::input_buffer::{InputBuffer, InputMode};
use host::screen_info::ScreenInformation;
use types::dispatch_types::{VTInt, WindowManipulationType};
use types::virtual_key::VK_ESCAPE;
use types::{DeviceAttributes, FocusEventRecord, InputRecord};
use utils::Point;

use crate::ctrl_event::{self, CtrlEvents};
use crate::wait_queue::ConsoleWaitQueue;

/// `VK_CANCEL`, the virtual key of Ctrl+Break.
const VK_CANCEL: u16 = 0x03;
/// `VK_C`, the virtual key of the `C` key.
const VK_C: u16 = 0x43;

/// The console objects the input parser reports to.
#[derive(Default)]
pub struct ConsoleState {
    /// The active input buffer, once a client connected.
    pub input: Option<Rc<RefCell<InputBuffer>>>,
    /// The active output screen, once a client connected.
    pub screen: Option<Rc<RefCell<ScreenInformation>>>,
    /// The input object's wait queue, so a queued read can be completed.
    pub wait_queue: Option<Rc<RefCell<ConsoleWaitQueue>>>,
    /// The console's pending Ctrl events, shared with the IO loop and the host
    /// routines so a Ctrl+C becomes a real interrupt.
    pub ctrl: Option<Rc<RefCell<CtrlEvents>>>,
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

    /// Queues a Ctrl event for the whole attached process group.
    fn request_ctrl(&self, event: u32) {
        let ctrl = self.state.borrow().ctrl.clone();
        if let Some(ctrl) = ctrl {
            ctrl.borrow_mut().request(event, 0);
        }
    }

    /// Drops every pending input record, as Ctrl+Break does.
    fn flush_input(&self) {
        let input = self.state.borrow().input.clone();
        if let Some(input) = input {
            input.borrow_mut().flush();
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
        // `HandleGenericKeyEvent`: in processed-input mode a Ctrl+C or Ctrl+Break
        // is an interrupt, not a record. Ctrl+Esc and Alt+Esc never reach the
        // buffer either. Everything else is written as it came in.
        let InputRecord::Key(key) = event else {
            self.append(std::iter::once(*event));
            return;
        };

        let processed = self
            .state
            .borrow()
            .input
            .as_ref()
            .is_some_and(|input| input.borrow().modes().contains(InputMode::PROCESSED));

        if key.control_keys.ctrl() && !key.control_keys.alt() && key.key_down {
            match key.virtual_key {
                VK_C if processed => {
                    self.request_ctrl(ctrl_event::CTRL_C_EVENT);
                    return;
                }
                VK_CANCEL => {
                    self.flush_input();
                    self.request_ctrl(ctrl_event::CTRL_BREAK_EVENT);
                    return;
                }
                VK_ESCAPE => return,
                _ => {}
            }
        } else if key.control_keys.alt() && key.key_down && key.virtual_key == VK_ESCAPE {
            return;
        }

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
        // The input parser's pass-through path carries the terminal's answers
        // to a program's queries (and, in VT input mode, sequences the parser
        // declined). Like an APC reply, they belong to the raw reader that
        // asked, not to a shell's pending line read.
        self.write_reply(string);
    }

    fn write_reply(&self, string: &str) {
        // A terminal's answer to a query belongs to the program that asked,
        // which is a raw reader while it waits for the answer. Appending the
        // records without waking a line reader keeps a shell's pending prompt
        // read from taking them; if no raw reader is waiting yet, the records
        // stay for its next read.
        let input = self.state.borrow().input.clone();
        if let Some(input) = input {
            input.borrow_mut().write_text(string);
        }
        let queue = self.state.borrow().wait_queue.clone();
        if let Some(queue) = queue {
            queue.borrow_mut().notify_raw_readers();
        }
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

    fn focus_changed(&self, focused: bool) {
        // The connected terminal only sends `CSI I`/`CSI O` when the program
        // enabled mode 1004, so this needs no mode check of its own. Upstream
        // also updates the console's focus flag and each process's focus state;
        // only the input record is observable to a client here.
        self.append(std::iter::once(InputRecord::Focus(FocusEventRecord { focused })));
    }

    fn set_device_attributes(&self, _attributes: DeviceAttributes) {
        // Remembering the terminal's DA1 is a parity item for the output
        // engine; the input parser only needs to report it.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ctrl_event::CtrlRequest;
    use types::{ControlKeyState, InputRecord, KeyEventRecord};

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
            ctrl: Some(CtrlEvents::create()),
        }))
    }

    fn ctrl_key(virtual_key: u16) -> InputRecord {
        InputRecord::Key(KeyEventRecord {
            key_down: true,
            repeat_count: 1,
            virtual_key,
            scan_code: 0,
            character: '\0',
            control_keys: ControlKeyState {
                left_ctrl: true,
                ..ControlKeyState::default()
            },
        })
    }

    fn pending_ctrl(state: &Rc<RefCell<ConsoleState>>) -> Vec<CtrlRequest> {
        state.borrow().ctrl.as_ref().unwrap().borrow_mut().take()
    }

    #[test]
    fn input_events_reach_the_buffer() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_input(&[InputRecord::Key(KeyEventRecord::pressed('a'))]);

        assert_eq!(state.borrow().input.as_ref().unwrap().borrow().len(), 1);
    }

    #[test]
    fn a_focus_change_becomes_a_focus_record() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.focus_changed(true);
        dispatch.focus_changed(false);

        let input = state.borrow().input.clone().expect("input");
        let records = input.borrow().peek(2);
        assert_eq!(
            records,
            vec![
                InputRecord::Focus(FocusEventRecord { focused: true }),
                InputRecord::Focus(FocusEventRecord { focused: false }),
            ]
        );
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
    fn a_vt_input_client_reads_an_arrow_sequence_the_engine_declined() {
        use host::input_state_machine_engine::InputStateMachineEngine;
        use vt::StateMachine;

        let state = state();
        state
            .borrow()
            .input
            .as_ref()
            .unwrap()
            .borrow_mut()
            .set_modes(host::input_buffer::InputMode::VIRTUAL_TERMINAL);
        let dispatch = Box::new(ConsoleInteractDispatch::new(Rc::clone(&state)));
        let mut machine = StateMachine::new(InputStateMachineEngine::new(dispatch));

        machine.process_string(b"\x1b[A");

        let input = state.borrow().input.as_ref().unwrap().clone();
        let text: String = input
            .borrow_mut()
            .read(8)
            .iter()
            .filter_map(|record| record.key().map(|key| key.character))
            .collect();
        assert_eq!(text, "\x1b[A");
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

    #[test]
    fn ctrl_c_in_processed_mode_raises_an_interrupt_instead_of_a_record() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_ctrl_key(&ctrl_key(VK_C));

        assert!(state.borrow().input.as_ref().unwrap().borrow().is_empty());
        assert_eq!(
            pending_ctrl(&state),
            vec![CtrlRequest {
                event: ctrl_event::CTRL_C_EVENT,
                limiting_process_id: 0,
            }]
        );
    }

    #[test]
    fn ctrl_c_without_processed_input_is_written() {
        let state = state();
        state
            .borrow()
            .input
            .as_ref()
            .unwrap()
            .borrow_mut()
            .set_modes(InputMode::new_console().without(InputMode::PROCESSED));
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_ctrl_key(&ctrl_key(VK_C));

        assert_eq!(state.borrow().input.as_ref().unwrap().borrow().len(), 1);
        assert!(pending_ctrl(&state).is_empty());
    }

    #[test]
    fn ctrl_break_flushes_the_buffer_and_raises_an_interrupt() {
        let state = state();
        state.borrow().input.as_ref().unwrap().borrow_mut().write_text("ab");
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_ctrl_key(&ctrl_key(VK_CANCEL));

        assert!(state.borrow().input.as_ref().unwrap().borrow().is_empty());
        assert_eq!(pending_ctrl(&state)[0].event, ctrl_event::CTRL_BREAK_EVENT);
    }

    #[test]
    fn ctrl_escape_is_dropped() {
        let state = state();
        let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));

        dispatch.write_ctrl_key(&ctrl_key(VK_ESCAPE));

        assert!(state.borrow().input.as_ref().unwrap().borrow().is_empty());
        assert!(pending_ctrl(&state).is_empty());
    }

    #[test]
    fn a_reply_reaches_a_raw_reader_and_not_a_line_reader() {
        use std::cell::Cell;

        use crate::api_message::ApiMessage;
        use crate::api_sorter::API_NUMBER_READCONSOLE;
        use crate::test_device::TestDevice;
        use crate::wait_block::ConsoleWaitBlock;
        use crate::wait_queue::ConsoleWaitQueue;
        use crate::wait_routine::IWaitRoutine;

        struct RecordingWaiter {
            raw: bool,
            calls: Rc<Cell<usize>>,
        }

        impl IWaitRoutine for RecordingWaiter {
            fn reply_type(&self) -> types::ReplyDataType {
                types::ReplyDataType::Read
            }

            fn is_raw_read(&self) -> bool {
                self.raw
            }

            fn notify(
                &mut self,
                _: &mut ApiMessage,
                _: types::WaitTerminationReason,
                _: bool,
                num_bytes: &mut usize,
                _: &mut u32,
                _: &mut Vec<InputRecord>,
            ) -> Option<types::NtStatus> {
                self.calls.set(self.calls.get() + 1);
                *num_bytes = 0;
                Some(types::NtStatus::SUCCESS)
            }
        }

        let send = |deliver: &dyn Fn(&ConsoleInteractDispatch)| -> (String, usize, usize) {
            let state = state();
            let process = ConsoleWaitQueue::create();
            let object = ConsoleWaitQueue::create();
            state.borrow_mut().wait_queue = Some(Rc::clone(&object));
            let message = || {
                let device = Rc::new(TestDevice::default());
                let mut message = ApiMessage::new(device);
                message.header_mut().api_number = API_NUMBER_READCONSOLE;
                message
            };
            let line_calls = Rc::new(Cell::new(0));
            let raw_calls = Rc::new(Cell::new(0));
            let _line = ConsoleWaitBlock::create(
                &process,
                &object,
                message(),
                Box::new(RecordingWaiter {
                    raw: false,
                    calls: Rc::clone(&line_calls),
                }),
            );
            let _raw = ConsoleWaitBlock::create(
                &process,
                &object,
                message(),
                Box::new(RecordingWaiter {
                    raw: true,
                    calls: Rc::clone(&raw_calls),
                }),
            );

            let dispatch = ConsoleInteractDispatch::new(Rc::clone(&state));
            deliver(&dispatch);

            let input = state.borrow().input.clone().expect("input");
            let text: String = input
                .borrow_mut()
                .read(64)
                .iter()
                .filter_map(|record| record.key().map(|key| key.character))
                .collect();
            (text, raw_calls.get(), line_calls.get())
        };

        let (text, raw_calls, line_calls) = send(&|dispatch| dispatch.write_reply("\x1b_Gi=31;OK\x1b\\"));
        assert_eq!(text, "\x1b_Gi=31;OK\x1b\\");
        assert_eq!(raw_calls, 1, "the raw reader wakes for the reply");
        assert_eq!(line_calls, 0, "the shell's line read is left waiting");

        let (text, raw_calls, line_calls) = send(&|dispatch| dispatch.write_string_raw("\x1b[?1;0;256S"));
        assert_eq!(text, "\x1b[?1;0;256S");
        assert_eq!(raw_calls, 1, "a pass-through reply wakes the raw reader");
        assert_eq!(line_calls, 0, "a pass-through reply leaves the line read waiting");
    }
}
