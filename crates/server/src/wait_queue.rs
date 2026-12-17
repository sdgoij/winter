//! `ConsoleWaitQueue` — the blocks waiting on one process or one console object.
//!
//! Ported from `src/server/WaitQueue.h` and `WaitQueue.cpp`. A wait block joins
//! its process's queue and its object's queue; when either queue can serve it,
//! the block is removed from both.
//!
//! Upstream's `s_CreateWait` finds the two queues through the message's process
//! and object handles. Those handle-table links land with the dispatchers, so
//! [`ConsoleWaitBlock::create`](crate::wait_block::ConsoleWaitBlock::create)
//! takes the queues explicitly for now. `CancelWaitersForScreenBuffer` is
//! deferred with `SCREEN_INFORMATION::s_Remove` (ADR 012), which is what calls
//! it.

use core::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use types::WaitTerminationReason;

use crate::wait_block::ConsoleWaitBlock;

/// A process-wide sequence for queue identity. A block needs to tell "the queue
/// asking" from "the other queue" when it is completed.
static NEXT_QUEUE_ID: AtomicU64 = AtomicU64::new(1);

/// `ConsoleWaitQueue`.
pub struct ConsoleWaitQueue {
    id: u64,
    blocks: Vec<Rc<RefCell<ConsoleWaitBlock>>>,
}

impl ConsoleWaitQueue {
    /// Creates a queue that can be shared by the process or object that owns it
    /// and by the blocks it holds.
    pub fn create() -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            id: NEXT_QUEUE_ID.fetch_add(1, Ordering::Relaxed),
            blocks: Vec::new(),
        }))
    }

    /// The queue's identity.
    pub(crate) const fn id(&self) -> u64 {
        self.id
    }

    /// Adds a block to the tail.
    pub(crate) fn insert(&mut self, block: Rc<RefCell<ConsoleWaitBlock>>) {
        self.blocks.push(block);
    }

    /// Removes a block, if it is here.
    pub(crate) fn remove(&mut self, block: &Rc<RefCell<ConsoleWaitBlock>>) {
        self.blocks.retain(|candidate| !Rc::ptr_eq(candidate, block));
    }

    /// `NotifyWaiters(fNotifyAll)`.
    pub fn notify_waiters(&mut self, notify_all: bool) -> bool {
        self.notify_waiters_with(notify_all, WaitTerminationReason::empty())
    }

    /// `NotifyWaiters(fNotifyAll, TerminationReason)`. Attempts each block in
    /// order; `notify_all` false stops after the first block, whether it
    /// completed or not, as upstream does.
    ///
    /// A raw read (a client that took the console out of line input, such as a
    /// full-screen terminal program) is served before a shell's pending line
    /// read. The shell queues its next read as soon as a GUI-subsystem program
    /// is launched, and without this preference that old read would take the
    /// terminal's reply to the program's query one record at a time.
    pub fn notify_waiters_with(&mut self, notify_all: bool, reason: WaitTerminationReason) -> bool {
        if !notify_all && self.notify_raw_reader(reason) {
            return true;
        }

        let mut notified = false;
        let mut index = 0;

        while index < self.blocks.len() {
            let block = Rc::clone(&self.blocks[index]);
            let completed = block.borrow_mut().notify(reason);

            if completed {
                self.complete(&block);
                notified = true;
            }

            if !notify_all {
                break;
            }
            if !completed {
                index += 1;
            }
        }

        notified
    }

    /// Serves the first queued raw read, if one can complete.
    ///
    /// Used for terminal query replies: only a raw reader is woken, even when
    /// other readers wait in the queue.
    pub fn notify_raw_readers(&mut self) -> bool {
        self.notify_raw_reader(WaitTerminationReason::empty())
    }

    /// Attempts the first raw read in the queue, completing it when it can.
    fn notify_raw_reader(&mut self, reason: WaitTerminationReason) -> bool {
        let index = self.blocks.iter().position(|block| block.borrow().is_raw_read());
        let Some(index) = index else {
            return false;
        };
        let block = Rc::clone(&self.blocks[index]);
        if block.borrow_mut().notify(reason) {
            self.complete(&block);
            true
        } else {
            false
        }
    }

    /// Removes a completed block from this queue and from the other queue it
    /// joined.
    fn complete(&mut self, block: &Rc<RefCell<ConsoleWaitBlock>>) {
        self.remove(block);
        let other_queues: Vec<_> = block.borrow().queues().to_vec();
        for (id, weak) in other_queues {
            if id != self.id
                && let Some(queue) = weak.upgrade()
            {
                queue.borrow_mut().remove(block);
            }
        }
    }

    /// How many blocks are waiting.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether no blocks are waiting.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

