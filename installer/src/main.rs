//! DroidBox installer: one self-contained .exe that installs DroidBox for the
//! current user (no admin rights), creates shortcuts, registers an uninstaller
//! in "Apps & features" and, if needed, sets up the Android Emulator.
//!
//! The same exe is copied as `uninstall.exe` and run with `--uninstall`.
//!
//! Command line (for scripted installs / testing):
//!   --silent            no window; install (or uninstall) with the options given
//!   --dir <path>        install folder (default %LOCALAPPDATA%\Programs\DroidBox)
//!   --no-desktop --no-start-menu --no-register --no-launch --no-android
//!   --shortcut-dir <p>  put shortcuts in <p> instead of Desktop / Start Menu
//!   --uninstall         remove DroidBox (keeps the Android SDK and devices)
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, RichText, Vec2};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

/// droidbox.exe is appended to the end of this installer by build-installer.ps1:
/// [installer stub][droidbox.exe][MAGIC][u64 LE length of droidbox.exe].
const MAGIC: &[u8; 8] = b"DBXPAYLD";
const SETUP_ANDROID: &str = include_str!("../../setup-android.ps1");
const README: &str = include_str!("../../README.md");
const ICON_PNG: &[u8] = include_bytes!("../../assets/droidbox.png");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\DroidBox";
const JAVA_URL: &str = "https://adoptium.net/temurin/releases/?version=17";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

#[derive(Clone)]
struct Options {
    dir: PathBuf,
    desktop: bool,
    start_menu: bool,
    register: bool,
    launch: bool,
    android: bool,
    /// Test hook: shortcuts go here instead of the user's Desktop / Start Menu.
    shortcut_dir: Option<PathBuf>,
}

impl Options {
    fn from_args(args: &[String]) -> Options {
        let has = |f: &str| args.iter().any(|a| a == f);
        let value = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).map(PathBuf::from);
        Options {
            dir: value("--dir").unwrap_or_else(default_dir),
            desktop: !has("--no-desktop"),
            start_menu: !has("--no-start-menu"),
            register: !has("--no-register"),
            launch: !has("--no-launch"),
            android: !has("--no-android") && !android_ready().0,
            shortcut_dir: value("--shortcut-dir"),
        }
    }
}

fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("."));
    base.join("Programs").join("DroidBox")
}

/// (ready, description): is there an Android SDK with the emulator, and a device (AVD)?
fn android_ready() -> (bool, String) {
    let mut roots: Vec<PathBuf> = ["ANDROID_HOME", "ANDROID_SDK_ROOT"].iter().filter_map(|v| std::env::var(v).ok()).map(PathBuf::from).collect();
    if let Ok(l) = std::env::var("LOCALAPPDATA") {
        roots.push(Path::new(&l).join("Android").join("Sdk"));
    }
    let sdk = roots.into_iter().find(|r| r.join("emulator").join("emulator.exe").is_file() && r.join("platform-tools").join("adb.exe").is_file());
    let avd_home = std::env::var("ANDROID_AVD_HOME").map(PathBuf::from).unwrap_or_else(|_| {
        PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join(".android").join("avd")
    });
    let has_avd = std::fs::read_dir(&avd_home)
        .map(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "ini")))
        .unwrap_or(false);
    match (sdk, has_avd) {
        (Some(s), true) => (true, format!("Android Emulator found ({})", s.display())),
        (Some(_), false) => (false, "Android SDK found, but no Android virtual device yet".into()),
        (None, _) => (false, "The Android Emulator isn't installed on this PC".into()),
    }
}

fn has_java() -> bool {
    hidden("cmd").args(["/c", "where", "java"]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// A command that doesn't flash a console window.
fn hidden(program: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(program);
    c.creation_flags(CREATE_NO_WINDOW).stdin(Stdio::null());
    c
}

fn ps_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "''"))
}

fn powershell(script: &str) -> Result<(), String> {
    let out = hidden("powershell")
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Folder for a shortcut: the test override, or a Windows special folder ("Desktop" / "Programs").
fn shortcut_path(opts: &Options, special: &str) -> String {
    match &opts.shortcut_dir {
        Some(d) => format!("(Join-Path {} 'DroidBox.lnk')", ps_quote(d)),
        None => format!("(Join-Path ([Environment]::GetFolderPath('{special}')) 'DroidBox.lnk')"),
    }
}

fn create_shortcut(opts: &Options, special: &str, exe: &Path) -> Result<(), String> {
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({lnk}); $s.TargetPath = {exe}; \
         $s.WorkingDirectory = {dir}; $s.IconLocation = {exe} + ',0'; $s.Description = 'Android on your PC'; $s.Save()",
        lnk = shortcut_path(opts, special),
        exe = ps_quote(exe),
        dir = ps_quote(&opts.dir),
    );
    powershell(&script)
}

