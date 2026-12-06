#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod emu;
mod icons;
mod ime;
mod sdk;

use eframe::egui::{self, Color32, Key, Pos2, Rect, Sense, Vec2};
use emu::{EmuLink, Input};
use sdk::{Device, Sdk};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const PLAY_STORE: &str = "com.android.vending";
const TITLE_H: f32 = 38.0;
const TOOLBAR_W: f32 = 46.0;
/// Narrowest window that still fits every title-bar button.
const MIN_W: f32 = 560.0;
const BAR_BG: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x2a);
const TOOLBAR_BG: Color32 = Color32::from_rgb(0x15, 0x17, 0x22);
const ACCENT: Color32 = Color32::from_rgb(0x4c, 0x8b, 0xf5);

enum Msg {
    Log(String),
    Avds(Vec<String>),
    Devices(Vec<Device>),
    Packages(String, Vec<String>),
    /// The emulator process DroidBox started has exited.
    EmulatorExited { serial: String, status: String },
    /// Another DroidBox launch asked this window to come to the front.
    Show,
    /// Android's display rotation changed (0..=3, quarter turns from natural landscape).
    Rotation { serial: String, rotation: u8 },
}

#[derive(Clone, Copy, PartialEq)]
enum Gpu {
    Host,
    Auto,
    Software,
}

impl Gpu {
    fn flag(self) -> &'static str {
        match self {
            Gpu::Host => "host",
            Gpu::Auto => "auto",
            Gpu::Software => "swiftshader_indirect",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Gpu::Host => "Host GPU (fastest)",
            Gpu::Auto => "Automatic",
            Gpu::Software => "Software (if the screen is black or frozen)",
        }
    }
}

/// The Android device shown in the window.
struct Session {
    serial: String,
    avd: String,
    link: EmuLink,
    size: Option<(usize, usize)>,
    booted: bool,
    /// Display rotation; frames stay in the natural (landscape) layout and are
    /// turned upright when drawn.
    rotation: u8,
    /// Keeps the rotation watcher alive; cleared when the session ends.
    watching: Option<Arc<AtomicBool>>,
    /// DroidBox's own Android keyboard: instant typing in any language.
    ime: Option<ime::ImeLink>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(w) = &self.watching {
            w.store(false, Ordering::Relaxed);
        }
    }
}

/// Where a point of the upright screen (u, v in 0..1) is in the emulator's
/// frame (also 0..1). Android draws rotated content into the fixed landscape
/// frame; e.g. at rotation 1 the top of the portrait UI faces the frame's right.
fn frame_uv(rotation: u8, u: f32, v: f32) -> (f32, f32) {
    match rotation & 3 {
        1 => (1.0 - v, u),
        2 => (1.0 - u, 1.0 - v),
        3 => (v, 1.0 - u),
        _ => (u, v),
    }
}

