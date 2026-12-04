//! Default providers for the in-process console host.
//!
//! The in-process host in [`conpty`](crate::conpty) needs a `SettingsSource`, a
//! `ScreenBufferFactory`, an `IoHostRoutines` and an `ApiRoutines`. The real
//! settings pipeline, screen-buffer factory and API host are the application's
//! and are still being ported; these are the defaults it runs with until then.
//!
//! Windows only, behind the `conhost` feature (ADR 097).

use std::rc::Rc;

use host::console_setup::{LinkSettings, SettingsSource};
use host::registry::ConsoleSettings;
use types::{HResult, NtStatus};

use crate::api_message::ApiMessage;
use crate::api_sorter::{ApiRoutines, ConsoleApiRoutine};
use crate::console_abi::condrv::CdCreateObjectInformation;
use crate::console_abi::conmsgl2::ConsoleCreateScreenBufferMsg;
use crate::console_object::{ClientObject, ConsoleOutputObject, ScreenBufferFactory};
use crate::io_dispatchers::IoHostRoutines;
use crate::process_handle::ConsoleProcessHandle;

/// `SetUpConsole`'s settings source, with no registry and no shortcut: every
/// console starts from the desktop defaults.
pub struct DefaultSettings;

impl SettingsSource for DefaultSettings {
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

/// A `ScreenBufferFactory` that refuses `NEW_OUTPUT`: the portable screen the
/// connect creates is the only one until a factory is ported.
pub struct NoScreenBuffers;

impl ScreenBufferFactory for NoScreenBuffers {
    fn create_screen_buffer(
        &mut self,
        _: &mut ApiMessage,
        _: &CdCreateObjectInformation,
        _: &ConsoleCreateScreenBufferMsg,
    ) -> Result<Rc<ConsoleOutputObject>, NtStatus> {
        Err(NtStatus::UNSUCCESSFUL)
    }
}

/// A disconnect leaves the process record in place; reclaiming it needs the
/// process list, which `ConsoleIo` already borrows.
pub struct NoIoHost;

impl IoHostRoutines for NoIoHost {
    fn remove_console(&mut self, _: &ConsoleProcessHandle<ClientObject>) -> HResult {
        HResult::S_OK
    }
}

/// Answers every console API routine with `E_NOTIMPL`. The host boundary is
/// ported in Phase 1; until then the in-process host can create a console but
/// cannot serve its API calls.
pub struct NotImplementedApi;

impl ApiRoutines for NotImplementedApi {
    fn call(&mut self, _: ConsoleApiRoutine, _: &mut ApiMessage) -> (HResult, bool) {
        (HResult::E_NOTIMPL, false)
    }
}
