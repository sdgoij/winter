//! `ConsoleProcessList` — the clients attached to one console.
//!
//! Ported from `src/server/ProcessList.h` and `ProcessList.cpp`. The list owns
//! the process handles, finds them by id or group, is the source of
//! `GetConsoleProcessList`, and copies out the records a Ctrl event needs so the
//! console lock can be released before the event is sent.
//!
//! The port replaces upstream's raw-pointer API with ids: `FreeProcessData`
//! finds the handle by process id instead of accepting a pointer, and the
//! caller's out-parameters become return values. `ModifyConsoleProcessFocus` is
//! not ported: it changes foreground rights through the window layer, which the
//! port does not have.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use core::ptr;

use std::os::windows::io::{FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use crate::process_handle::ConsoleProcessHandle;

/// One process a Ctrl event will be sent to, copied out of the list.
#[derive(Debug)]
pub struct ConsoleProcessTerminationRecord {
    /// A duplicate of the process's handle, or `None` when it could not be
    /// opened or duplicated.
    pub process: Option<OwnedHandle>,
    /// The process id.
    pub process_id: u32,
    /// How many Ctrl-close attempts it has been told about.
    pub terminate_count: u32,
}

/// Why a process list could not be read into the caller's buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessListError {
    /// `E_NOT_SUFFICIENT_BUFFER`; the buffer must hold this many entries.
    NotSufficientBuffer {
        /// The number of process ids in the list.
        required: usize,
    },
}

/// The result of [`ConsoleProcessList::alloc_process_data`].
pub enum AllocProcessData<'a, Client> {
    /// The process was added to the list.
    New(&'a mut ConsoleProcessHandle<Client>),
    /// The process was already attached; upstream's `S_FALSE`.
    AlreadyAttached,
}

/// `ConsoleProcessList`.
/// A console process list: the clients attached to one console.
pub struct ConsoleProcessList<Client> {
    processes: Vec<Box<ConsoleProcessHandle<Client>>>,
}

impl<Client> core::fmt::Debug for ConsoleProcessList<Client> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter
            .debug_struct("ConsoleProcessList")
            .field("processes", &self.processes.len())
            .finish()
    }
}

impl<Client> ConsoleProcessList<Client> {
    /// Creates an empty list.
    pub fn new() -> Self {
        Self { processes: Vec::new() }
    }

    /// `AllocProcessData`. Adds the process unless it is already attached.
    pub fn alloc_process_data(
        &mut self,
        process_id: u32,
        thread_id: u32,
        process_group_id: u32,
    ) -> AllocProcessData<'_, Client> {
        if self.find_process_in_list(process_id).is_some() {
            return AllocProcessData::AlreadyAttached;
        }

        self.processes.push(Box::new(ConsoleProcessHandle::new(
            process_id,
            thread_id,
            process_group_id,
        )));
        let index = self.processes.len() - 1;
        AllocProcessData::New(&mut self.processes[index])
    }

    /// `FreeProcessData`. Removes the process with `process_id`; returns whether
    /// it was in the list.
    pub fn free_process_data(&mut self, process_id: u32) -> bool {
        let Some(index) = self
            .processes
            .iter()
            .position(|process| process.process_id == process_id)
        else {
            return false;
        };

        self.processes.remove(index);
        true
    }

    /// `FindProcessInList`.
    pub fn find_process_in_list(&self, process_id: u32) -> Option<&ConsoleProcessHandle<Client>> {
        self.processes
            .iter()
            .find(|process| process.process_id == process_id)
            .map(|process| &**process)
    }

    /// `FindProcessByGroupId`.
    pub fn find_process_by_group_id(&self, process_group_id: u32) -> Option<&ConsoleProcessHandle<Client>> {
        self.processes
            .iter()
            .find(|process| process.process_group_id() == process_group_id)
            .map(|process| &**process)
    }

    /// `GetRootProcess`.
    pub fn get_root_process(&self) -> Option<&ConsoleProcessHandle<Client>> {
        self.processes
            .iter()
            .find(|process| process.root_process)
            .map(|process| &**process)
    }

    /// `GetOldestProcess`.
    pub fn get_oldest_process(&self) -> Option<&ConsoleProcessHandle<Client>> {
        self.processes.first().map(|process| &**process)
    }

    /// The attached process ids, newest first.
    ///
    /// The pty keeps this snapshot so closing the console can send
    /// `CTRL_CLOSE_EVENT` to each process, as upstream's `SendCloseEvent` does.
    pub fn process_ids(&self) -> Vec<u32> {
        self.processes.iter().rev().map(|process| process.process_id).collect()
    }

    /// `GetProcessList`. Fills `buffer` newest to oldest, as the API expects.
    pub fn get_process_list(&self, buffer: &mut [u32]) -> Result<usize, ProcessListError> {
        if buffer.len() < self.processes.len() {
            return Err(ProcessListError::NotSufficientBuffer {
                required: self.processes.len(),
            });
        }

        for (slot, process) in buffer.iter_mut().zip(self.processes.iter().rev()) {
            *slot = process.process_id;
        }

        Ok(self.processes.len())
    }

    /// `GetTerminationRecordsByGroupId`. Copies out one record per matching
    /// process, newest first, and counts a Ctrl close against each match.
    pub fn get_termination_records_by_group_id(
        &mut self,
        limiting_process_id: u32,
        ctrl_close: bool,
    ) -> Vec<ConsoleProcessTerminationRecord> {
        let mut records = Vec::new();

        for process in self.processes.iter_mut().rev() {
            if limiting_process_id != 0 && process.process_group_id() != limiting_process_id {
                continue;
            }

            if ctrl_close {
                process.increment_terminate_count();
            }

            records.push(ConsoleProcessTerminationRecord {
                process: duplicate_handle(process.get_raw_handle()),
                process_id: process.process_id,
                terminate_count: process.terminate_count(),
            });
        }

        records
    }

    /// `IsEmpty`.
    pub fn is_empty(&self) -> bool {
        self.processes.is_empty()
    }
}