struct App {
    ctx: egui::Context,
    sdk: Option<Sdk>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    avds: Vec<String>,
    devices: Vec<Device>,
    gpu: Gpu,
    cold_boot: bool,
    log: Vec<String>,
    show_log: bool,
    show_apps: bool,
    packages: Vec<String>,
    filter: String,
    filter_id: Option<egui::Id>,
    session: Option<Session>,
    texture: Option<egui::TextureHandle>,
    /// Frames shown in the current second, and the last full second's count.
    fps_count: u32,
    fps_since: Instant,
    fps: u32,
    touch: Option<(i32, i32)>,
    fullscreen: bool,
    hint_until: Option<Instant>,
    status: String,
    /// Open the only AVD automatically at startup (like BlueStacks).
    auto_open: bool,
    avds_loaded: bool,
    devices_loaded: bool,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_style(&cc.egui_ctx);
        let (tx, rx) = channel();
        let mut app = App {
            ctx: cc.egui_ctx.clone(),
            sdk: Sdk::find(),
            tx,
            rx,
            avds: Vec::new(),
            devices: Vec::new(),
            gpu: Gpu::Host,
            cold_boot: false,
            log: Vec::new(),
            show_log: false,
            show_apps: false,
            packages: Vec::new(),
            filter: String::new(),
            filter_id: None,
            session: None,
            texture: None,
            fps_count: 0,
            fps_since: Instant::now(),
            fps: 0,
            touch: None,
            fullscreen: false,
            hint_until: None,
            status: String::new(),
            auto_open: !std::env::args().any(|a| a == "--no-auto"),
            avds_loaded: false,
            devices_loaded: false,
        };
        if let Some(sdk) = app.sdk.clone() {
            app.push_log(format!("Found Android SDK: {}", sdk.root.display()));
            app.refresh_avds();
            start_device_poller(sdk, app.tx.clone(), app.ctx.clone());
        }
        app
    }

    fn push_log(&mut self, line: impl Into<String>) {
        let line = line.into();
        self.status = line.clone();
        self.log.push(line);
        if self.log.len() > 300 {
            self.log.drain(..100);
        }
    }

    /// Run `f` on a worker thread so the UI never freezes.
    fn spawn(&self, f: impl FnOnce(&Sdk, &Sender<Msg>) + Send + 'static) {
        let Some(sdk) = self.sdk.clone() else { return };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            f(&sdk, &tx);
            ctx.request_repaint();
        });
    }

    fn send(&self, input: Input) {
        if let Some(s) = &self.session {
            s.link.send(input);
        }
    }

    fn refresh_avds(&self) {
        self.spawn(|sdk, tx| {
            let _ = match sdk.list_avds() {
                Ok(list) => tx.send(Msg::Avds(list)),
                Err(e) => tx.send(Msg::Log(format!("Couldn't list AVDs: {e}"))),
            };
        });
    }

    fn refresh_packages(&self) {
        let Some(serial) = self.session.as_ref().map(|s| s.serial.clone()) else { return };
        self.spawn(move |sdk, tx| {
            let _ = match sdk.packages(&serial) {
                Ok(p) => tx.send(Msg::Packages(serial, p)),
                Err(e) => tx.send(Msg::Log(format!("Couldn't list apps: {e}"))),
            };
        });
    }

    fn running_device(&self, avd: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.avd.as_deref() == Some(avd))
    }

    /// Start (or attach to) an AVD and show it in this window.
    fn open_avd(&mut self, avd: String) {
        if let Some(dev) = self.running_device(&avd).cloned() {
            // Already running (started by DroidBox or anything else): just attach.
            self.push_log(format!("Connecting to {avd}..."));
            self.attach(avd, dev.serial.clone());
            return;
        }
        let used: Vec<u16> = self.devices.iter().filter_map(|d| console_port(&d.serial)).collect();
        let port = (5554..5682).step_by(2).find(|p| !used.contains(p)).unwrap_or(5554);
        let grpc = (8554..8700).find(|g| !port_open(*g)).unwrap_or(8554);
        let (gpu, cold) = (self.gpu.flag(), self.cold_boot);
        let name = avd.clone();
        let serial = format!("emulator-{port}");
        let ctx = self.ctx.clone();
        self.spawn(move |sdk, tx| {
            let (tx_line, tx_exit) = (tx.clone(), tx.clone());
            let on_line = move |line| {
                let _ = tx_line.send(Msg::Log(line));
            };
            let on_exit = move |status| {
                let _ = tx_exit.send(Msg::EmulatorExited { serial, status });
                ctx.request_repaint();
            };
            if let Err(e) = sdk.start_avd(&name, gpu, cold, port, grpc, on_line, on_exit) {
                let _ = tx.send(Msg::Log(e));
            }
        });
        self.push_log(format!("Starting {avd}..."));
        self.attach(avd, format!("emulator-{port}"));
    }

    fn attach(&mut self, avd: String, serial: String) {
        let link = EmuLink::connect(console_port(&serial).unwrap_or(5554), self.ctx.clone());
        let booted = self.devices.iter().any(|d| d.serial == serial && d.booted);
        self.session = Some(Session { serial: serial.clone(), avd, link, size: None, booted, rotation: 0, watching: None, ime: None });
        self.texture = None;
        self.packages.clear();
        if booted {
            self.on_booted(serial);
        }
    }

    /// Android finished booting (or was already up when we attached).
    fn on_booted(&mut self, serial: String) {
        self.refresh_packages();
        let alive = Arc::new(AtomicBool::new(true));
        let ime = self.sdk.clone().map(|sdk| {
            let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
            ime::ImeLink::start(sdk, serial.clone(), move |line| {
                let _ = tx.send(Msg::Log(line));
                ctx.request_repaint();
            })
        });
        if let Some(s) = self.session.as_mut().filter(|s| s.serial == serial) {
            s.watching = Some(alive.clone());
            s.ime = ime;
        }
        self.spawn(move |sdk, tx| {
            let _ = sdk.tune_for_desktop(&serial);
            let ctx_tx = tx.clone();
            sdk.watch_rotation(&serial, alive, |rotation| {
                let _ = ctx_tx.send(Msg::Rotation { serial: serial.clone(), rotation });
            });
        });
    }

    /// Rotate button: landscape <-> portrait.
    fn rotate(&self) {
        let Some(s) = self.session.as_ref().filter(|s| s.booted) else { return };
        let (serial, target) = (s.serial.clone(), if s.rotation % 2 == 0 { 1 } else { 0 });
        self.spawn(move |sdk, tx| {
            if let Err(e) = sdk.set_rotation(&serial, target) {
                let _ = tx.send(Msg::Log(format!("Couldn't rotate the screen: {e}")));
            }
        });
    }

    fn shutdown(&mut self) {
        if let Some(s) = self.session.take() {
            let serial = s.serial.clone();
            self.push_log(format!("Shutting down {}...", s.avd));
            self.spawn(move |sdk, _| {
                let _ = sdk.stop(&serial);
            });
        }
        self.texture = None;
        self.set_fullscreen(false);
    }

    fn install(&self, apks: Vec<PathBuf>) {
        let Some(serial) = self.session.as_ref().filter(|s| s.booted).map(|s| s.serial.clone()) else { return };
        self.spawn(move |sdk, tx| {
            for apk in apks {
                let name = apk.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let _ = tx.send(Msg::Log(format!("Installing {name}...")));
                let msg = match sdk.install_apk(&serial, &apk) {
                    Ok(_) => format!("Installed {name}"),
                    Err(e) => format!("Couldn't install {name}: {}", e.trim()),
                };
                let _ = tx.send(Msg::Log(msg));
            }
            if let Ok(p) = sdk.packages(&serial) {
                let _ = tx.send(Msg::Packages(serial, p));
            }
        });
    }

    fn launch(&self, package: String) {
        let Some(serial) = self.session.as_ref().map(|s| s.serial.clone()) else { return };
        self.spawn(move |sdk, tx| {
            if let Err(e) = sdk.launch(&serial, &package) {
                let _ = tx.send(Msg::Log(format!("Couldn't open {package}: {e}")));
            }
        });
    }

    fn pick_apk(&self) {
        if let Some(files) = rfd::FileDialog::new().add_filter("Android app", &["apk"]).pick_files() {
            self.install(files);
        }
    }

    fn screenshot(&mut self) {
        let dir = std::env::var("USERPROFILE")
            .map(|h| PathBuf::from(h).join("Pictures").join("DroidBox"))
            .unwrap_or_else(|_| PathBuf::from("."));
        let _ = std::fs::create_dir_all(&dir);
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let path = dir.join(format!("droidbox-{secs}.png"));
        let Some(serial) = self.session.as_ref().filter(|s| s.booted).map(|s| s.serial.clone()) else { return };
        self.spawn(move |sdk, tx| {
            let msg = match sdk.screenshot(&serial, &path) {
                Ok(()) => format!("Screenshot saved: {}", path.display()),
                Err(e) => format!("Couldn't save the screenshot: {e}"),
            };
            let _ = tx.send(Msg::Log(msg));
        });
    }

    fn toggle_apps(&mut self) {
        self.show_apps = !self.show_apps;
        if self.show_apps {
            self.refresh_packages();
        }
    }

    fn set_fullscreen(&mut self, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
            if on {
                self.hint_until = Some(Instant::now() + Duration::from_secs(3));
            }
        }
    }

    fn handle_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Log(l) => self.push_log(l),
                Msg::Avds(a) => {
                    self.avds = a;
                    self.avds_loaded = true;
                }
                Msg::Show => {
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                Msg::EmulatorExited { serial, status } => {
                    if self.session.as_ref().is_some_and(|s| s.serial == serial) {
                        let booted = self.session.as_ref().is_some_and(|s| s.booted);
                        self.session = None;
                        self.texture = None;
                        self.touch = None;
                        self.set_fullscreen(false);
                        self.show_log = !booted;
                        self.push_log(if booted {
                            "Android has shut down".to_string()
                        } else {
                            format!("Android failed to start (the emulator exited: {status}). See the log for details, then try starting it again")
                        });
                    }
                }
                Msg::Rotation { serial, rotation } => {
                    let mut turned = false;
                    if let Some(s) = self.session.as_mut().filter(|s| s.serial == serial) {
                        turned = s.rotation % 2 != rotation % 2;
                        s.rotation = rotation;
                    }
                    if turned {
                        self.fit_window_to_screen();
                    }
                }
                Msg::Packages(serial, p) => {
                    if self.session.as_ref().is_some_and(|s| s.serial == serial) {
                        self.packages = p;
                    }
                }
                Msg::Devices(d) => {
                    self.devices = d;
                    self.devices_loaded = true;
                    let mut just_booted = None;
                    if let Some(s) = self.session.as_mut() {
                        let booted = self.devices.iter().any(|d| d.serial == s.serial && d.booted);
                        if booted && !s.booted {
                            just_booted = Some(s.serial.clone());
                        }
                        s.booted = booted;
                    }
                    if let Some(serial) = just_booted {
                        self.push_log("Ready");
                        self.on_booted(serial);
                    }
                }
            }
        }
        if self.auto_open && self.avds_loaded && self.devices_loaded {
            self.auto_open = false;
            let args: Vec<String> = std::env::args().collect();
            if let Some(serial) = args.iter().position(|a| a == "--attach").and_then(|i| args.get(i + 1)) {
                let avd = self.devices.iter().find(|d| &d.serial == serial).and_then(|d| d.avd.clone()).unwrap_or_else(|| serial.clone());
                self.attach(avd, serial.clone());
            } else if self.session.is_none() && self.avds.len() == 1 {
                let avd = self.avds[0].clone();
                self.open_avd(avd);
            }
        }
        let mut drop_reason = None;
        if let Some(s) = self.session.as_mut() {
            while let Ok(ev) = s.link.events.try_recv() {
                match ev {
                    emu::Event::Connected { width, height } => s.size = Some((width, height)),
                    emu::Event::Clipboard(text) => self.ctx.copy_text(text),
                    emu::Event::Log(l) => {
                        self.log.push(l.clone());
                        self.status = l;
                    }
                    emu::Event::Disconnected(reason) => drop_reason = Some(reason),
                }
            }
        }
        if let Some(reason) = drop_reason {
            self.session = None;
            self.texture = None;
            self.touch = None;
            self.set_fullscreen(false);
            self.push_log(reason);
        }
    }

    fn update_texture(&mut self) {
        if self.fps_since.elapsed() >= Duration::from_secs(1) {
            self.fps = self.fps_count;
            self.fps_count = 0;
            self.fps_since = Instant::now();
        }
        if self.fps > 0 {
            // Let the counter fall back to 0 when the screen stops changing.
            self.ctx.request_repaint_after(Duration::from_secs(1));
        }
        let Some(s) = &self.session else { return };
        // Already converted on the stream thread: just take it and upload.
        let Some(f) = s.link.frame.lock().unwrap().take() else { return };
        self.fps_count += 1;
        match &mut self.texture {
            Some(t) => t.set(f.image, egui::TextureOptions::LINEAR),
            None => self.texture = Some(self.ctx.load_texture("android-screen", f.image, egui::TextureOptions::LINEAR)),
        }
    }

    /// After a landscape/portrait switch, reshape a normal (not maximized or
    /// full-screen) window around the new screen shape, keeping its height.
    fn fit_window_to_screen(&self) {
        let maximized = self.ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let Some(s) = self.session.as_ref() else { return };
        let Some((w, h)) = s.size else { return };
        if self.fullscreen || maximized {
            return;
        }
        let (dw, dh) = if s.rotation % 2 == 1 { (h, w) } else { (w, h) };
        let screen_h = self.ctx.screen_rect().height() - TITLE_H;
        // Keep room for the title bar's buttons (portrait gets side bars instead).
        let screen_w = (screen_h * dw as f32 / dh as f32).round().max(MIN_W - TOOLBAR_W);
        let apps = if self.show_apps { 300.0 } else { 0.0 };
        self.ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(Vec2::new(screen_w + TOOLBAR_W + apps, screen_h + TITLE_H)));
    }

    // ---------- keyboard ----------

    fn forward_keyboard(&mut self, ctx: &egui::Context) {
        let events = ctx.input(|i| i.events.clone());
        for ev in &events {
            if let egui::Event::Key { key: Key::F11, pressed: true, repeat: false, .. } = ev {
                let on = !self.fullscreen;
                self.set_fullscreen(on);
            }
        }
        // Typing goes to Android unless a DroidBox text box (app search) has focus.
        let typing_in_ui = self.show_apps && ctx.memory(|m| m.focused()).is_some_and(|f| Some(f) == self.filter_id);
        if typing_in_ui || !self.session.as_ref().is_some_and(|s| s.size.is_some()) {
            return;
        }
        // Fast path: DroidBox's keyboard inside Android (falls back to the old
        // gRPC / clipboard path until it is connected).
        let ime = self.session.as_ref().and_then(|s| s.ime.as_ref()).filter(|i| i.connected());
        for ev in events {
            match ev {
                egui::Event::Text(t) | egui::Event::Paste(t) if ime.is_some() => {
                    if let Some(ime) = ime {
                        ime.text(&t);
                    }
                }
                // In a text field: Backspace/Enter/arrows go the same way as the text,
                // so they stay in order. (Releases take the old path: Android drops a
                // stray key-up, but a lost one would leave a key held down.)
                egui::Event::Key { key, pressed: true, modifiers, .. }
                    if !modifiers.any() && ime.is_some_and(|i| i.editing()) && ime_key(key).is_some() =>
                {
                    if let (Some(ime), Some(code)) = (ime, ime_key(key)) {
                        ime.key(code);
                    }
                }
                egui::Event::Text(t) => self.send(Input::Text(t)),
                egui::Event::Paste(t) => self.send(Input::Paste(t)),
                egui::Event::Copy => self.send(Input::Ctrl('c')),
                egui::Event::Cut => self.send(Input::Ctrl('x')),
                egui::Event::Key { key, pressed, modifiers, .. } => {
                    if modifiers.command {
                        // Ctrl+C/X/V arrive as Copy/Cut/Paste above.
                        if pressed && !matches!(key, Key::C | Key::X | Key::V) {
                            let name = key.name();
                            if name.len() == 1 {
                                if let Some(ch) = name.chars().next().filter(|c| c.is_ascii_alphabetic()) {
                                    self.send(Input::Ctrl(ch.to_ascii_lowercase()));
                                }
                            }
                        }
                        continue;
                    }
                    if let Some(name) = android_key(key) {
                        self.send(if pressed { Input::KeyDown(name.into()) } else { Input::KeyUp(name.into()) });
                    }
                }
                _ => {}
            }
        }
    }

    // ---------- window chrome ----------

    fn title_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("title")
            .exact_height(TITLE_H)
            .frame(egui::Frame::none().fill(BAR_BG))
            .show(ctx, |ui| {
                let bar = ui.max_rect();
                // Drag / double-click on empty space moves / maximizes the window.
                let drag = ui.interact(bar, egui::Id::new("title-drag"), Sense::click_and_drag());
                if drag.double_clicked() {
                    let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                } else if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                ui.horizontal_centered(|ui| {
                    ui.add_space(10.0);
                    icons::logo(ui);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.add_space(3.0);
                        ui.label(egui::RichText::new("DroidBox").strong().size(14.0).color(Color32::WHITE));
                        let sub = match &self.session {
                            Some(s) if s.booted && self.fps > 0 => format!("{} • Android • {} fps", s.avd, self.fps),
                            Some(s) if s.booted => format!("{} • Android", s.avd),
                            Some(s) => format!("{} • Starting...", s.avd),
                            None => "v0.2".to_string(),
                        };
                        ui.label(egui::RichText::new(sub).size(10.0).color(Color32::GRAY));
                    });
                    ui.add_space(24.0);
                    let ready = self.session.as_ref().is_some_and(|s| s.size.is_some());
                    if icons::button(ui, icons::Icon::Back, "Back (Esc)", ready).clicked() {
                        self.send(Input::KeyPress("GoBack".into()));
                    }
                    if icons::button(ui, icons::Icon::Home, "Home", ready).clicked() {
                        self.send(Input::KeyPress("GoHome".into()));
                    }
                    if icons::button(ui, icons::Icon::Recents, "Recent apps", ready).clicked() {
                        self.send(Input::KeyPress("AppSwitch".into()));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(2.0);
                        if icons::close_button(ui).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        let max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        let (ic, tip) = if max { (icons::Icon::Restore, "Restore") } else { (icons::Icon::Maximize, "Maximize") };
                        if icons::button(ui, ic, tip, true).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                        }
                        if icons::button(ui, icons::Icon::Minimize, "Minimize", true).clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        ui.add_space(8.0);
                        if icons::button(ui, icons::Icon::Menu, "Installed apps", self.session.is_some()).clicked() {
                            self.toggle_apps();
                        }
                        // Latest status message lives here, so no bar eats into the Android screen.
                        if !self.status.is_empty() {
                            ui.add_space(12.0);
                            ui.add(
                                egui::Label::new(egui::RichText::new(&self.status).size(11.0).color(Color32::GRAY))
                                    .truncate(),
                            );
                        }
                    });
                });
            });
    }

    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("toolbar")
            .exact_width(TOOLBAR_W)
            .resizable(false)
            .frame(egui::Frame::none().fill(TOOLBAR_BG))
            .show(ctx, |ui| {
                use icons::Icon::*;
                let ready = self.session.as_ref().is_some_and(|s| s.size.is_some());
                let booted = self.session.as_ref().is_some_and(|s| s.booted);
                ui.vertical_centered(|ui| {
                    ui.add_space(8.0);
                    if icons::tool(ui, Fullscreen, "Fullscreen (F11)", true).clicked() {
                        let on = !self.fullscreen;
                        self.set_fullscreen(on);
                    }
                    let portrait = self.session.as_ref().is_some_and(|s| s.rotation % 2 == 1);
                    let tip = if portrait { "Rotate to landscape" } else { "Rotate to portrait" };
                    if icons::tool(ui, Rotate, tip, booted).clicked() {
                        self.rotate();
                    }
                    if icons::tool(ui, VolumeUp, "Volume up", ready).clicked() {
                        self.send(Input::KeyPress("AudioVolumeUp".into()));
                    }
                    if icons::tool(ui, VolumeDown, "Volume down", ready).clicked() {
                        self.send(Input::KeyPress("AudioVolumeDown".into()));
                    }
                    icons::separator(ui);
                    if icons::tool(ui, Apk, "Install APK (or drag and drop the file)", booted).clicked() {
                        self.pick_apk();
                    }
                    if icons::tool(ui, Store, "Play Store", booted).clicked() {
                        self.launch(PLAY_STORE.into());
                    }
                    if icons::tool(ui, Grid, "Installed apps", booted).clicked() {
                        self.toggle_apps();
                    }
                    if icons::tool(ui, Camera, "Screenshot (Pictures\\DroidBox)", ready).clicked() {
                        self.screenshot();
                    }
                    icons::separator(ui);
                    if icons::tool(ui, Log, "Log", true).clicked() {
                        self.show_log = !self.show_log;
                    }
                    if icons::tool(ui, Power, "Shut down Android", self.session.is_some()).clicked() {
                        self.shutdown();
                    }
                });
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    ui.add_space(8.0);
                    if icons::tool(ui, Recents, "Recent apps", ready).clicked() {
                        self.send(Input::KeyPress("AppSwitch".into()));
                    }
                    if icons::tool(ui, Home, "Home", ready).clicked() {
                        self.send(Input::KeyPress("GoHome".into()));
                    }
                    if icons::tool(ui, Back, "Back", ready).clicked() {
                        self.send(Input::KeyPress("GoBack".into()));
                    }
                });
            });
    }

    fn apps_panel(&mut self, ctx: &egui::Context) {
        egui::SidePanel::right("apps").default_width(300.0).resizable(true).show(ctx, |ui| {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.heading("Apps");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("✕").clicked() {
                        self.show_apps = false;
                    }
                    if ui.button("Refresh").clicked() {
                        self.refresh_packages();
                    }
                });
            });
            ui.horizontal(|ui| {
                if ui.button("Install APK...").clicked() {
                    self.pick_apk();
                }
                if ui.button("Play Store").clicked() {
                    self.launch(PLAY_STORE.into());
                }
            });
            let search = ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("Search apps...").desired_width(f32::INFINITY));
            self.filter_id = Some(search.id);
            ui.separator();
            let filter = self.filter.to_lowercase();
            let pkgs: Vec<String> = self.packages.iter().filter(|p| p.to_lowercase().contains(&filter)).cloned().collect();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if pkgs.is_empty() {
                    ui.weak("No apps yet. Install from the Play Store or drop an .apk file here");
                }
                for pkg in pkgs {
                    ui.horizontal(|ui| {
                        if ui.small_button("Open").clicked() {
                            self.launch(pkg.clone());
                        }
                        if ui.small_button("Remove").on_hover_text("Uninstall").clicked() {
                            let serial = self.session.as_ref().map(|s| s.serial.clone()).unwrap_or_default();
                            let p = pkg.clone();
                            self.spawn(move |sdk, tx| {
                                let msg = match sdk.uninstall(&serial, &p) {
                                    Ok(_) => format!("Uninstalled {p}"),
                                    Err(e) => format!("Couldn't uninstall {p}: {e}"),
                                };
                                let _ = tx.send(Msg::Log(msg));
                                if let Ok(list) = sdk.packages(&serial) {
                                    let _ = tx.send(Msg::Packages(serial, list));
                                }
                            });
                        }
                        ui.label(egui::RichText::new(short_name(&pkg)).strong()).on_hover_text(&pkg);
                    });
                }
            });
        });
    }

    fn log_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("log").resizable(true).default_height(140.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Log");
                if ui.small_button("Clear").clicked() {
                    self.log.clear();
                }
                if ui.small_button("Hide").clicked() {
                    self.show_log = false;
                }
            });
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                for line in &self.log {
                    ui.monospace(line);
                }
            });
        });
    }

    // ---------- screens ----------

    fn home_screen(&mut self, ui: &mut egui::Ui) {
        if self.sdk.is_none() {
            ui.vertical_centered(|ui| {
                ui.add_space(80.0);
                ui.heading("Android SDK not found");
                ui.label("Run setup-android.ps1 first, then search again");
                if ui.button("Search again").clicked() {
                    self.sdk = Sdk::find();
                    if let Some(sdk) = self.sdk.clone() {
                        self.refresh_avds();
                        start_device_poller(sdk, self.tx.clone(), self.ctx.clone());
                    }
                }
            });
            return;
        }
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.2);
            ui.label(egui::RichText::new("DroidBox").size(34.0).strong().color(Color32::WHITE));
            ui.label(egui::RichText::new("Android on your PC: light, no ads").color(Color32::GRAY));
            ui.add_space(24.0);
            if self.avds.is_empty() {
                ui.label("No virtual device yet. Run setup-android.ps1 to create one");
            }
            for avd in self.avds.clone() {
                let running = self.running_device(&avd).is_some();
                let label = if running { format!("Open {avd}  (running)") } else { format!("Start {avd}") };
                let btn = egui::Button::new(egui::RichText::new(label).size(18.0).color(Color32::WHITE))
                    .fill(ACCENT)
                    .min_size(Vec2::new(280.0, 48.0))
                    .rounding(8.0);
                if ui.add(btn).clicked() {
                    self.open_avd(avd.clone());
                }
                ui.add_space(8.0);
            }
            ui.add_space(16.0);
            egui::ComboBox::from_label("Graphics").selected_text(self.gpu.label()).show_ui(ui, |ui| {
                for g in [Gpu::Host, Gpu::Auto, Gpu::Software] {
                    ui.selectable_value(&mut self.gpu, g, g.label());
                }
            });
            ui.checkbox(&mut self.cold_boot, "Cold boot (full restart, skip the snapshot)");
        });
    }

    fn android_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, allow_input: bool) {
        let area = ui.max_rect();
        ui.painter().rect_filled(area, 0.0, Color32::BLACK);
        let Some((w, h)) = self.session.as_ref().and_then(|s| s.size) else {
            boot_splash(ui, area);
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        };
        // Fill the whole area. A window is rarely exactly 16:9 (title bar, toolbar,
        // taskbar), so stretch when the mismatch is too small to notice; only a
        // clearly different shape (e.g. a tall narrow window) gets black bars.
        // Portrait = black bars left and right (by design).
        let rotation = self.session.as_ref().map_or(0, |s| s.rotation);
        let (dw, dh) = if rotation % 2 == 1 { (h as f32, w as f32) } else { (w as f32, h as f32) };
        let (fx, fy) = (area.width() / dw, area.height() / dh);
        let (sx, sy) = if (fx / fy - 1.0).abs() <= 0.08 {
            (fx, fy)
        } else {
            let s = fx.min(fy);
            (s, s)
        };
        let rect = Rect::from_center_size(area.center(), Vec2::new(dw * sx, dh * sy));
        if let Some(t) = &self.texture {
            // Quad with per-corner texture coordinates turns the landscape frame upright.
            let mut mesh = egui::Mesh::with_texture(t.id());
            let corners = [(rect.left_top(), 0.0, 0.0), (rect.right_top(), 1.0, 0.0), (rect.right_bottom(), 1.0, 1.0), (rect.left_bottom(), 0.0, 1.0)];
            for (pos, u, v) in corners {
                let (tu, tv) = frame_uv(rotation, u, v);
                mesh.vertices.push(egui::epaint::Vertex { pos, uv: Pos2::new(tu, tv), color: Color32::WHITE });
            }
            mesh.indices = vec![0, 1, 2, 0, 2, 3];
            ui.painter().add(egui::Shape::mesh(mesh));
        }
        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        if !self.session.as_ref().is_some_and(|s| s.booted) {
            boot_splash(ui, area);
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        if allow_input {
            // Mouse -> single-finger touch.
            let to_device = |p: Pos2| -> (i32, i32) {
                // Touch goes to the physical (landscape) touchscreen; Android applies the rotation.
                let (u, v) = ((p.x - rect.min.x) / rect.width(), (p.y - rect.min.y) / rect.height());
                let (fu, fv) = frame_uv(rotation, u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
                let x = (fu * w as f32).clamp(0.0, w as f32 - 1.0);
                let y = (fv * h as f32).clamp(0.0, h as f32 - 1.0);
                (x as i32, y as i32)
            };
            let (pressed, down, pos, scroll) =
                ctx.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.interact_pos(), i.raw_scroll_delta.y));
            if let Some(p) = pos {
                if pressed && resp.hovered() {
                    let d = to_device(p);
                    self.touch = Some(d);
                    self.send(Input::Touch { x: d.0, y: d.1, down: true });
                    // Clicking the screen gives the keyboard back to Android.
                    if let Some(id) = ctx.memory(|m| m.focused()) {
                        ctx.memory_mut(|m| m.surrender_focus(id));
                    }
                } else if down && self.touch.is_some() {
                    let d = to_device(p);
                    if Some(d) != self.touch {
                        self.touch = Some(d);
                        self.send(Input::Touch { x: d.0, y: d.1, down: true });
                    }
                }
            }
            if !down {
                if let Some((x, y)) = self.touch.take() {
                    self.send(Input::Touch { x, y, down: false });
                }
            }
            if scroll != 0.0 && resp.hovered() {
                let notches = (scroll / 40.0).round() as i32;
                let dy = if notches == 0 { scroll.signum() as i32 } else { notches.clamp(-10, 10) };
                self.send(Input::Wheel { dy });
            }
        }

        if self.fullscreen && self.hint_until.is_some_and(|t| Instant::now() < t) {
            let r = Rect::from_center_size(Pos2::new(area.center().x, area.min.y + 40.0), Vec2::new(300.0, 34.0));
            ui.painter().rect_filled(r, 8.0, Color32::from_black_alpha(190));
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "Press F11 to exit fullscreen", egui::FontId::proportional(15.0), Color32::WHITE);
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// Borderless window: resize from the edges. Returns true while over an edge.
    fn edge_resize(&self, ctx: &egui::Context) -> bool {
        if self.fullscreen || ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
            return false;
        }
        let Some(p) = ctx.input(|i| i.pointer.hover_pos()) else { return false };
        let r = ctx.screen_rect();
        let m = 5.0;
        let (l, rt, t, b) = (p.x < r.min.x + m, p.x > r.max.x - m, p.y < r.min.y + m, p.y > r.max.y - m);
        use egui::viewport::ResizeDirection as D;
        let dir = match (l, rt, t, b) {
            (true, _, true, _) => D::NorthWest,
            (_, true, true, _) => D::NorthEast,
            (true, _, _, true) => D::SouthWest,
            (_, true, _, true) => D::SouthEast,
            (true, ..) => D::West,
            (_, true, ..) => D::East,
            (_, _, true, _) => D::North,
            (.., true) => D::South,
            _ => return false,
        };
        ctx.set_cursor_icon(match dir {
            D::North | D::South => egui::CursorIcon::ResizeVertical,
            D::East | D::West => egui::CursorIcon::ResizeHorizontal,
            D::NorthWest | D::SouthEast => egui::CursorIcon::ResizeNwSe,
            D::NorthEast | D::SouthWest => egui::CursorIcon::ResizeNeSw,
        });
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
        true
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_messages();
        self.update_texture();

        if ctx.input(|i| i.viewport().close_requested()) {
            // Closing the window shuts the Android device down (Quick Boot saves its state).
            if let (Some(s), Some(sdk)) = (&self.session, &self.sdk) {
                sdk.stop_detached(&s.serial);
            }
        }

        // Drag & drop APKs onto the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            let apks: Vec<PathBuf> = dropped.into_iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("apk"))).collect();
            if apks.is_empty() {
                self.push_log("Only .apk files are supported");
            } else if self.session.as_ref().is_some_and(|s| s.booted) {
                self.install(apks);
            } else {
                self.push_log("Wait for Android to finish booting, then drop the APK");
            }
        }

        let on_edge = self.edge_resize(ctx);
        self.forward_keyboard(ctx);

        if !self.fullscreen {
            self.title_bar(ctx);
            self.toolbar(ctx);
            if self.show_apps && self.session.is_some() {
                self.apps_panel(ctx);
            }
            if self.show_log {
                self.log_panel(ctx);
            }
        }

        egui::CentralPanel::default().frame(egui::Frame::none().fill(Color32::BLACK)).show(ctx, |ui| {
            if self.session.is_some() {
                self.android_screen(ui, ctx, !on_edge);
            } else {
                ui.painter().rect_filled(ui.max_rect(), 0.0, Color32::from_rgb(0x10, 0x11, 0x18));
                self.home_screen(ui);
            }
        });

        // Buttons must not keep keyboard focus (Space/Enter would re-click them
        // instead of reaching Android); only the app search box may.
        if let Some(f) = ctx.memory(|m| m.focused()) {
            if Some(f) != self.filter_id || !self.show_apps {
                ctx.memory_mut(|m| m.surrender_focus(f));
            }
        }
    }
}