fn remove_shortcut(opts: &Options, special: &str) {
    let _ = powershell(&format!("Remove-Item -LiteralPath {} -ErrorAction SilentlyContinue", shortcut_path(opts, special)));
}

fn reg_set(name: &str, kind: &str, data: &str) -> Result<(), String> {
    let out = hidden("reg")
        .args(["add", UNINSTALL_KEY, "/v", name, "/t", kind, "/d", data, "/f"])
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// Close DroidBox if it is running from `exe`, so the file can be replaced or
/// removed. Android keeps running and the new version reconnects to it.
fn close_droidbox(exe: &Path) {
    let script = format!(
        "Get-Process droidbox -ErrorAction SilentlyContinue | Where-Object {{ $_.Path -eq {} }} | Stop-Process -Force",
        ps_quote(exe)
    );
    let _ = powershell(&script);
    std::thread::sleep(Duration::from_millis(800));
}

/// Splits this exe into (installer stub, embedded droidbox.exe).
fn read_self() -> Result<(Vec<u8>, Vec<u8>), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut bytes = std::fs::read(&me).map_err(|e| e.to_string())?;
    let n = bytes.len();
    let broken = || "The installer is incomplete (DroidBox isn't inside it). Please download it again".to_string();
    if n < 16 || &bytes[n - 16..n - 8] != MAGIC {
        return Err(broken());
    }
    let len = u64::from_le_bytes(bytes[n - 8..].try_into().unwrap()) as usize;
    if len > n - 16 {
        return Err(broken());
    }
    let start = n - 16 - len;
    let app = bytes[start..n - 16].to_vec();
    bytes.truncate(start);
    Ok((bytes, app))
}

fn write_app_exe(path: &Path, app: &[u8]) -> Result<(), String> {
    if std::fs::write(path, app).is_ok() {
        return Ok(());
    }
    close_droidbox(path); // probably running: close it and try again
    std::fs::write(path, app).map_err(|e| format!("Couldn't write {}: {e}", path.display()))
}

fn install(opts: &Options, log: &dyn Fn(String)) -> Result<(), String> {
    let dir = &opts.dir;
    log(format!("Installing to {}", dir.display()));
    std::fs::create_dir_all(dir).map_err(|e| format!("Couldn't create the folder: {e}"))?;

    let (stub, app) = read_self()?;
    let exe = dir.join("droidbox.exe");
    write_app_exe(&exe, &app)?;
    std::fs::write(dir.join("setup-android.ps1"), SETUP_ANDROID).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("README.md"), README).map_err(|e| e.to_string())?;
    // The uninstaller is this program without the payload.
    let uninstaller = dir.join("uninstall.exe");
    std::fs::write(&uninstaller, &stub).map_err(|e| format!("Couldn't create uninstall.exe: {e}"))?;
    log("Files copied".into());

    if opts.desktop {
        create_shortcut(opts, "Desktop", &exe)?;
        log("Desktop shortcut created".into());
    }
    if opts.start_menu {
        create_shortcut(opts, "Programs", &exe)?;
        log("Added to the Start Menu".into());
    }
    if opts.register {
        let size_kb = ((app.len() + stub.len() + SETUP_ANDROID.len() + README.len()) / 1024).to_string();
        reg_set("DisplayName", "REG_SZ", "DroidBox")?;
        reg_set("DisplayVersion", "REG_SZ", VERSION)?;
        reg_set("Publisher", "REG_SZ", "DroidBox")?;
        reg_set("DisplayIcon", "REG_SZ", &format!("{},0", exe.display()))?;
        reg_set("InstallLocation", "REG_SZ", &dir.display().to_string())?;
        reg_set("UninstallString", "REG_SZ", &format!("\"{}\" --uninstall", uninstaller.display()))?;
        reg_set("QuietUninstallString", "REG_SZ", &format!("\"{}\" --uninstall --silent", uninstaller.display()))?;
        reg_set("EstimatedSize", "REG_DWORD", &size_kb)?;
        reg_set("NoModify", "REG_DWORD", "1")?;
        reg_set("NoRepair", "REG_DWORD", "1")?;
        log("Registered in Apps & features (uninstall from there)".into());
    }

    if opts.android {
        // Interactive (license prompt, big download): run it in its own console.
        // It opens DroidBox when it's done.
        use std::os::windows::process::CommandExt;
        let script = dir.join("setup-android.ps1");
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&script);
        if opts.launch {
            cmd.arg("-Launch").arg(&exe);
        }
        cmd.creation_flags(CREATE_NEW_CONSOLE).spawn().map_err(|e| format!("Couldn't start the Android setup: {e}"))?;
        log("Opened the Android Emulator setup window. Follow it there (press y to accept the licenses)".into());
    } else if opts.launch {
        Command::new(&exe).current_dir(dir).spawn().map_err(|e| format!("Couldn't start DroidBox: {e}"))?;
    }
    log("Installation complete".into());
    Ok(())
}