impl Drop for ConsoleWaitQueue {
    /// Upstream's destructor wakes every remaining block with `ThreadDying`.
    fn drop(&mut self) {
        self.notify_waiters_with(true, WaitTerminationReason::THREAD_DYING);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api_message::ApiMessage;
    use crate::api_sorter::{API_NUMBER_GETCONSOLEINPUT, API_NUMBER_READCONSOLE, API_NUMBER_WRITECONSOLE};
    use crate::test_device::TestDevice;
    use crate::wait_routine::IWaitRoutine;
    use std::rc::Rc;
    use types::{InputRecord, KeyEventRecord, NtStatus, ReplyDataType};

    #[derive(Debug, Default)]
    struct WaiterState {
        calls: Vec<(WaitTerminationReason, bool)>,
        result: Option<NtStatus>,
        num_bytes: usize,
        control_key_state: u32,
        events: Vec<InputRecord>,
        raw: bool,
    }

    struct RecordingWaiter {
        state: Rc<RefCell<WaiterState>>,
    }

    impl IWaitRoutine for RecordingWaiter {
        fn reply_type(&self) -> ReplyDataType {
            ReplyDataType::Read
        }

        fn is_raw_read(&self) -> bool {
            self.state.borrow().raw
        }

        fn notify(
            &mut self,
            _: &mut ApiMessage,
            reason: WaitTerminationReason,
            is_unicode: bool,
            num_bytes: &mut usize,
            control_key_state: &mut u32,
            output_events: &mut Vec<InputRecord>,
        ) -> Option<NtStatus> {
            self.state.borrow_mut().calls.push((reason, is_unicode));
            let state = self.state.borrow();
            *num_bytes = state.num_bytes;
            *control_key_state = state.control_key_state;
            output_events.extend(state.events.iter().copied());
            state.result
        }
    }

    fn waiter() -> (Rc<RefCell<WaiterState>>, Box<dyn IWaitRoutine>) {
        let state = Rc::new(RefCell::new(WaiterState::default()));
        let routine = Box::new(RecordingWaiter {
            state: Rc::clone(&state),
        });
        (state, routine)
    }

    fn message(api_number: u32, output_size: u32) -> ApiMessage {
        let device = Rc::new(TestDevice::default());
        let mut message = ApiMessage::new(device);
        message.header_mut().api_number = api_number;
        message.packet.descriptor.output_size = output_size;
        message
    }

    fn queues() -> (Rc<RefCell<ConsoleWaitQueue>>, Rc<RefCell<ConsoleWaitQueue>>) {
        (ConsoleWaitQueue::create(), ConsoleWaitQueue::create())
    }

    #[test]
    fn a_completed_wait_leaves_both_queues() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        let _block = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), routine);

        assert!(process.borrow_mut().notify_waiters(false));
        assert!(process.borrow().is_empty());
        assert!(object.borrow().is_empty());
    }

    #[test]
    fn an_incomplete_wait_stays_in_both_queues() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        let _block = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), routine);

        assert!(!process.borrow_mut().notify_waiters(true));
        assert_eq!(process.borrow().len(), 1);
        assert_eq!(object.borrow().len(), 1);

        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        assert!(object.borrow_mut().notify_waiters(false));
        assert!(process.borrow().is_empty());
        assert!(object.borrow().is_empty());
    }

    #[test]
    fn notify_all_false_stops_after_the_first_block() {
        let (process, object) = queues();
        let (first_state, first) = waiter();
        let (second_state, second) = waiter();
        second_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        let _first = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), first);
        let _second = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), second);

        // The first block cannot complete, and the call stops there.
        assert!(!process.borrow_mut().notify_waiters(false));
        assert_eq!(process.borrow().len(), 2);

        // Allowing it to continue reaches the second block.
        first_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        assert!(process.borrow_mut().notify_waiters(true));
        assert!(process.borrow().is_empty());
    }

    #[test]
    fn a_completed_first_block_still_stops_when_not_notifying_all() {
        let (process, object) = queues();
        let (first_state, first) = waiter();
        let (second_state, second) = waiter();
        first_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        second_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        let _first = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), first);
        let _second = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), second);

        assert!(object.borrow_mut().notify_waiters(false));
        assert_eq!(object.borrow().len(), 1);
        assert_eq!(first_state.borrow().calls.len(), 1);
        assert!(
            second_state.borrow().calls.is_empty(),
            "the sweep stops after the first block"
        );
    }

    #[test]
    fn a_raw_reader_is_served_before_an_earlier_line_reader() {
        let (process, object) = queues();
        let (line_state, line) = waiter();
        let (raw_state, raw) = waiter();
        line_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        raw_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        raw_state.borrow_mut().raw = true;
        let _line = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_READCONSOLE, 0), line);
        let _raw = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_READCONSOLE, 0), raw);

        assert!(object.borrow_mut().notify_waiters(false));
        assert_eq!(raw_state.borrow().calls.len(), 1);
        assert!(
            line_state.borrow().calls.is_empty(),
            "the shell's older line read is left alone"
        );
        assert_eq!(object.borrow().len(), 1);
    }

    #[test]
    fn a_reply_wakes_only_a_raw_reader() {
        let (process, object) = queues();
        let (line_state, line) = waiter();
        let (raw_state, raw) = waiter();
        line_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        raw_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        raw_state.borrow_mut().raw = true;
        let _line = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_READCONSOLE, 0), line);
        let _raw = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_READCONSOLE, 0), raw);

        assert!(object.borrow_mut().notify_raw_readers());
        assert_eq!(raw_state.borrow().calls.len(), 1);
        assert!(line_state.borrow().calls.is_empty());
        assert_eq!(object.borrow().len(), 1);
    }

    #[test]
    fn a_reply_with_no_raw_reader_leaves_line_readers_waiting() {
        let (process, object) = queues();
        let (line_state, line) = waiter();
        line_state.borrow_mut().result = Some(NtStatus::SUCCESS);
        let _line = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_READCONSOLE, 0), line);

        assert!(!object.borrow_mut().notify_raw_readers());
        assert!(line_state.borrow().calls.is_empty());
        assert_eq!(object.borrow().len(), 1);
    }

    #[test]
    fn the_queue_drop_wakes_the_blocks_with_thread_dying() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        let _block = ConsoleWaitBlock::create(&process, &object, message(API_NUMBER_WRITECONSOLE, 0), routine);

        drop(process);

        assert!(object.borrow().is_empty());
        let calls = &state.borrow().calls;
        assert!(
            calls[0].0.contains(WaitTerminationReason::THREAD_DYING),
            "the drop must pass ThreadDying"
        );
    }

    #[test]
    fn the_reply_carries_the_blocks_results() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        state.borrow_mut().num_bytes = 5;
        state.borrow_mut().control_key_state = 0x10;
        let mut message = message(API_NUMBER_READCONSOLE, 0);
        message.read_console_mut().process_control_z = 0;
        let block = ConsoleWaitBlock::create(&process, &object, message, routine);

        assert!(process.borrow_mut().notify_waiters(false));

        let block_ref = block.borrow();
        let message = block_ref.message();
        let body = message.read_console();
        assert_eq!(body.num_bytes, 5);
        assert_eq!(body.control_key_state, 0x10);
        assert_eq!(message.complete.io_status.information, 5);
    }

    #[test]
    fn ctrl_z_ends_a_raw_read() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        state.borrow_mut().num_bytes = 1;

        let mut message = message(API_NUMBER_READCONSOLE, 1);
        message.read_console_mut().process_control_z = 1;
        let Ok(buffer) = message.get_output_buffer() else {
            panic!("the message has room for a byte");
        };
        buffer[0] = 0x1a;

        let block = ConsoleWaitBlock::create(&process, &object, message, routine);
        assert!(process.borrow_mut().notify_waiters(false));

        let block_ref = block.borrow();
        let message = block_ref.message();
        assert_eq!(message.read_console().num_bytes, 0);
        assert_eq!(message.complete.io_status.information, 0);
    }

    #[test]
    fn get_console_input_writes_its_records() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        state.borrow_mut().num_bytes = 40;
        state.borrow_mut().events = vec![
            InputRecord::Key(KeyEventRecord::pressed('a')),
            InputRecord::Focus(types::FocusEventRecord { focused: true }),
        ];
        let mut message = message(API_NUMBER_GETCONSOLEINPUT, 40);
        message.get_console_input_mut().unicode = 1;

        let block = ConsoleWaitBlock::create(&process, &object, message, routine);
        assert!(process.borrow_mut().notify_waiters(false));

        let block_ref = block.borrow();
        let message = block_ref.message();
        assert_eq!(message.get_console_input().num_records, 2);
        assert_eq!(message.complete.io_status.information, 40);
        assert!(state.borrow().calls[0].1);
    }

    #[test]
    fn a_write_reply_carries_its_byte_count() {
        let (process, object) = queues();
        let (state, routine) = waiter();
        state.borrow_mut().result = Some(NtStatus::SUCCESS);
        state.borrow_mut().num_bytes = 7;
        let mut message = message(API_NUMBER_WRITECONSOLE, 0);
        message.write_console_mut().unicode = 1;

        let block = ConsoleWaitBlock::create(&process, &object, message, routine);
        assert!(process.borrow_mut().notify_waiters(false));

        assert_eq!(block.borrow().message().write_console().num_bytes, 7);
        assert!(state.borrow().calls[0].1);
    }

    #[test]
    #[should_panic(expected = "a wait cannot be registered")]
    fn a_wait_on_an_unsupported_api_number_panics() {
        let (process, object) = queues();
        let (_state, routine) = waiter();
        let block = ConsoleWaitBlock::create(&process, &object, message(0x0100_0000, 0), routine);

        // Take the block out of the queues first, so the panic does not unwind
        // through a queue drop that would try to notify it again.
        process.borrow_mut().remove(&block);
        object.borrow_mut().remove(&block);

        let _ = block.borrow_mut().notify(WaitTerminationReason::empty());
    }
}
