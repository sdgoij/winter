//! Android JNI glue for the platform-neutral mobile handle (ADR 123).
//!
//! Kotlin sees integer connection/terminal tokens, Java strings and byte arrays,
//! and JSON copies of the neutral DTOs. It never sees a Winter type or a raw
//! pointer. The host-side [`register_connection`] function supplies the
//! connection token; the `android-pty` feature adds a PTY-backed export.
//!
//! JNI escapes underscores in native method names as `_1`; export identifiers
//! use that escaped form so Kotlin lookup resolves.
//!
//! `unsafe` is confined to this module's JNI edge. Every raw call has a
//! `SAFETY:` note, and every exported entry point goes through [`ffi_entry`]
//! so a Rust panic becomes a Java error instead of crossing the FFI boundary.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Instant;

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jchar, jint, jlong, jsize, jstring};
#[cfg(feature = "android-pty")]
use winter::session::{PtyCommand, PtySize, Session};
use winter::term_connection::Connection;

use crate::{
    Cell, ColorTableDto, Event, HandleError, InputEvent, KeyEvent, MouseEvent, Scroll, Selection, TerminalHandle,
};

/// An error at the Android/JNI boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JniError {
    InvalidHandle,
    InvalidConnection,
    Closed,
    OwnerStopped,
    Panic(String),
    Jni(String),
    Io(String),
    Serialization(String),
}

impl fmt::Display for JniError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidHandle => formatter.write_str("invalid or closed terminal handle"),
            Self::InvalidConnection => formatter.write_str("invalid or consumed connection token"),
            Self::Closed => formatter.write_str("terminal handle is closed"),
            Self::OwnerStopped => formatter.write_str("terminal owner stopped"),
            Self::Panic(message) => write!(formatter, "rust panic at JNI boundary: {message}"),
            Self::Jni(message) => write!(formatter, "JNI call failed: {message}"),
            Self::Io(message) => write!(formatter, "terminal creation failed: {message}"),
            Self::Serialization(message) => write!(formatter, "DTO serialization failed: {message}"),
        }
    }
}

impl std::error::Error for JniError {}

impl From<HandleError> for JniError {
    fn from(error: HandleError) -> Self {
        match error {
            HandleError::Closed => Self::Closed,
            HandleError::OwnerStopped => Self::OwnerStopped,
        }
    }
}

struct Registry<T> {
    values: HashMap<jlong, T>,
    next: jlong,
}

impl<T> Registry<T> {
    fn new() -> Self {
        Self {
            values: HashMap::new(),
            next: 1,
        }
    }

    fn insert(&mut self, value: T) -> jlong {
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        self.values.insert(id, value);
        id
    }

    fn get(&self, id: jlong) -> Option<&T> {
        self.values.get(&id)
    }

    fn take(&mut self, id: jlong) -> Option<T> {
        self.values.remove(&id)
    }
}

static CONNECTIONS: LazyLock<Mutex<Registry<Box<dyn Connection>>>> = LazyLock::new(|| Mutex::new(Registry::new()));
static HANDLES: LazyLock<Mutex<Registry<TerminalHandle>>> = LazyLock::new(|| Mutex::new(Registry::new()));

fn lock_registry<T>(registry: &Mutex<Registry<T>>) -> MutexGuard<'_, Registry<T>> {
    registry.lock().unwrap_or_else(|error| error.into_inner())
}

/// Registers a host-owned connection and returns its opaque token.
///
/// This is a Rust host API, not a JNI export. The token is the only value that
/// Kotlin receives; the connection itself remains in Rust.
pub fn register_connection(connection: Box<dyn Connection>) -> jlong {
    lock_registry(&CONNECTIONS).insert(connection)
}

/// Creates a terminal from a host-owned connection and stores its opaque handle.
pub fn create_handle(connection: Box<dyn Connection>, columns: i32, rows: i32) -> Result<jlong, JniError> {
    let handle = TerminalHandle::create(connection, columns, rows).map_err(|error| JniError::Io(error.to_string()))?;
    Ok(lock_registry(&HANDLES).insert(handle))
}

