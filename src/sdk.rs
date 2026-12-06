//! Finding the Android SDK and talking to `adb` / `emulator`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Sdk {
    pub root: PathBuf,
    pub adb: PathBuf,
    pub emulator: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub serial: String,
    /// adb state: "device", "offline", "unauthorized", ...
    pub state: String,
    /// AVD name when the device is an emulator.
    pub avd: Option<String>,
    pub booted: bool,
}

impl Sdk {
    /// Looks in ANDROID_HOME, ANDROID_SDK_ROOT, %LOCALAPPDATA%\Android\Sdk and ./sdk next to the exe.
    pub fn find() -> Option<Sdk> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Ok(v) = std::env::var(var) {
                candidates.push(PathBuf::from(v));
            }
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            candidates.push(Path::new(&local).join("Android").join("Sdk"));
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                candidates.push(dir.join("sdk"));
            }
        }
        candidates.into_iter().find_map(|root| {
            let adb = root.join("platform-tools").join(exe_name("adb"));
            let emulator = root.join("emulator").join(exe_name("emulator"));
            (adb.exists() && emulator.exists()).then_some(Sdk { root, adb, emulator })
        })
    }

    pub fn list_avds(&self) -> Result<Vec<String>, String> {
        let out = run(&self.emulator, &["-list-avds"])?;
        Ok(out
            .lines()
            .map(str::trim)
            // the emulator sometimes prints INFO/WARNING lines before the list
            .filter(|l| !l.is_empty() && !l.contains(' ') && !l.starts_with("INFO") && !l.starts_with("WARNING"))
            .map(String::from)
            .collect())
    }

    pub fn devices(&self) -> Result<Vec<Device>, String> {
        let out = run(&self.adb, &["devices"])?;
        let mut devices = Vec::new();
        for line in out.lines().skip(1) {
            let mut parts = line.split_whitespace();
            let (Some(serial), Some(state)) = (parts.next(), parts.next()) else { continue };
            let mut dev = Device { serial: serial.into(), state: state.into(), avd: None, booted: false };
            if dev.serial.starts_with("emulator-") {
                dev.avd = self
                    .adb_s(&dev.serial, &["emu", "avd", "name"])
                    .ok()
                    .and_then(|o| o.lines().next().map(|l| l.trim().to_string()))
                    .filter(|n| !n.is_empty() && n != "OK");
            }
            if dev.state == "device" {
                dev.booted = self
                    .adb_s(&dev.serial, &["shell", "getprop", "sys.boot_completed"])
                    .map(|o| o.trim() == "1")
                    .unwrap_or(false);
            }
            devices.push(dev);
        }
        Ok(devices)
    }

    /// Starts an AVD headless (DroidBox draws the screen) with gRPC on `grpc_port`.
    /// Returns immediately; emulator errors are forwarded to `on_line`.
    pub fn start_avd(
        &self,
        avd: &str,
        gpu: &str,
        cold_boot: bool,
        console_port: u16,
        grpc_port: u16,
        on_line: impl Fn(String) + Send + Clone + 'static,
        on_exit: impl FnOnce(String) + Send + 'static,
    ) -> Result<(), String> {
        let (console, grpc) = (console_port.to_string(), grpc_port.to_string());
        let mut args = vec![
            "-avd", avd, "-gpu", gpu, "-no-boot-anim", "-netdelay", "none", "-netspeed", "full",
            "-port", &console, "-grpc", &grpc, "-qt-hide-window",
        ];
        if cold_boot {
            args.push("-no-snapshot-load");
        }
        let mut child = command(&self.emulator)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't start the emulator: {e}"))?;

        // Forward only problems; the emulator is very chatty at INFO level.
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        for stream in [stdout.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), stderr.map(|s| Box::new(s) as _)]
            .into_iter()
            .flatten()
        {
            let on_line = on_line.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if line.contains("ERROR") || line.contains("FATAL") || line.contains("PANIC") {
                        on_line(line);
                    }
                }
            });
        }
        std::thread::spawn(move || {
            let status = child.wait().map(|s| s.to_string()).unwrap_or_else(|e| e.to_string());
            on_exit(status);
        });
        Ok(())
    }

    pub fn stop(&self, serial: &str) -> Result<String, String> {
        self.adb_s(serial, &["emu", "kill"])
    }

    /// Fire-and-forget shutdown that outlives this process (used when the window closes).
    pub fn stop_detached(&self, serial: &str) {
        let _ = command(&self.adb).args(["-s", serial, "emu", "kill"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }

    pub fn install_apk(&self, serial: &str, apk: &Path) -> Result<String, String> {
        let path = apk.to_string_lossy();
        // -r: replace existing, -g: grant runtime permissions, -t: allow test APKs
        let out = self.adb_s(serial, &["install", "-r", "-g", "-t", &path])?;
        if out.contains("Success") { Ok(out) } else { Err(out) }
    }

    pub fn packages(&self, serial: &str) -> Result<Vec<String>, String> {
        let out = self.adb_s(serial, &["shell", "pm", "list", "packages", "-3"])?;
        let mut pkgs: Vec<String> = out
            .lines()
            .filter_map(|l| l.trim().strip_prefix("package:"))
            .map(String::from)
            .collect();
        pkgs.sort();
        Ok(pkgs)
    }

    pub fn launch(&self, serial: &str, package: &str) -> Result<String, String> {
        self.adb_s(serial, &["shell", "monkey", "-p", package, "-c", "android.intent.category.LAUNCHER", "1"])
    }

    pub fn uninstall(&self, serial: &str, package: &str) -> Result<String, String> {
        self.adb_s(serial, &["uninstall", package])
    }

    /// Desktop-friendly device tweaks, applied after every boot:
    /// - let the PC keyboard type directly (no on-screen keyboard while a hardware one is attached)
    /// - no "<app> pasted from your clipboard" toasts (Settings > Privacy > Show clipboard
    ///   access): Ctrl+V and the fallback typing path go through the clipboard
    /// - drop the phone emulation overlays (e.g. pixel_6) that paint a camera punch-hole
    ///   and rounded corners onto the screen
    pub fn tune_for_desktop(&self, serial: &str) -> Result<String, String> {
        self.adb_s(serial, &["shell", "settings", "put", "secure", "show_ime_with_hard_keyboard", "0"])?;
        self.adb_s(serial, &["shell", "settings", "put", "secure", "clipboard_show_access_notifications", "0"])?;
        self.adb_s(
            serial,
            &["shell", "for o in $(cmd overlay list | grep '^\\[x\\].*\\.emulation\\.' | cut -c5-); do cmd overlay disable $o; done"],
        )
    }


    /// Installs (or updates) DroidBox's keyboard and makes it the active input method.
    pub fn ensure_ime(&self, serial: &str, apk: &[u8], version: u32) -> Result<(), String> {
        let info = self.adb_s(serial, &["shell", &format!("dumpsys package {} | grep -m1 versionCode=", crate::ime::PACKAGE)])
            .unwrap_or_default();
        let installed = info
            .split_whitespace()
            .find_map(|w| w.strip_prefix("versionCode="))
            .and_then(|v| v.parse::<u32>().ok());
        if installed.map_or(true, |v| v < version) {
            let path = std::env::temp_dir().join(format!("droidbox-ime-{}.apk", std::process::id()));
            std::fs::write(&path, apk).map_err(|e| e.to_string())?;
            let p = path.to_string_lossy().into_owned();
            let mut out = self.adb_s(serial, &["install", "-r", &p]).unwrap_or_else(|e| e);
            if out.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
                // Signed with a different key (e.g. a self-built copy): replace it.
                let _ = self.adb_s(serial, &["uninstall", crate::ime::PACKAGE]);
                out = self.adb_s(serial, &["install", &p]).unwrap_or_else(|e| e);
            }
            let _ = std::fs::remove_file(&path);
            if !out.contains("Success") {
                return Err(out.trim().to_string());
            }
        }
        // Right after an install Android may not list the keyboard yet: retry.
        let id = crate::ime::ID;
        let mut last = String::new();
        for _ in 0..10 {
            match self.adb_s(serial, &["shell", &format!("ime enable {id} && ime set {id}")]) {
                Ok(out) if out.contains("selected") => return Ok(()),
                Ok(out) | Err(out) => last = out,
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        Err(last.trim().to_string())
    }

    /// `adb forward tcp:0 localabstract:<name>`: returns the local port.
    pub fn forward_local(&self, serial: &str, name: &str) -> Result<u16, String> {
        let out = self.adb_s(serial, &["forward", "tcp:0", &format!("localabstract:{name}")])?;
        out.trim().parse().map_err(|_| format!("adb forward: {out}"))
    }

    /// Lock the display to a rotation: 0 = natural (landscape here), 1 = 90°, 2 = 180°, 3 = 270°.
    pub fn set_rotation(&self, serial: &str, rotation: u8) -> Result<String, String> {
        let cmd = format!("settings put system accelerometer_rotation 0; settings put system user_rotation {rotation}");
        self.adb_s(serial, &["shell", &cmd])
    }

    /// Reports the display rotation (0..=3) whenever it changes — from the rotate
    /// button or from an app that forces its own orientation. Blocks until `alive`
    /// is cleared or the device goes away; run it on its own thread.
    pub fn watch_rotation(&self, serial: &str, alive: Arc<AtomicBool>, on_change: impl Fn(u8)) {
        // One long-lived shell instead of a new adb process every poll.
        let script = "while true; do dumpsys window displays | grep -m1 -o 'mDisplayRotation=ROTATION_[0-9]*'; sleep 0.5; done";
        let Ok(mut child) = command(&self.adb)
            .args(["-s", serial, "shell", script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let mut last = None;
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if !alive.load(Ordering::Relaxed) {
                    break;
                }
                let r = match line.trim().rsplit('_').next() {
                    Some("0") => 0,
                    Some("90") => 1,
                    Some("180") => 2,
                    Some("270") => 3,
                    _ => continue,
                };
                if last != Some(r) {
                    last = Some(r);
                    on_change(r);
                }
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    /// PNG of the screen as Android shows it (already upright in portrait).
    pub fn screenshot(&self, serial: &str, path: &Path) -> Result<(), String> {
        let out = command(&self.adb)
            .args(["-s", serial, "exec-out", "screencap", "-p"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() || !out.stdout.starts_with(b"\x89PNG") {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        std::fs::write(path, &out.stdout).map_err(|e| e.to_string())
    }

    fn adb_s(&self, serial: &str, args: &[&str]) -> Result<String, String> {
        let mut full = vec!["-s", serial];
        full.extend_from_slice(args);
        run(&self.adb, &full)
    }
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) { format!("{base}.exe") } else { base.to_string() }
}

/// A `Command` that doesn't flash a console window on Windows.
fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

fn run(program: &Path, args: &[&str]) -> Result<String, String> {
    let out = command(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", program.display()))?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(text.trim().to_string()) }
}