/// Full-area "starting Android" screen with an animated progress bar.
fn boot_splash(ui: &egui::Ui, area: Rect) {
    let p = ui.painter();
    p.rect_filled(area, 0.0, Color32::from_rgb(0x10, 0x11, 0x18));
    let c = area.center();
    // Logo
    let logo = Rect::from_center_size(c - Vec2::new(0.0, 60.0), Vec2::splat(80.0));
    icons::paint_logo(ui.ctx(), p, logo);
    p.text(c + Vec2::new(0.0, 10.0), egui::Align2::CENTER_CENTER, "DroidBox", egui::FontId::proportional(26.0), Color32::WHITE);
    p.text(c + Vec2::new(0.0, 42.0), egui::Align2::CENTER_CENTER, "Starting Android...", egui::FontId::proportional(15.0), Color32::GRAY);
    // Indeterminate progress bar
    let bar = Rect::from_center_size(c + Vec2::new(0.0, 74.0), Vec2::new(220.0, 4.0));
    p.rect_filled(bar, 2.0, Color32::from_white_alpha(25));
    let t = ui.input(|i| i.time) as f32;
    let x = (t * 0.8).fract();
    let seg_w = 70.0;
    let x0 = bar.min.x + (bar.width() + seg_w) * x - seg_w;
    let seg = Rect::from_min_max(Pos2::new(x0.max(bar.min.x), bar.min.y), Pos2::new((x0 + seg_w).min(bar.max.x), bar.max.y));
    if seg.width() > 0.0 {
        p.rect_filled(seg, 2.0, ACCENT);
    }
}

