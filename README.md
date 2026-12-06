# DroidBox

English | [ภาษาไทย](README.th.md)

<img src="assets/droidbox.png" width="96" align="right" alt="DroidBox icon">

Android on your PC in a single window, BlueStacks-style, written in Rust (egui).
Google's official Android Emulator runs in the background and DroidBox draws the screen itself. No ads.

## Install
1. Download `DroidBox-Setup-x.y.z.exe` from [Releases](../../releases)
2. Run it and click **Install** (no administrator rights needed)
   - Installs to `%LOCALAPPDATA%\Programs\DroidBox` with shortcuts on the Desktop and in the Start Menu
   - If the Android Emulator isn't installed yet, the installer opens a setup window for it (about a 3 GB download, needs [Java 17](https://adoptium.net/temurin/releases/?version=17))
3. Uninstall from Settings > Apps > Installed apps > DroidBox

Windows may show a SmartScreen warning because the installer isn't signed: click "More info" > "Run anyway".

Requirements: 64-bit Windows 10/11, virtualization enabled in the BIOS, and Windows Hypervisor Platform turned on.

## Features
- One window: a title bar (Back / Home / Recents, Minimize / Maximize / Close) and a control bar on the right
- Opens straight into Android; launching it again brings the existing window to the front
- Fullscreen: the top-right button or **F11**, with the Android screen filling the whole window
- Portrait / landscape rotation (portrait gets black bars on the sides); apps that force an orientation rotate too
- Up to 60 fps (the fps counter in the title bar shows it while the screen is moving)
- Type with your PC keyboard in any language, including Thai, with no lag, through DroidBox's own Android keyboard
  (installed and selected automatically at boot, no on-screen keyboard in the way; if you switch to another keyboard in Android, typing falls back to the clipboard)
- Ctrl+V pastes from the PC into Android, Ctrl+C copies from Android back to the PC
- Mouse = finger: tap, drag, and scroll with the wheel
- Install APKs (button or drag and drop), open the Play Store, app list (open / uninstall), screenshots (saved to Pictures\DroidBox), volume
- Attaches to an emulator that was started elsewhere (reads its token from the emulator's discovery file)
- Closing the window shuts Android down (Quick Boot saves the state, so the next start is fast)

## Building
Needs [Rust](https://rustup.rs) (MSVC or GNU toolchain).

```powershell
# Android SDK + the "DroidBox" virtual device (needs Java 17); adjust specs with e.g. -RamMB 6144 -Cores 6
powershell -ExecutionPolicy Bypass -File .\setup-android.ps1

# The app only -> target\release\droidbox.exe
cargo build --release

# The Android keyboard (only after changing code in ime\) -> assets\droidbox-ime.apk
# Needs JDK 17 and, in the SDK: sdkmanager "build-tools;35.0.0" "platforms;android-35"
powershell -ExecutionPolicy Bypass -File .\ime\build-apk.ps1

# The installer -> dist\DroidBox-Setup-<version>.exe
powershell -ExecutionPolicy Bypass -File .\build-installer.ps1
```

With the GNU toolchain, `windres` / `dlltool` (MinGW) must be on PATH.
If the project folder is nested so deep that MinGW hits MAX_PATH, set `CARGO_TARGET_DIR` to a short path before building.

## Layout
- `src/main.rs` window, title bar, control bar, mouse/keyboard to Android input, rotation
- `src/emu.rs` the emulator's gRPC API: screen streaming over shared memory, touch / key / clipboard events
- `src/icons.rs` hand-drawn icons
- `src/sdk.rs` finds the SDK, runs `adb` / `emulator`
- `src/ime.rs` sends typed text to the DroidBox keyboard in Android (over `adb forward`)
- `ime/` the Android keyboard (an InputMethodService in Java), built without Gradle by `build-apk.ps1`; after changing it, raise `-VersionCode` and `VERSION` in `src/ime.rs` together
- `installer/` the installer (Rust + egui), with droidbox.exe appended to the file; it is also the uninstaller
- `assets/` app icon (`make-icon.ps1` generates `droidbox.ico` / `droidbox.png`)
- `proto/emulator_controller.proto` the emulator API (copied from the Android SDK's `emulator\lib`)
