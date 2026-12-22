# ADR 123 — Mobile terminal hosts use Engine snapshots and a neutral FFI boundary

- Status: Accepted
- Date: 2026-12-22
- Related: `crates/winter/src/embed/{engine,surface}.rs`, `crates/winter/src/grid.rs`,
  `crates/winter/src/term_connection.rs`, `docs/mobile-plan.md`, ADR 082, ADR 105,
  ADR 084

## Context

ADR 105 establishes `winter::embed::Engine` as the renderer-free embedding seam:
`Control` + `View` + grid size, with `grid::Screen` snapshots for a host's own text
stack. Zed's `feature/winter` fork (`sdgoij/zed`,
`crates/terminal/src/winter_backend.rs`, `crates/terminal/DESIGN-winter.md`)
demonstrates that model by projecting `grid::Screen` into GPUI's cell model. It
does not provide an Android shell.

There is no Android application or mobile host in this workspace. The Android host
also needs a real process/PTY decision, input translation, lifecycle handling and
a palette policy. `Engine` is `Send` but not `Sync`; `snapshot()` does not pump;
selection is separate from `Screen`; and `Engine` does not currently expose a
colour table. `Screen` has no image bands, while renderer-free hosts must not
silently advertise graphics they cannot paint.

## Decision

1. **Mobile UI:** use Kotlin Multiplatform and Compose Multiplatform, shipping
   Android first. Use a `shared`/`androidApp` module split so later non-Android
   hosts can reuse the Compose terminal UI. Android-only Jetpack Compose is a
   valid scope cut only if the product explicitly remains Android-only.
2. **Rust boundary:** add a platform-neutral `crates/mobile` FFI crate with a
   narrow handle-based API and explicit snapshot DTOs. Android uses JNI (or
   generated UniFFI/JNA bindings); JNI is the Android binding, not the whole
   design. Keep Android-specific code at the FFI/host edge, not in Winter core.
3. **Engine ownership:** a dedicated Rust worker owns `Engine` and its
   `Connection`. Calls are serialized; the worker pumps before taking a snapshot.
   Copy snapshots and selection into DTOs. Coalesce snapshot requests so at most
   one frame is in flight. Do not pass internal Rust structs or borrowed pixel
   buffers across FFI.
4. **Backend:** `Queue` is the first test/vertical-slice backend, but it is not a
   terminal and must not be shipped as one. For a real local shell, run an Android
   PTY spike with `Session`/`posix_pty` on a device. If it fails, explicitly choose
   a remote `Connection` or a bundled userland rather than substituting `Queue`.
5. **Rendering:** start with text snapshots and Compose drawing. Decide the host
   palette contract before writing the UI: use a fixed host palette or add
   `Engine::color_table()` so OSC colour changes are visible. Address cell-width,
   combining-mark and selection projection explicitly. Do not use `Surface` for
   the first milestone; its Android font/shaper/rasterizer path is not ready.
   Text-first means kitty is declined and sixel advertising/handling must be
   corrected or image bands added later.
6. **Input and lifecycle:** translate Android IME, hardware keys, paste, touch
   selection/scrolling and resize into the existing input API. Keep the terminal
   in an application-scoped controller/ViewModel so rotation does not respawn the
   shell; close it on final disposal. Handle terminal events through Android
   notification/chrome policies rather than desktop notification backends.
7. **FFI safety:** the new glue needs its own named `unsafe` exemption and
   `SAFETY:` notes. Catch Rust panics at every FFI entry point and protect handles
   from double-close. Do not reuse the Node addon exemption.

## Consequences

- The first implementation adds `crates/mobile`, `mobile/shared`,
  `mobile/androidApp`, Gradle/NDK packaging and Android CI; it does not extend
  `crates/app` or change the desktop shells.
- Host bridge tests can use `Queue` on the normal Rust gate. Android target
  builds, device PTY tests and emulator UI tests need a separate CI job.
- The first real backend is a device-validation milestone, not a compile-only
  assumption. Android exec restrictions, SELinux/seccomp, shell paths and the
  limited userland remain risks.
- Graphics is a follow-up: either extend snapshots with image bands or add the
  Android `Surface` font/shaper/rasterizer path. Do not block the text-first
  mobile release on kitty/sixel.
- The referenced `bonk/mobile` template is not present in this checkout. Its
  exact AGP, Gradle, `cargo-ndk` and helper settings must be verified before
  implementation rather than copied as facts.

## Alternatives considered

| Alternative | Why not |
| --- | --- |
| `Surface` pixels for the first mobile host | Requires Android font discovery/shaping/rasterization and a single-threaded renderer owner; it is not the embedding seam for a Compose cell painter. |
| `winter-frame` IPC | Adds a helper process, a process protocol (JSON-line commands and tagged binary frame answers) and frame copies; Android process/exec packaging is harder, and it is a headless demo tool rather than the embedding API. |
| Android-only Jetpack Compose | Valid if Android is the permanent scope, but KMP/CMP is the chosen Mobile layout and leaves the Rust boundary unchanged. |
| Hand-written JNI as the whole boundary | Would make the FFI and its types Android-only; keep the Rust API platform-neutral and put JNI behind it so a later iOS/C-ABI host does not need to rewrite terminal integration. |