fn create_from_connection(connection: jlong, columns: i32, rows: i32) -> Result<jlong, JniError> {
    let connection = {
        let mut registry = lock_registry(&CONNECTIONS);
        registry.take(connection).ok_or(JniError::InvalidConnection)?
    };
    create_handle(connection, columns, rows)
}

fn get_handle(registry: &Registry<TerminalHandle>, id: jlong) -> Result<TerminalHandle, JniError> {
    registry.get(id).cloned().ok_or(JniError::InvalidHandle)
}

fn take_handle(registry: &mut Registry<TerminalHandle>, id: jlong) -> Result<TerminalHandle, JniError> {
    registry.take(id).ok_or(JniError::InvalidHandle)
}

fn with_handle<T>(id: jlong, operation: impl FnOnce(&TerminalHandle) -> Result<T, HandleError>) -> Result<T, JniError> {
    let handle = {
        let registry = lock_registry(&HANDLES);
        get_handle(&registry, id)?
    };
    operation(&handle).map_err(JniError::from)
}

fn close_handle(id: jlong) -> Result<Vec<Event>, JniError> {
    let handle = {
        let mut registry = lock_registry(&HANDLES);
        take_handle(&mut registry, id)?
    };
    handle.close().map_err(JniError::from)
}

fn utf16_units(value: &str) -> Vec<u16> {
    value.encode_utf16().collect()
}

fn decode_utf16(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .map(|result| match result {
            Ok(character) => character,
            Err(_) => char::REPLACEMENT_CHARACTER,
        })
        .collect()
}

fn check_exception(env: &JNIEnv) -> Result<(), JniError> {
    match env.exception_check() {
        Ok(true) => Err(JniError::Jni("Java exception is pending".to_owned())),
        Ok(false) => Ok(()),
        Err(error) => Err(JniError::Jni(error.to_string())),
    }
}

fn new_utf16_string(env: &JNIEnv, value: &str) -> Result<jstring, JniError> {
    let units = utf16_units(value);
    let length = jsize::try_from(units.len()).map_err(|_| JniError::Jni("string is too long for JNI".to_owned()))?;
    let raw_env = env.get_raw();
    if raw_env.is_null() {
        return Err(JniError::Jni("null JNI environment".to_owned()));
    }

    // SAFETY: `raw_env` is the native interface for this JNI call and remains
    // valid for the duration of the call.
    let interface = unsafe { &**raw_env };
    let new_string = interface
        .NewString
        .ok_or_else(|| JniError::Jni("NewString is unavailable".to_owned()))?;

    // SAFETY: `units` contains `length` UTF-16 code units and remains alive for
    // the call. `raw_env` and the JNI interface are valid for this native frame.
    let string = unsafe { new_string(raw_env, units.as_ptr(), length) };
    if string.is_null() {
        return Err(JniError::Jni("NewString returned null".to_owned()));
    }
    check_exception(env)?;
    Ok(string)
}

type ReleaseStringChars = unsafe extern "system" fn(env: *mut jni::sys::JNIEnv, string: jstring, chars: *const jchar);

struct JavaChars {
    env: *mut jni::sys::JNIEnv,
    string: jstring,
    chars: *const jchar,
    release: ReleaseStringChars,
}

impl Drop for JavaChars {
    fn drop(&mut self) {
        // SAFETY: this guard is created only after GetStringChars returns a
        // non-null buffer, and Drop releases that exact buffer once with the
        // same JNI environment and Java string.
        unsafe { (self.release)(self.env, self.string, self.chars) };
    }
}