impl<Client> Default for ConsoleProcessList<Client> {
    fn default() -> Self {
        Self::new()
    }
}

/// Duplicates a process handle for a termination record. A handle that cannot be
/// duplicated leaves the record without one, as upstream logs and continues.
#[allow(unsafe_code)]
fn duplicate_handle(process: HANDLE) -> Option<OwnedHandle> {
    let mut duplicate: HANDLE = ptr::null_mut();

    // SAFETY: both process handles are the current process, `process` is a live
    // handle or null, and `duplicate` is a valid out-pointer.
    let duplicated = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            process,
            GetCurrentProcess(),
            &mut duplicate,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if duplicated == 0 {
        return None;
    }

    // SAFETY: the call succeeded, so `duplicate` is an owned handle; the
    // OwnedHandle closes it on drop.
    Some(unsafe { OwnedHandle::from_raw_handle(duplicate) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list_with(processes: &[(u32, u32)]) -> ConsoleProcessList<()> {
        let mut list = ConsoleProcessList::new();
        for &(process_id, group_id) in processes {
            let _ = list.alloc_process_data(process_id, 1, group_id);
        }
        list
    }

    #[test]
    fn a_new_list_is_empty() {
        let list: ConsoleProcessList<()> = ConsoleProcessList::new();

        assert!(list.is_empty());
        assert!(list.get_root_process().is_none());
        assert!(list.get_oldest_process().is_none());
    }

    #[test]
    fn processes_are_found_by_id_and_group() {
        let list = list_with(&[(101, 10), (102, 20)]);

        assert_eq!(list.find_process_in_list(102).map(|p| p.process_id), Some(102));
        assert!(list.find_process_in_list(999).is_none());
        assert_eq!(list.find_process_by_group_id(20).map(|p| p.process_id), Some(102));
        assert!(list.find_process_by_group_id(99).is_none());
    }

    #[test]
    fn a_duplicate_process_is_not_added_twice() {
        let mut list = list_with(&[(101, 10)]);

        assert!(matches!(
            list.alloc_process_data(101, 2, 10),
            AllocProcessData::AlreadyAttached
        ));
        assert_eq!(list.get_process_list(&mut [0u32; 2]), Ok(1));
    }

    #[test]
    fn the_oldest_process_is_the_first_added() {
        let list = list_with(&[(101, 10), (102, 10)]);

        assert_eq!(list.get_oldest_process().map(|p| p.process_id), Some(101));
    }

    #[test]
    fn the_root_process_is_the_marked_one() {
        let mut list = list_with(&[(101, 10), (102, 10)]);
        let AllocProcessData::New(second) = list.alloc_process_data(103, 1, 10) else {
            panic!("the process is new");
        };
        second.root_process = true;

        assert_eq!(list.get_root_process().map(|p| p.process_id), Some(103));
    }

    #[test]
    fn the_process_list_is_newest_to_oldest() {
        let list = list_with(&[(101, 10), (102, 10), (103, 10)]);
        let mut buffer = [0u32; 3];

        assert_eq!(list.get_process_list(&mut buffer), Ok(3));
        assert_eq!(buffer, [103, 102, 101]);
    }

    #[test]
    fn a_small_buffer_reports_the_required_size() {
        let list = list_with(&[(101, 10), (102, 10), (103, 10)]);
        let mut buffer = [0u32; 2];

        assert_eq!(
            list.get_process_list(&mut buffer),
            Err(ProcessListError::NotSufficientBuffer { required: 3 })
        );
    }

    #[test]
    fn freeing_removes_the_process() {
        let mut list = list_with(&[(101, 10)]);

        assert!(list.free_process_data(101));
        assert!(list.is_empty());
        assert!(!list.free_process_data(101));
    }

    #[test]
    fn termination_records_include_every_process_newest_first() {
        let mut list = list_with(&[(101, 10), (102, 20), (103, 30)]);

        let records = list.get_termination_records_by_group_id(0, false);

        let ids: Vec<u32> = records.iter().map(|record| record.process_id).collect();
        assert_eq!(ids, [103, 102, 101]);
        assert!(records.iter().all(|record| record.process.is_none()));
    }

    #[test]
    fn termination_records_can_be_limited_to_a_group() {
        let mut list = list_with(&[(101, 10), (102, 20), (103, 10)]);

        let records = list.get_termination_records_by_group_id(10, false);

        let ids: Vec<u32> = records.iter().map(|record| record.process_id).collect();
        assert_eq!(ids, [103, 101]);
    }

    #[test]
    fn a_ctrl_close_counts_only_the_matches() {
        let mut list = list_with(&[(101, 10), (102, 20), (103, 10)]);

        let records = list.get_termination_records_by_group_id(10, true);

        assert!(records.iter().all(|record| record.terminate_count == 1));
        let untouched = list.find_process_in_list(102).map(|process| process.terminate_count());
        assert_eq!(untouched, Some(0));
    }

    #[test]
    fn a_ctrl_close_accumulates_across_attempts() {
        let mut list = list_with(&[(101, 10)]);

        let _ = list.get_termination_records_by_group_id(0, true);
        let records = list.get_termination_records_by_group_id(0, true);

        assert_eq!(records[0].terminate_count, 2);
    }
}
