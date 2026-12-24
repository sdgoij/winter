# Winter mobile Gradle/KMP skeleton

The layout follows the public `bonk/mobile` reference, whose URL now redirects
to `sdgoij/kushim/mobile`: `shared` is the Kotlin Multiplatform library and
`androidApp` is the thin application shell. The verified catalog is AGP 9.5.1,
Kotlin 2.4.21, Compose Multiplatform 1.12.2 and Gradle 9.9.0. The reference
catalog is at
<https://github.com/sdgoij/kushim/blob/main/mobile/gradle/libs.versions.toml>.

## Prerequisites

- JDK 17.
- Android SDK with `platforms/android-37.0`; the modules use compile SDK 37,
  min SDK 26 and target SDK 33 (Android 13).
- Android NDK r30. Set `ANDROID_NDK_HOME` to its root.
- Set `ANDROID_HOME` to the SDK root, not its parent directory. On this host the
  SDK root is `C:\Users\T\AppData\Local\Android\Sdk`.
- `cargo-ndk` 4.1.2, with the `aarch64-linux-android` and
  `x86_64-linux-android` Rust targets. See <https://github.com/bbqsrc/cargo-ndk>.
- The NDK's `llvm-strip` for the strip helper. The helper selects
  `windows-x86_64`, `darwin-x86_64` or `linux-x86_64` under
  `toolchains/llvm/prebuilt` and requires `ANDROID_NDK_HOME`.

The reference's Windows `tools/cargo-android.sh` helper stages Strawberry Perl
for OpenSSL's Unix-path Perl requirements. That root helper is not part of this
change; the Gradle task uses `cargo ndk` directly and does not hide a missing
Perl/toolchain dependency. The NDK strip helper is kept in
`mobile/scripts/strip-android.sh`.

## Build

From `mobile`:

```sh
./gradlew :androidApp:assembleDebug
```

To regenerate `libwinter_mobile.so` for `arm64-v8a` and `x86_64` with the opt-in
`android-pty` feature, then strip and package it:

```sh
./gradlew :androidApp:assembleDebug -Pnative
```

The equivalent manual commands from the repository root are:

```sh
cargo ndk --platform 26 -t arm64-v8a -t x86_64 \
  -o mobile/androidApp/src/main/jniLibs \
  build --release -p winter-mobile --features android-pty
sh mobile/scripts/strip-android.sh
cd mobile && ./gradlew :androidApp:assembleDebug
```

Without `-Pnative`, Gradle uses the libraries already in
`androidApp/src/main/jniLibs`.

## CI and generated artifacts

The Android CI job uses the hosted runner's SDK (`ANDROID_HOME`) and selects its
NDK r30 through `ANDROID_NDK_LATEST_HOME` before running the strip helper. It
runs the same `cargo ndk`, strip, and `assembleDebug` sequence above. It only
checks compilation and APK packaging; it does not start an emulator or device.

Generated Gradle/Kotlin state, module `build` outputs, `jniLibs` and generated
binding output are ignored by `mobile/.gitignore`. The generated `.so` files and
APK are build outputs, not tracked source; do not edit them as part of this
packaging change.

## Emulator validation

The `Pixel_10` x86_64 API 37 emulator was used on 2026-12-23. The native APK
built and installed, `libwinter_mobile.so` loaded, and hardware/adb text input
reached the PTY shell. `adb emu rotate` preserved the activity and shell process;
BACK then closed the PTY child. The original orientation was restored.

On 2026-12-24 the `Phone_API33` (Android 13, API 33) and `Pixel_10` API 37
emulators both delivered Gboard key taps over adb to the shell: composing text,
backspace, space, and the IME action Enter reached the PTY and the prompt and
command output were visible. Touch-to-cell behavior still needs UI validation.
`adb emu resize-display 2` failed on this emulator, so dynamic display resize
remains unverified. Compilation and packaging alone do not establish runtime PTY
support.