fn java_string_to_rust(env: &JNIEnv, string: &JString) -> Result<String, JniError> {
    if string.as_raw().is_null() {
        return Err(JniError::Jni("null Java string".to_owned()));
    }
    let raw_env = env.get_raw();
    if raw_env.is_null() {
        return Err(JniError::Jni("null JNI environment".to_owned()));
    }

    // SAFETY: `raw_env` is the native interface for this JNI call and remains
    // valid for the duration of the call.
    let interface = unsafe { &**raw_env };
    let get_length = interface
        .GetStringLength
        .ok_or_else(|| JniError::Jni("GetStringLength is unavailable".to_owned()))?;
    let get_chars = interface
        .GetStringChars
        .ok_or_else(|| JniError::Jni("GetStringChars is unavailable".to_owned()))?;
    let release_chars = interface
        .ReleaseStringChars
        .ok_or_else(|| JniError::Jni("ReleaseStringChars is unavailable".to_owned()))?;

    // SAFETY: the exported JNI signature supplies a Java String and `raw_env`
    // is valid for this native frame.
    let length = unsafe { get_length(raw_env, string.as_raw()) };
    if length < 0 {
        return Err(JniError::Jni("GetStringLength returned a negative length".to_owned()));
    }
    check_exception(env)?;
    if length == 0 {
        return Ok(String::new());
    }

    let mut is_copy: jboolean = 0;
    // SAFETY: the exported JNI signature supplies a Java String, and `is_copy`
    // is a valid output pointer for the duration of the call.
    let chars = unsafe { get_chars(raw_env, string.as_raw(), &mut is_copy) };
    if chars.is_null() {
        return Err(JniError::Jni("GetStringChars returned null".to_owned()));
    }
    let guard = JavaChars {
        env: raw_env,
        string: string.as_raw(),
        chars,
        release: release_chars,
    };
    let length = usize::try_from(length).map_err(|_| JniError::Jni("Java string length does not fit".to_owned()))?;
    // SAFETY: GetStringChars returned a buffer containing `length` UTF-16 code
    // units. The guard releases it on every return and unwind path.
    let units = unsafe { std::slice::from_raw_parts(guard.chars, length) }.to_vec();
    check_exception(env)?;
    Ok(decode_utf16(&units))
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_owned();
    }
    "unknown panic payload".to_owned()
}

fn catch_panic<T>(operation: impl FnOnce() -> T) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(operation)) {
        Ok(value) => Ok(value),
        Err(payload) => Err(panic_message(payload)),
    }
}

fn throw_error(env: &mut JNIEnv, message: &str) {
    let _ = catch_panic(|| env.throw_new("java/lang/IllegalStateException", message));
}

fn ffi_entry<T: Copy>(env: &mut JNIEnv, default: T, operation: impl FnOnce(&mut JNIEnv) -> Result<T, JniError>) -> T {
    match catch_panic(|| operation(env)) {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            throw_error(env, &error.to_string());
            default
        }
        Err(message) => {
            throw_error(env, &JniError::Panic(message).to_string());
            default
        }
    }
}

fn serialization_error(error: serde_json::Error) -> JniError {
    JniError::Serialization(error.to_string())
}

fn parse_json<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, JniError> {
    serde_json::from_str(json).map_err(serialization_error)
}

fn java_json_to_rust<T: serde::de::DeserializeOwned>(env: &JNIEnv, string: &JString) -> Result<T, JniError> {
    let json = java_string_to_rust(env, string)?;
    parse_json(&json)
}

fn json_to_utf16<T: serde::Serialize>(env: &JNIEnv, value: &T) -> Result<jstring, JniError> {
    let json = serde_json::to_string(value).map_err(serialization_error)?;
    new_utf16_string(env, &json)
}

fn optional_utf16_string(env: &JNIEnv, value: Option<String>) -> Result<jstring, JniError> {
    match value {
        Some(value) => new_utf16_string(env, &value),
        None => Ok(std::ptr::null_mut()),
    }
}

