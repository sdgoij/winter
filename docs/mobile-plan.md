# Mobile terminal host implementation plan

- Status: Accepted
- Date: 2026-12-22
- Related: ADR 123, ADR 082, ADR 105, `crates/winter/src/embed/engine.rs`,
  `crates/winter/src/grid.rs`

## Scope

Build Winter on mobile with Kotlin Multiplatform and Compose Multiplatform,
Android first. Use `winter::embed::Engine` and `grid::Screen`; do not use
`Surface` or `winter-frame` for the first milestone. The first real backend is
an Android PTY spike, not a host-fed `Queue` disguised as a shell.

## Reference verification

- Zed's `feature/winter` fork (`sdgoij/zed`,
  `crates/terminal/src/winter_backend.rs`, `crates/terminal/DESIGN-winter.md`) is
  verified prior art for projecting `grid::Screen` into its own cell model. It
  is not an Android host and should not be copied as an Android implementation.
- The `bonk/mobile` template is outside this checkout. Before creating the
  Gradle skeleton, verify the intended `bonk/mobile` layout and exact AGP,
  Compose Multiplatform, `cargo-ndk`, NDK and helper requirements. Do not treat
  those settings as verified from this repository.

## Implementation status

The current history contains the following implemented chunks. Source/compile
checks and the emulator observations below are recorded separately.

- Neutral Rust/JNI boundary: `42c4fab`, `e0743ed`, `0242552`.
- KMP/Compose skeleton and renderer: `0ef7f13`, `4b3787c`, `40ccea5`, `1d433b7`.
- Input/touch/lifecycle: `825d004`, `ea3f737`, `3a018b6`, `d735d83`, `ef2a5ca`,
  `778235c`.
- JNI symbol fix and Android input wiring: `7c0fa72`, `039985c`, `cf60d6d`.
- Android back disposal: explicit ViewModel disposal through `OnBackPressedDispatcher`.
- Image-band snapshots and Compose rendering: `19e197e`, `456c1ea`, `ea47814`.
- Android packaging/CI: `9c346c3`.
- Opt-in Android PTY compile entry point: `4d12313`, `d8f86bf`, `49e0589`.
- Activity/session wiring: `1860a53`, `279ad23`.

### Emulator validation

- `just gate` and the focused Gradle compile/host tests passed.
- The native debug APK built and installed; `libwinter_mobile.so` loaded and
  no `AndroidRuntime` crash was observed.
- Hardware key and adb text sequences reached the shell; `exit` produced a
  zombie `sh` in the runtime pass. Touch motion events were dispatched, but
  visible output was not verified.
- `adb emu rotate` changed the activity configuration while preserving the
  activity/process; the original orientation was restored.
- After a confirmed shell spawn, BACK closed the PTY child; the app process
  could remain.

### Remaining Android validation

- Soft keyboard input (Gboard key taps over adb) reaches the shell on API 33
  and API 37: composing text, backspace, space and the IME action Enter all
  arrive, and the prompt and command output are visible.
- `adb emu resize-display 2` failed; dynamic display resize remains unverified.
- Touch-to-cell behavior still needs device/UI verification.

## Milestones

### 1. Embedding readiness and ADR decisions

1. Record palette, cell-width, selection and image policy in a follow-up ADR
   (or an amendment) and in the implementation.
2. Decide whether to add `Engine::color_table()` or use a fixed host palette.
   `Surface::color_table()` is the model; `Engine` currently lacks it.
3. Decide how the non-Rust painter gets cell widths and combining-mark handling.
   `RunSnapshot` provides run-level `cells`, not per-character widths.
4. Copy `Engine::selection()` alongside each snapshot, documenting the mapping
   from document coordinates through `Screen.top`.
5. Fix renderer-free graphics advertising: decline sixel for hosts without image
   bands, or add image bands to `Screen`. Kitty is already declined by `Engine`.
6. Add focused Winter tests for any additive embedding change before the mobile
   UI depends on it.

### 2. `crates/mobile` Rust boundary

1. Add the workspace member (`winter-mobile` package) with `winter` using
   `default-features = false`. Start with `render`, `notifications` and
   `settings` off; enable `pty` only after the Android PTY path is verified.
   Add the `CONTRIBUTING.md` where-things-live entry.
2. Define a platform-neutral handle API: create, input/paste/bytes, resize,
   scroll, selection, pump/snapshot, events and close. Kotlin must not see
   Winter types or raw pointers.
3. Define explicit snapshot DTOs for rows/runs, attributes, hyperlinks, marks,
   cursor/focus, `top`, `document_height`, selection and events. Do not use an
   ABI-unstable packed layout.
4. Implement a dedicated owner thread and serialized command queue. Pump before
   every snapshot; coalesce requests to one frame in flight.
