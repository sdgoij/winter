#![cfg(windows)]
//! The WinUI 3 shell.
//!
//! The named Win32 boundary modules carry `unsafe`: [`surface`] creates the
//! D3D11 device, the composition swap chain and the Direct2D blit (ADR 041),
//! `gpu` paints the
//! pane through Direct2D and DirectWrite (ADR 063), `font` asks DirectWrite for
//! the fallback face a character needs and rasterises it for the software path,
//! `wheel` reads the mouse wheel
//! from a low-level hook because the binding reports no wheel event (ADR 047),
//! `icon` loads the embedded icon and hands it to the window (ADR 058),
//! `profile_icon` asks GDI for a program's icon (ADR 066), `shell_exec` hands
//! an extension's URL to its registered handler (ADR 086), and `timing` raises
//! the system timer period while the shell runs. `fullscreen` applies the
//! Win32 style, monitor, DPI and title-bar transition from upstream
//! `IslandWindow.cpp` and `NonClientIslandWindow.cpp`. Everything else here is
//! safe Rust.

#[allow(unsafe_code)]
pub mod surface;

#[allow(unsafe_code)]
mod gpu;

#[allow(unsafe_code)]
mod font;

#[allow(unsafe_code)]
mod wheel;

#[allow(unsafe_code)]
mod icon;

#[allow(unsafe_code)]
mod profile_icon;

#[allow(unsafe_code)]
mod shell_exec;

#[allow(unsafe_code)]
mod timing;

#[allow(unsafe_code)]
mod fullscreen;

mod scrollbar;

mod app;
mod command_palette;
mod extension;
mod menu;
mod panels;
mod png;
mod settings;
mod wsl;

pub use app::run;
