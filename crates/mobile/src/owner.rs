use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use winter::embed::Engine;
use winter::input as winter_input;
use winter::term_connection::Connection;

use crate::dto::{
    Cell, ColorTableDto, Event, Scroll, ScrollState, Selection, Snapshot, color_table_from_winter, event_from_winter,
    selection_from_winter, selection_to_winter, snapshot_from_winter,
};
use crate::error::HandleError;
use crate::input::{InputEvent, MouseEvent, key_event_to_winter, mouse_event_to_winter, track_key_event};

pub(crate) type Response<T> = Sender<Result<T, HandleError>>;

struct SharedConnection {
    inner: Arc<Mutex<Box<dyn Connection>>>,
    closed: Arc<AtomicBool>,
}

impl Connection for SharedConnection {
    fn drain_into(&mut self, out: &mut Vec<u8>) -> bool {
        lock_connection(&self.inner).drain_into(out)
    }

    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        lock_connection(&self.inner).write(bytes)
    }

    fn write_reply(&mut self, bytes: &[u8]) -> io::Result<()> {
        lock_connection(&self.inner).write_reply(bytes)
    }

    fn resize(&mut self, columns: i32, rows: i32) -> io::Result<()> {
        lock_connection(&self.inner).resize(columns, rows)
    }

    fn exited(&mut self) -> bool {
        self.closed.load(Ordering::Acquire) || lock_connection(&self.inner).exited()
    }

    fn exit_status(&mut self) -> Option<i32> {
        lock_connection(&self.inner).exit_status()
    }

    fn close(&mut self) {
        self.closed.store(true, Ordering::Release);
        lock_connection(&self.inner).close();
    }
}

fn lock_connection(connection: &Arc<Mutex<Box<dyn Connection>>>) -> std::sync::MutexGuard<'_, Box<dyn Connection>> {
    connection.lock().unwrap_or_else(|error| error.into_inner())
}

fn close_connection(connection: &Arc<Mutex<Box<dyn Connection>>>, closed: &Arc<AtomicBool>) {
    closed.store(true, Ordering::Release);
    lock_connection(connection).close();
}

pub(crate) enum Command {
    Input {
        event: InputEvent,
        response: Response<()>,
    },
    Paste {
        text: String,
        response: Response<String>,
    },
    Bytes {
        bytes: Vec<u8>,
        response: Response<()>,
    },
    Focus {
        focused: bool,
        response: Response<Option<String>>,
    },
    Resize {
        columns: i32,
        rows: i32,
        response: Response<()>,
    },
    Scroll {
        target: Scroll,
        response: Response<ScrollState>,
    },
    ScrollState {
        response: Response<ScrollState>,
    },
    Press {
        cell: Cell,
        now: Instant,
        response: Response<usize>,
    },
    Drag {
        cell: Cell,
        response: Response<()>,
    },
    DragScroll {
        outside: i32,
        now: Instant,
        response: Response<ScrollState>,
    },
    Mouse {
        event: MouseEvent,
        response: Response<bool>,
    },
    SelectionGet {
        response: Response<Option<Selection>>,
    },
    SelectionSet {
        selection: Option<Selection>,
        response: Response<()>,
    },
    ClearSelection {
        response: Response<()>,
    },
    SelectAll {
        response: Response<()>,
    },
    SelectionText {
        response: Response<Option<String>>,
    },
    Pump {
        response: Response<bool>,
    },
    Snapshot {
        response: Response<Snapshot>,
    },
    Events {
        response: Response<Vec<Event>>,
    },
    ColorTable {
        response: Response<ColorTableDto>,
    },
    Close {
        response: Response<Vec<Event>>,
    },
}

pub(crate) struct Owner {
    sender: Sender<Command>,
    thread: Option<JoinHandle<()>>,
    closed: AtomicBool,
}