fn color_table_json(color_table: &ColorTableDto) -> Result<String, JniError> {
    serde_json::to_string(color_table).map_err(serialization_error)
}

/// Kotlin signature: `create(int columns, int rows, long connection): long`.
/// The connection token is consumed; zero is returned after an error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_create<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    columns: jint,
    rows: jint,
    connection: jlong,
) -> jlong {
    ffi_entry(&mut env, 0, |_| create_from_connection(connection, columns, rows))
}

/// Kotlin signature: `create_pty(String program, int columns, int rows): long`.
/// The host supplies the executable; no shell path or arguments are added.
/// Zero is returned after an error.
#[cfg(feature = "android-pty")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_create_1pty<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    program: JString<'local>,
    columns: jint,
    rows: jint,
) -> jlong {
    ffi_entry(&mut env, 0, |env| {
        let program = java_string_to_rust(env, &program)?;
        let command = PtyCommand::new(program);
        let size = PtySize::new(
            columns.clamp(1, i32::from(u16::MAX)) as u16,
            rows.clamp(1, i32::from(u16::MAX)) as u16,
        );
        let session = Session::spawn(&command, size).map_err(|error| JniError::Io(error.to_string()))?;
        create_handle(Box::new(session), columns, rows)
    })
}

/// Kotlin signature: `input(long handle, String text): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_input<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    text: JString<'local>,
) -> jint {
    ffi_entry(&mut env, -1, |env| {
        let text = java_string_to_rust(env, &text)?;
        with_handle(handle, |handle| handle.input(InputEvent::Text(text))).map(|_| 0)
    })
}

/// Kotlin signature: `paste(long handle, String text): String`.
/// Null is returned after an error; the returned string is the pasted text.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_paste<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    text: JString<'local>,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let text = java_string_to_rust(env, &text)?;
        let pasted = with_handle(handle, |handle| handle.paste(&text))?;
        new_utf16_string(env, &pasted)
    })
}

/// Kotlin signature: `bytes(long handle, byte[] bytes): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_bytes<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    bytes: JByteArray<'local>,
) -> jint {
    ffi_entry(&mut env, -1, |env| {
        let bytes = env
            .convert_byte_array(&bytes)
            .map_err(|error| JniError::Jni(error.to_string()))?;
        with_handle(handle, |handle| handle.bytes(&bytes)).map(|_| 0)
    })
}

/// Kotlin signature: `key(long handle, String event): int`.
/// `event` is the JSON copy of a neutral key event; zero is returned on success.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_key<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    event: JString<'local>,
) -> jint {
    ffi_entry(&mut env, -1, |env| {
        let event: KeyEvent = java_json_to_rust(env, &event)?;
        with_handle(handle, |handle| handle.key(event)).map(|_| 0)
    })
}

/// Kotlin signature: `selection(long handle): String`.
/// The JSON copy is a selection DTO or `null`; null is returned after an error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_selection<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let selection = with_handle(handle, |handle| handle.selection())?;
        json_to_utf16(env, &selection)
    })
}

/// Kotlin signature: `set_selection(long handle, String selection): int`.
/// The JSON copy is a selection DTO or `null`; zero is returned on success.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_set_1selection<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    selection: JString<'local>,
) -> jint {
    ffi_entry(&mut env, -1, |env| {
        let selection: Option<Selection> = java_json_to_rust(env, &selection)?;
        with_handle(handle, |handle| handle.set_selection(selection)).map(|_| 0)
    })
}

/// Kotlin signature: `clear_selection(long handle): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_clear_1selection<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    ffi_entry(&mut env, -1, |_| {
        with_handle(handle, |handle| handle.clear_selection()).map(|_| 0)
    })
}

/// Kotlin signature: `select_all(long handle): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_select_1all<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jint {
    ffi_entry(&mut env, -1, |_| {
        with_handle(handle, |handle| handle.select_all()).map(|_| 0)
    })
}