fn uninstall(opts: &Options, log: &dyn Fn(String)) -> Result<(), String> {
    close_droidbox(&opts.dir.join("droidbox.exe"));
    remove_shortcut(opts, "Desktop");
    remove_shortcut(opts, "Programs");
    if opts.register {
        let _ = hidden("reg").args(["delete", UNINSTALL_KEY, "/f"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
    }
    let dir = &opts.dir;
    for f in ["droidbox.exe", "setup-android.ps1", "README.md"] {
        let p = dir.join(f);
        if p.exists() {
            std::fs::remove_file(&p).map_err(|e| format!("Couldn't delete {}: {e}", p.display()))?;
        }
    }
    // A running exe can't delete itself: let cmd remove uninstall.exe and the
    // folder a moment after this process exits.
    let uninstaller = dir.join("uninstall.exe");
    let cleanup = format!(
        "ping 127.0.0.1 -n 3 > nul & del /f /q \"{}\" & rmdir \"{}\"",
        uninstaller.display(),
        dir.display()
    );
    // raw_arg: cmd doesn't understand the \" escaping that .arg() would add.
    use std::os::windows::process::CommandExt;
    let _ = hidden("cmd").arg("/c").raw_arg(&cleanup).spawn();
    log("DroidBox uninstalled (the Android SDK and your Android data are kept)".into());
    Ok(())
}

// ---------------------------------------------------------------- UI

enum Phase {
    Ready,
    Working,
    Done(Result<(), String>),
}

struct Setup {
    uninstall: bool,
    opts: Options,
    dir_text: String,
    android_status: (bool, String),
    java: bool,
    phase: Phase,
    lines: Vec<String>,
    tx: Sender<Result<String, Result<(), String>>>,
    rx: Receiver<Result<String, Result<(), String>>>,
}

impl Setup {
    fn start(&mut self, ctx: &egui::Context) {
        self.opts.dir = PathBuf::from(self.dir_text.trim());
        self.phase = Phase::Working;
        let (opts, tx, ctx, uninstall_mode) = (self.opts.clone(), self.tx.clone(), ctx.clone(), self.uninstall);
        std::thread::spawn(move || {
            let log = |l: String| {
                let _ = tx.send(Ok(l));
                ctx.request_repaint();
            };
            let r = if uninstall_mode { uninstall(&opts, &log) } else { install(&opts, &log) };
            let _ = tx.send(Err(r));
            ctx.request_repaint();
        });
    }
}

impl eframe::App for Setup {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Ok(line) => self.lines.push(line),
                Err(result) => self.phase = Phase::Done(result),
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(Color32::from_rgb(0x14, 0x16, 0x20)).inner_margin(24.0))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let logo = logo_texture(ctx);
                    ui.add(egui::Image::from_texture(egui::load::SizedTexture::from_handle(&logo)).fit_to_exact_size(Vec2::splat(56.0)));
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.add_space(4.0);
                        let title = if self.uninstall { "Uninstall DroidBox" } else { "Install DroidBox" };
                        ui.label(RichText::new(title).size(24.0).strong().color(Color32::WHITE));
                        ui.label(RichText::new(format!("Version {VERSION} • Smooth Android on your PC, no ads")).color(Color32::GRAY));
                    });
                });
                ui.add_space(18.0);

                let working = matches!(self.phase, Phase::Working);
                match &self.phase {
                    Phase::Ready if self.uninstall => {
                        ui.label(format!("DroidBox will be removed from {}", self.opts.dir.display()));
                        ui.label(RichText::new("The Android Emulator and your Android data will be kept").color(Color32::GRAY));
                    }
                    Phase::Ready => self.options_ui(ui),
                    _ => {
                        egui::ScrollArea::vertical().max_height(170.0).stick_to_bottom(true).show(ui, |ui| {
                            for l in &self.lines {
                                ui.label(format!("• {l}"));
                            }
                        });
                        if working {
                            ui.add_space(6.0);
                            ui.add(egui::Spinner::new());
                        }
                    }
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            match &self.phase {
                                Phase::Ready => {
                                    let label = if self.uninstall { "Uninstall" } else { "Install" };
                                    let go = egui::Button::new(RichText::new(label).size(16.0).color(Color32::WHITE))
                                        .fill(Color32::from_rgb(0x1e, 0x9e, 0x5a))
                                        .min_size(Vec2::new(120.0, 36.0));
                                    if ui.add(go).clicked() {
                                        self.start(ctx);
                                    }
                                    if ui.add(egui::Button::new("Cancel").min_size(Vec2::new(90.0, 36.0))).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                }
                                Phase::Working => {}
                                Phase::Done(r) => {
                                    if ui.add(egui::Button::new("Close").min_size(Vec2::new(90.0, 36.0))).clicked() {
                                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                                    }
                                    if let Err(e) = r {
                                        ui.label(RichText::new(format!("Failed: {e}")).color(Color32::from_rgb(0xff, 0x80, 0x80)));
                                    }
                                }
                            }
                        });
                    });
                });
            });
    }
}

