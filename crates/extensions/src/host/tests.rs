//! The loader's host suite: the `winter` global, the module loader, event and
//! command dispatch, the capability modules, and the compiled half.
//!
//! The cases are split by subject, as Goats' harness splits its own; the shell
//! double, the fixtures and the direct eval seam live in `support`.

mod capabilities;
mod compiled;
mod dispatch;
mod history;
mod loading;
mod storage;
mod support;
mod ui;