/// Kotlin signature: `selection_text(long handle): String`.
/// The selected text is returned, or Java null when there is no selection.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_selection_1text<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let text = with_handle(handle, |handle| handle.selection_text())?;
        optional_utf16_string(env, text)
    })
}

/// Kotlin signature: `scroll(long handle, String target): String`.
/// `target` is a JSON scroll DTO; the resulting state is returned as JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_scroll<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    target: JString<'local>,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let target: Scroll = java_json_to_rust(env, &target)?;
        let state = with_handle(handle, |handle| handle.scroll(target))?;
        json_to_utf16(env, &state)
    })
}

/// Kotlin signature: `scroll_state(long handle): String`.
/// The current scroll state is returned as a JSON copy.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_scroll_1state<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let state = with_handle(handle, |handle| handle.scroll_state())?;
        json_to_utf16(env, &state)
    })
}

/// Kotlin signature: `focus(long handle, boolean focused): String`.
/// A program's focus report is returned, or Java null when none was requested.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_focus<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    focused: jboolean,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let report = with_handle(handle, |handle| handle.focus(focused != 0))?;
        optional_utf16_string(env, report)
    })
}

/// Kotlin signature: `press(long handle, int column, int row): int`.
/// The click count is returned; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_press<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    column: jint,
    row: jint,
) -> jint {
    ffi_entry(&mut env, -1, |_| {
        let now = Instant::now();
        let clicks = with_handle(handle, |handle| handle.press(Cell { column, row }, now))?;
        let clicks = jint::try_from(clicks).map_err(|_| JniError::Jni("click count does not fit JNI".to_owned()))?;
        Ok(clicks)
    })
}

/// Kotlin signature: `drag(long handle, int column, int row): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_drag<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    column: jint,
    row: jint,
) -> jint {
    ffi_entry(&mut env, -1, |_| {
        with_handle(handle, |handle| handle.drag(Cell { column, row })).map(|_| 0)
    })
}

/// Kotlin signature: `drag_scroll(long handle, int outside): String`.
/// The resulting scroll state is returned as a JSON copy.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_drag_1scroll<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    outside: jint,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let now = Instant::now();
        let state = with_handle(handle, |handle| handle.drag_scroll(outside, now))?;
        json_to_utf16(env, &state)
    })
}

/// Kotlin signature: `mouse(long handle, String event): boolean`.
/// `event` is a JSON mouse DTO; the result says whether the program took it.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_mouse<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    event: JString<'local>,
) -> jboolean {
    ffi_entry(&mut env, 0, |env| {
        let event: MouseEvent = java_json_to_rust(env, &event)?;
        let taken = with_handle(handle, |handle| handle.mouse(event))?;
        Ok(if taken { 1 } else { 0 })
    })
}

/// Kotlin signature: `resize(long handle, int columns, int rows): int`.
/// Zero is returned on success; errors are thrown and return -1.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_resize<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
    columns: jint,
    rows: jint,
) -> jint {
    ffi_entry(&mut env, -1, |_| {
        with_handle(handle, |handle| handle.resize(columns, rows)).map(|_| 0)
    })
}

/// Kotlin signature: `snapshot(long handle): String`.
/// The JSON copy contains the neutral snapshot DTO; null is returned on error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_snapshot<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let snapshot = with_handle(handle, |handle| handle.snapshot())?;
        let json = serde_json::to_string(&snapshot).map_err(serialization_error)?;
        new_utf16_string(env, &json)
    })
}

/// Kotlin signature: `color_table(long handle): String`.
/// The JSON copy contains the neutral colour table DTO; null is returned on error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_color_1table<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let color_table = with_handle(handle, |handle| handle.color_table())?;
        let json = color_table_json(&color_table)?;
        new_utf16_string(env, &json)
    })
}

/// Kotlin signature: `events(long handle): String`.
/// The JSON array contains neutral event DTOs; null is returned on error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_events<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let events = with_handle(handle, |handle| handle.events())?;
        let json = serde_json::to_string(&events).map_err(serialization_error)?;
        new_utf16_string(env, &json)
    })
}