impl Owner {
    pub(crate) fn spawn(connection: Box<dyn Connection>, columns: i32, rows: i32) -> io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let connection = Arc::new(Mutex::new(connection));
        let closed = Arc::new(AtomicBool::new(false));
        let shared = SharedConnection {
            inner: Arc::clone(&connection),
            closed: Arc::clone(&closed),
        };
        let thread = thread::Builder::new()
            .name("winter-mobile-engine".to_owned())
            .spawn(move || {
                let mut engine = Engine::new(Box::new(shared), columns, rows);
                engine.enable_graphics();
                let mut focused = false;
                let mut sides = winter_input::ModifierSides::default();
                let mut pending = None;

                loop {
                    let command = match pending.take() {
                        Some(command) => command,
                        None => match receiver.recv() {
                            Ok(command) => command,
                            Err(_) => break,
                        },
                    };

                    match command {
                        Command::Input { event, response } => {
                            match event {
                                InputEvent::Text(text) => engine.key(&winter_input::Event::Text(text)),
                                InputEvent::Paste(text) => engine.key(&winter_input::Event::Paste(text)),
                                InputEvent::Bytes(bytes) => engine.write_bytes(&bytes),
                                InputEvent::Key(event) => {
                                    track_key_event(&mut sides, event);
                                    engine.key(&key_event_to_winter(event));
                                }
                            }
                            let _ = response.send(Ok(()));
                        }
                        Command::Paste { text, response } => {
                            let pasted = engine.paste(&text);
                            let _ = response.send(Ok(pasted));
                        }
                        Command::Bytes { bytes, response } => {
                            engine.write_bytes(&bytes);
                            let _ = response.send(Ok(()));
                        }
                        Command::Focus {
                            focused: value,
                            response,
                        } => {
                            let report = engine.focus(value);
                            focused = value;
                            let _ = response.send(Ok(report));
                        }
                        Command::Resize {
                            columns,
                            rows,
                            response,
                        } => {
                            engine.resize(columns, rows);
                            let _ = response.send(Ok(()));
                        }
                        Command::Scroll { target, response } => {
                            match target {
                                Scroll::To(rows) => engine.scroll_to(rows),
                                Scroll::Top => engine.scroll_to_top(),
                                Scroll::Bottom => engine.scroll_to_bottom(),
                            }
                            let _ = response.send(Ok(scroll_state(&mut engine)));
                        }
                        Command::ScrollState { response } => {
                            let _ = response.send(Ok(scroll_state(&mut engine)));
                        }
                        Command::Press { cell, now, response } => {
                            let clicks = engine.press((cell.column, cell.row), now);
                            let _ = response.send(Ok(clicks));
                        }
                        Command::Drag { cell, response } => {
                            engine.drag((cell.column, cell.row));
                            let _ = response.send(Ok(()));
                        }
                        Command::DragScroll { outside, now, response } => {
                            engine.drag_scroll(outside, now);
                            let _ = response.send(Ok(scroll_state(&mut engine)));
                        }
                        Command::Mouse { event, response } => {
                            let event = mouse_event_to_winter(event, &sides);
                            let taken = engine.mouse(&event);
                            let _ = response.send(Ok(taken));
                        }
                        Command::SelectionGet { response } => {
                            let selection = engine.selection().copied().map(selection_from_winter);
                            let _ = response.send(Ok(selection));
                        }
                        Command::SelectionSet { selection, response } => {
                            engine.set_selection(selection.map(selection_to_winter));
                            let _ = response.send(Ok(()));
                        }
                        Command::ClearSelection { response } => {
                            engine.clear_selection();
                            let _ = response.send(Ok(()));
                        }
                        Command::SelectAll { response } => {
                            engine.select_all();
                            let _ = response.send(Ok(()));
                        }
                        Command::SelectionText { response } => {
                            let _ = response.send(Ok(engine.selection_text()));
                        }
                        Command::Pump { response } => {
                            let _ = response.send(Ok(engine.pump()));
                        }
                        Command::Snapshot { response } => {
                            let mut responses = vec![response];
                            let mut next = None;
                            while let Ok(command) = receiver.try_recv() {
                                match command {
                                    Command::Snapshot { response } => responses.push(response),
                                    command => {
                                        next = Some(command);
                                        break;
                                    }
                                }
                            }

                            let snapshot = take_snapshot(&mut engine, focused);
                            for response in responses {
                                let _ = response.send(Ok(snapshot.clone()));
                            }
                            pending = next;
                        }
                        Command::Events { response } => {
                            let events = engine
                                .take_events(Instant::now())
                                .into_iter()
                                .map(event_from_winter)
                                .collect();
                            let _ = response.send(Ok(events));
                        }
                        Command::ColorTable { response } => {
                            let palette = engine.color_table();
                            let table = match palette.lock() {
                                Ok(table) => table,
                                Err(error) => error.into_inner(),
                            };
                            let _ = response.send(Ok(color_table_from_winter(&table)));
                        }
                        Command::Close { response } => {
                            close_connection(&connection, &closed);
                            engine.pump();
                            let events = engine
                                .take_events(Instant::now())
                                .into_iter()
                                .map(event_from_winter)
                                .collect();
                            let _ = response.send(Ok(events));
                            break;
                        }
                    }
                }
            })?;

        Ok(Self {
            sender,
            thread: Some(thread),
            closed: AtomicBool::new(false),
        })
    }

    pub(crate) fn request<T>(&self, make_command: impl FnOnce(Response<T>) -> Command) -> Result<T, HandleError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(HandleError::Closed);
        }

        let (response, receiver) = mpsc::channel();
        self.sender
            .send(make_command(response))
            .map_err(|_| HandleError::OwnerStopped)?;
        match receiver.recv() {
            Ok(result) => result,
            Err(_) => Err(HandleError::OwnerStopped),
        }
    }

    pub(crate) fn close(&self) -> Result<Vec<Event>, HandleError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(Vec::new());
        }

        let (response, receiver) = mpsc::channel();
        if self.sender.send(Command::Close { response }).is_err() {
            return Err(HandleError::OwnerStopped);
        }
        match receiver.recv() {
            Ok(result) => result,
            Err(_) => Err(HandleError::OwnerStopped),
        }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let (response, _receiver) = mpsc::channel();
            let _ = self.sender.send(Command::Close { response });
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn scroll_state(engine: &mut Engine) -> ScrollState {
    let max = engine.max_scroll();
    ScrollState {
        scroll: engine.scroll(),
        max,
    }
}

fn take_snapshot(engine: &mut Engine, focused: bool) -> Snapshot {
    engine.pump();
    let screen = engine.snapshot();
    let selection = engine.selection().copied().map(selection_from_winter);
    let selected_text = engine.selection_text();
    snapshot_from_winter(screen, selection, selected_text, focused)
}