/// Only one DroidBox window: a second launch pokes the first one and exits.
const INSTANCE_PORT: u16 = 47_811;

fn claim_single_instance() -> Option<std::net::TcpListener> {
    std::net::TcpListener::bind(("127.0.0.1", INSTANCE_PORT)).ok()
}

fn listen_for_show(listener: std::net::TcpListener, tx: Sender<Msg>, ctx: egui::Context) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stream.is_ok() {
                let _ = tx.send(Msg::Show);
                ctx.request_repaint();
            }
        }
    });
}

fn console_port(serial: &str) -> Option<u16> {
    serial.strip_prefix("emulator-")?.parse().ok()
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(150)).is_ok()
}

/// PC key -> W3C key name the emulator understands.
fn android_key(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Tab => "Tab",
        Key::Escape => "Escape",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        _ => return None,
    })
}

/// Keys sent through DroidBox's keyboard while a text field has focus.
fn ime_key(key: Key) -> Option<i32> {
    use ime::keycode::*;
    Some(match key {
        Key::Enter => ENTER,
        Key::Backspace => DEL,
        Key::Delete => FORWARD_DEL,
        Key::Tab => TAB,
        Key::ArrowUp => UP,
        Key::ArrowDown => DOWN,
        Key::ArrowLeft => LEFT,
        Key::ArrowRight => RIGHT,
        Key::Home => MOVE_HOME,
        Key::End => MOVE_END,
        _ => return None,
    })
}