/// Kotlin signature: `close(long handle): String`.
/// The handle is removed before closing, so a repeated close cannot close it
/// twice. The JSON array contains pending events; null is returned on error.
#[unsafe(no_mangle)]
pub extern "system" fn Java_winter_mobile_Terminal_close<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    handle: jlong,
) -> jstring {
    ffi_entry(&mut env, std::ptr::null_mut(), |env| {
        let events = close_handle(handle)?;
        let json = serde_json::to_string(&events).map_err(serialization_error)?;
        new_utf16_string(env, &json)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use winter::term_connection::Queue;

    #[test]
    fn utf16_roundtrip_preserves_cjk_emoji_combining_and_nul() {
        let input = "汉字 😀 e\u{301} a\0b";
        let units = utf16_units(input);
        assert!(units.contains(&0));
        assert!(units.contains(&0xd83d));
        assert!(units.contains(&0xde00));
        assert_eq!(decode_utf16(&units), input);
    }

    #[test]
    fn unpaired_utf16_surrogates_use_the_replacement_policy() {
        let decoded = decode_utf16(&[0xd800, 0x0041]);
        assert_eq!(decoded, "\u{fffd}A");
    }

    #[test]
    fn structured_key_json_roundtrips_and_rejects_invalid_dto() {
        let event = KeyEvent {
            key: crate::Key::Char('漢'),
            pressed: true,
            repeat: false,
            modifiers: crate::Modifiers::default(),
            virtual_key: 0,
            scan_code: 0,
            repeat_count: 1,
            codepoint: Some('😀'),
        };
        let json = serde_json::to_string(&event).expect("serialize");
        assert_eq!(decode_utf16(&utf16_units(&json)), json);
        let decoded: KeyEvent = serde_json::from_str(&json).expect("parse");
        assert_eq!(decoded, event);

        let error = parse_json::<KeyEvent>("{}").expect_err("invalid key event");
        let message = match error {
            JniError::Serialization(message) => message,
            other => panic!("unexpected error: {other}"),
        };
        assert!(message.contains("missing field"));
    }

    #[test]
    fn panic_conversion_returns_the_panic_message() {
        let result = catch_panic(|| panic!("bound panic"));
        assert_eq!(result, Err("bound panic".to_owned()));
        assert_eq!(catch_panic(|| 7), Ok(7));
    }

    #[test]
    fn color_table_json_serializes_the_handle_dto_and_utf16() {
        let queue = Queue::default();
        let handle = TerminalHandle::create(Box::new(queue.clone()), 8, 2).expect("create");
        queue.feed(b"\x1b]4;1;rgb:ffff/0000/0000\x1b\\");
        handle.snapshot().expect("snapshot");

        let color_table = handle.color_table().expect("color table");
        let json = color_table_json(&color_table).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse");
        assert_eq!(value["entries"][1]["Rgb"]["red"].as_u64(), Some(255));
        assert_eq!(value["entries"][1]["Rgb"]["green"].as_u64(), Some(0));
        assert_eq!(value["entries"][1]["Rgb"]["blue"].as_u64(), Some(0));
        assert_eq!(decode_utf16(&utf16_units(&json)), json);
    }

    #[test]
    fn taking_a_handle_prevents_a_second_close() {
        let mut queue = Queue::default();
        let handle = TerminalHandle::create(Box::new(queue.clone()), 4, 2).expect("create");
        let mut registry = Registry::new();
        let id = registry.insert(handle);

        let handle = take_handle(&mut registry, id).expect("first close");
        let events = handle.close().expect("close");
        assert!(events.contains(&Event::Exited { code: None }));
        assert!(matches!(take_handle(&mut registry, id), Err(JniError::InvalidHandle)));
        assert!(queue.exited());
    }
}
