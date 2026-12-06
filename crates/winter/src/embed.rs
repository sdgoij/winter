//! A terminal a host embeds without a window.
//!
//! This is not a port. The pieces a terminal is made of are here already —
//! [`Control`](crate::term_control::Control) owns the parser and the buffer,
//! `crate::terminal_render` copies a frame into a renderer's shape,
//! [`crate::view`] holds the viewport — but a host that is not one of the shells
//! has to compose them: feed bytes, translate input, refresh the frame's data,
//! paint, and read the pixels. Every host that did that itself would re-derive
//! the same steps, and mis-derive them slightly differently.
//!
//! [`Engine`] is that composition without a renderer: the control, the view and
//! the screen snapshot. With the `render` feature, `Surface` adds the renderer
//! and the frame, and keeps the same API a shell already uses (ADRs 082, 105).
//! A host that paints cells itself uses [`Engine`] and [`Engine::snapshot`];
//! one that wants pixels uses `Surface`.
//!
//! # What a host owns
//!
//! - **The bytes.** [`Engine::new`] takes the connection the host owns — a pty
//!   session, or a [`Queue`](crate::term_connection::Queue) the host feeds — so
//!   the same engine drives a real shell and a test. Which bytes arrive, and
//!   where the terminal's answers go, is the connection's business (ADR 015).
//! - **The font.** Measuring a face is the host's (ADR 029) and every shell does
//!   it its own way, so `Setup` carries the measured result rather than the
//!   path to a file. An [`Engine`] has no font at all.
//! - **The alerts.** `Surface::take_events` reports a bell, a desktop
//!   notification and an exit as data; whether a bell flashes, beeps or is
//!   ignored is a decision for the thing that draws (ADR 036).
//!
//! # What it owns
//!
//! The viewport, so `Surface::scroll_by` means something without the host
//! tracking a document position. Not the selection: a host that draws its own
//! chrome has its own pointer, and the selection is application state (ADR 019).
//!
//! # Naming what a host gets back
//!
//! The types an embedding hands back — a match, the input modes, the palette, a
//! link, a selection — are re-exported at the crate root, so a host paints the
//! screen without depending on `buffer` or `types` itself:
//!
//! ```
//! use winter::{
//!     ColorAlias, ColorTable, ColorType, InputModes, Link, Selection, TextAttribute, TextColor,
//!     TextMatch, UnderlineStyle,
//! };
//!
//! let _: (Option<TextMatch>, Option<Link>, Option<Selection>) = (None, None, None);
//! let _: Option<ColorTable> = None;
//! let _: Option<InputModes> = None;
//! let _: Option<TextAttribute> = None;
//! let _: Option<ColorAlias> = None;
//! let _: Option<ColorType> = None;
//! let _: Option<TextColor> = None;
//! let _: Option<UnderlineStyle> = None;
//! ```

mod engine;
#[cfg(feature = "render")]
mod surface;

pub use engine::Engine;
#[cfg(feature = "render")]
pub use surface::{Setup, Surface};