/// "com.instagram.android" -> "Instagram"
fn short_name(pkg: &str) -> String {
    let pick = pkg
        .split('.')
        .rev()
        .find(|p| !matches!(*p, "android" | "app" | "mobile" | "free" | "lite"))
        .unwrap_or(pkg);
    let mut s = pick.to_string();
    if let Some(f) = s.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    s
}

fn start_device_poller(sdk: Sdk, tx: Sender<Msg>, ctx: egui::Context) {
    std::thread::spawn(move || {
        let mut last: Option<Vec<Device>> = None;
        loop {
            if let Ok(devs) = sdk.devices() {
                if last.as_ref() != Some(&devs) {
                    if tx.send(Msg::Devices(devs.clone())).is_err() {
                        return; // app closed
                    }
                    ctx.request_repaint();
                    last = Some(devs);
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Dark theme + a Thai-capable font borrowed from Windows.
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
}

fn main() -> eframe::Result<()> {
    let Some(listener) = claim_single_instance() else {
        // Already running: bring that window to the front instead.
        let _ = std::net::TcpStream::connect(("127.0.0.1", INSTANCE_PORT));
        return Ok(());
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DroidBox")
            .with_icon(Arc::new(eframe::icon_data::from_png_bytes(icons::ICON_PNG).unwrap_or_default()))
            // Android area exactly 1280x720 (16:9) next to the title bar and toolbar.
            .with_inner_size([1280.0 + TOOLBAR_W, 720.0 + TITLE_H])
            .with_min_inner_size([MIN_W, 440.0])
            .with_decorations(false)
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "DroidBox",
        options,
        Box::new(move |cc| {
            let app = App::new(cc);
            listen_for_show(listener, app.tx.clone(), cc.egui_ctx.clone());
            Ok(Box::new(app))
        }),
    )
}