5. Add the Android JNI module (or UniFFI/JNA generated bindings) behind the same
   neutral API. Use UTF-16 string handling at the JNI edge (or the generated
   bindings' string handling) and test CJK, emoji, combining marks and embedded
   NULs.
6. Catch panics at every FFI entry point, protect opaque handles from
   double-close, and add the named `unsafe` exemption with `SAFETY:` notes.
7. Add host tests driven by `Queue`; these must run without an Android toolchain.
   Exclude the cdylib from `just doc` as `winter-node` is, or give it a target
   that supports doc tests.

### 3. KMP/Gradle skeleton

1. Create `mobile/shared` for `commonMain` Compose UI/controller/state and
   `androidMain` for JNI, IME, hardware input, touch and lifecycle.
2. Create `mobile/androidApp` as a thin application shell: application id,
   manifest, `jniLibs`, R8 and ABI splits. Keep terminal logic out of it.
3. Add the Gradle wrapper/version catalog after verifying the unavailable
   `bonk/mobile` reference. Use the verified plugin versions rather than
   inventing them.
4. Add the verified `cargo-ndk` build task and NDK strip helper; build
   `libwinter_mobile.so` for the required Android ABIs (`arm64-v8a`, and
   `x86_64` for emulator testing where supported).
5. Add generated-artifact ignores and document Android SDK/NDK prerequisites.

### 4. Compose vertical slice

1. Implement `TerminalController` and snapshot state in `commonMain`.
2. Draw with a Compose canvas/text measurer, not one composable per cell. Derive
   cell size and grid dimensions from the viewport; resize only when dimensions
   change.
3. Draw run backgrounds and text runs at `run.column * cellWidth`, respecting
   `run.cells`. Add selection/cursor/scrollbar overlays and prompt marks.
4. Resolve the agreed palette policy and handle hyperlinks with `link_at`.
5. Drive cursor blink from Compose frame time and consume `take_events` for
   bell, notification, title, working directory, clipboard, selection and exit.
6. Implement soft IME input with autocorrect/suggestions disabled, an extra key
   row for terminal keys, hardware-key mapping, bracketed paste and copy rules.
   Do not send both key and text for the same printable keystroke.
7. Implement touch-to-cell translation, press/drag/drag-scroll, mouse tracking
   fallback and selection. Use Rust `Instant::now()` at FFI entry points.
8. Keep the controller in a ViewModel/application scope so rotation does not
   respawn the shell; close on final disposal.
9. Add Queue-fixture rendering tests and Android instrumented tests for JNI
   loading, IME, touch and rotation.

### 5. Real backend

1. Run a short Android device PTY spike with `Session` and the Unix
   `server::posix_pty` backend. Verify `posix_openpt`, `grantpt`, `unlockpt`,
   `ptsname`, `setsid`, `TIOCSCTTY`, resize, exit status and shell execution
   under the app sandbox.
2. Verify `PtyCommand` environment (`HOME`, `TMPDIR`, `PATH`) and a usable shell
   path. Target-SDK exec restrictions, SELinux/seccomp and `/system/bin` are
   device questions, not compile questions.
3. If the spike passes, enable `pty` and wire `Session`; handle wake, output,
   exit and close without calling JNI from an unattached pump thread.
4. If it fails, explicitly choose a remote `Connection` implementation or a
   bundled userland. Do not ship `Queue` as a terminal.

### 6. Packaging, CI and documentation

1. Add host bridge tests to the normal Rust gate and Android target builds to a
   separate CI job.
2. Add the verified Android CI sequence: `cargo ndk`, Gradle `assembleDebug`, and
   emulator instrumented tests when available.
3. Run `cargo deny` and dependency/notice checks for any new FFI dependency.
4. Document build commands, SDK/NDK prerequisites, Android CI and the known
   helper requirements after verifying the mobile template.

### 7. Graphics follow-up

1. Only after text rendering is solid, either extend snapshots with image bands
   or add the Android `Surface` font/shaper/rasterizer path.
2. Do not block the first text-first mobile release on kitty/sixel.

## Expected verification commands (remaining)

```sh
cargo test -p winter-mobile
cargo ndk --platform 26 -t arm64-v8a -t x86_64 -o mobile/androidApp/src/main/jniLibs build --release -p winter-mobile
cd mobile && ./gradlew :androidApp:assembleDebug
```

Add an Android emulator instrumented-test task for JNI loading, IME/touch and,
if enabled, PTY spawn/exit. Verify the exact task names, minSdk/`--platform` and
package name against the finalized Gradle skeleton before using them in CI.

## Risks and open decisions

- Android PTY/exec/userland and shell environment are device risks.
- Compose grid fidelity for wide, emoji and combining characters needs tests.
- FFI snapshot cost, UTF handling and panic safety need explicit tests.
- Rotation is handled by the controller; process death/persistence is later work.
- Palette, image advertising and cell-width gaps must be resolved before the UI
  depends on them.