impl Setup {
    fn options_ui(&mut self, ui: &mut egui::Ui) {
        ui.label("Install to");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.dir_text).desired_width(ui.available_width() - 80.0));
            if ui.button("Browse...").clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    self.dir_text = d.join("DroidBox").display().to_string();
                }
            }
        });
        ui.add_space(10.0);
        ui.checkbox(&mut self.opts.desktop, "Create a Desktop shortcut");
        ui.checkbox(&mut self.opts.start_menu, "Add to the Start Menu");
        ui.checkbox(&mut self.opts.launch, "Start DroidBox when done");
        ui.add_space(10.0);
        let (ready, text) = &self.android_status;
        if *ready {
            ui.label(RichText::new(format!("✔ {text}")).color(Color32::from_rgb(0x5d, 0xd3, 0x8c)));
        } else {
            ui.label(RichText::new(text).color(Color32::from_rgb(0xf0, 0xc0, 0x60)));
            ui.checkbox(&mut self.opts.android, "Install the Android Emulator and create a device (about a 3 GB download)");
            if self.opts.android && !self.java {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Java 17 is required first").color(Color32::from_rgb(0xff, 0x90, 0x90)));
                    if ui.link("Download Java 17").clicked() {
                        let _ = hidden("cmd").args(["/c", "start", "", JAVA_URL]).spawn();
                    }
                    if ui.small_button("Check again").clicked() {
                        self.java = has_java();
                    }
                });
            }
        }
    }
}

fn logo_texture(ctx: &egui::Context) -> egui::TextureHandle {
    let id = egui::Id::new("setup-logo");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t;
    }
    let icon = eframe::icon_data::from_png_bytes(ICON_PNG).unwrap_or_default();
    let img = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    let t = ctx.load_texture("setup-logo", img, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, t.clone()));
    t
}

fn setup_style(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into());
    for name in ["LeelawUI.ttf", "tahoma.ttf"] {
        if let Ok(bytes) = std::fs::read(PathBuf::from(&windir).join("Fonts").join(name)) {
            fonts.font_data.insert("thai".into(), egui::FontData::from_owned(bytes));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("thai".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_visuals(egui::Visuals::dark());
    ctx.style_mut(|s| s.text_styles.iter_mut().for_each(|(_, f)| f.size *= 1.1));
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let uninstall_mode = args.iter().any(|a| a == "--uninstall");
    let mut opts = Options::from_args(&args);
    if uninstall_mode && !args.iter().any(|a| a == "--dir") {
        // uninstall.exe lives in the install folder
        if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
            opts.dir = d;
        }
    }

    if args.iter().any(|a| a == "--silent") {
        let log = |l: String| println!("{l}");
        let r = if uninstall_mode { uninstall(&opts, &log) } else { install(&opts, &log) };
        if let Err(e) = r {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let (tx, rx) = channel();
    let app = Setup {
        uninstall: uninstall_mode,
        dir_text: opts.dir.display().to_string(),
        opts,
        android_status: android_ready(),
        java: has_java(),
        phase: Phase::Ready,
        lines: Vec::new(),
        tx,
        rx,
    };
    let title = if uninstall_mode { "Uninstall DroidBox" } else { "Install DroidBox" };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_icon(Arc::new(eframe::icon_data::from_png_bytes(ICON_PNG).unwrap_or_default()))
            .with_inner_size([560.0, 430.0])
            .with_resizable(false)
            .with_maximize_button(false),
        centered: true,
        ..Default::default()
    };
    eframe::run_native(title, options, Box::new(move |cc| {
        setup_style(&cc.egui_ctx);
        Ok(Box::new(app))
    }))
}
