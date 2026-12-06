//! Live link to a running emulator over its gRPC API: streams the screen into
//! shared memory and sends touch / keyboard / clipboard events.
//!
//! The emulator advertises its gRPC port and access token in a discovery file
//! (`%TEMP%\avd\running\pid_<pid>.ini`), so this works with any emulator,
//! whether DroidBox, Android Studio or the command line started it.

pub mod pb {
    tonic::include_proto!("android.emulation.control");
}

use eframe::egui;
use pb::emulator_controller_client::EmulatorControllerClient;
use pb::image_format::ImgFormat;
use pb::image_transport::TransportChannel;
use pb::keyboard_event::KeyEventType;
use pb::{ClipData, ImageFormat, ImageTransport, KeyboardEvent, Touch, TouchEvent, WheelEvent};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tonic::metadata::MetadataValue;
use tonic::service::interceptor::InterceptedService;
use tonic::transport::Channel;

/// Newest screen image, already converted to egui's pixel format on the stream
/// thread so the UI thread only uploads it. The UI `take()`s it; frames it
/// didn't get to in time are simply replaced. May be smaller than the device
/// resolution (the emulator scales it to its own window size).
pub struct Frame {
    pub image: egui::ColorImage,
}

pub enum Input {
    /// Single-finger touch in device pixels; `down == false` lifts the finger.
    Touch { x: i32, y: i32, down: bool },
    Wheel { dy: i32 },
    /// W3C key name ("Enter", "GoBack", "AudioVolumeUp", ...).
    KeyPress(String),
    KeyDown(String),
    KeyUp(String),
    /// Any text. ASCII is typed; everything else (e.g. Thai) is pasted.
    Text(String),
    /// Put host text on Android's clipboard and press Ctrl+V.
    Paste(String),
    /// Press Ctrl+<letter> in Android; for 'c'/'x' the result comes back as Event::Clipboard.
    Ctrl(char),
}

pub enum Event {
    /// Device resolution (touch coordinates use this).
    Connected { width: usize, height: usize },
    Disconnected(String),
    Clipboard(String),
    Log(String),
}

pub struct EmuLink {
    pub frame: Arc<Mutex<Option<Frame>>>,
    input: mpsc::UnboundedSender<Input>,
    pub events: std::sync::mpsc::Receiver<Event>,
}

impl EmuLink {
    pub fn send(&self, input: Input) {
        let _ = self.input.send(input);
    }

    /// Connects in the background to the emulator on `console_port` (5554, 5556, ...),
    /// retrying while it starts up.
    pub fn connect(console_port: u16, ctx: egui::Context) -> EmuLink {
        let frame = Arc::new(Mutex::new(None));
        let (in_tx, in_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let frame2 = frame.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
            rt.block_on(run(console_port, frame2, in_rx, ev_tx, ctx));
        });
        EmuLink { frame, input: in_tx, events: ev_rx }
    }
}

/// Adds the emulator's access token to every call.
#[derive(Clone)]
pub struct Auth(Option<MetadataValue<tonic::metadata::Ascii>>);

impl tonic::service::Interceptor for Auth {
    fn call(&mut self, mut req: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        if let Some(v) = &self.0 {
            req.metadata_mut().insert("authorization", v.clone());
        }
        Ok(req)
    }
}

type Client = EmulatorControllerClient<InterceptedService<Channel, Auth>>;

/// gRPC port and token from the emulator's discovery file.
fn discover(console_port: u16) -> Option<(u16, Option<String>)> {
    let dir = std::env::temp_dir().join("avd").join("running");
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("pid_") && name.ends_with(".ini")) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else { continue };
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k).map(|v| v.trim().to_string()));
        if get("port.serial=").and_then(|p| p.parse::<u16>().ok()) != Some(console_port) {
            continue;
        }
        let port = get("grpc.port=")?.parse().ok()?;
        return Some((port, get("grpc.token=").filter(|t| !t.is_empty())));
    }
    None
}

async fn connect(console_port: u16) -> Result<Client, String> {
    let (port, token) = discover(console_port).ok_or("discovery file not found yet")?;
    let ch = tonic::transport::Endpoint::from_shared(format!("http://127.0.0.1:{port}"))
        .map_err(|e| e.to_string())?
        .connect_timeout(Duration::from_secs(2))
        .connect()
        .await
        .map_err(|e| e.to_string())?;
    let auth = Auth(token.and_then(|t| format!("Bearer {t}").parse().ok()));
    let mut client = EmulatorControllerClient::with_interceptor(ch, auth).max_decoding_message_size(64 << 20);
    client.get_status(()).await.map_err(|e| e.message().to_string())?;
    Ok(client)
}

/// Device resolution from the emulator's hardware config.
#[allow(deprecated)]
async fn device_size(client: &mut Client) -> Option<(usize, usize)> {
    let status = client.get_status(()).await.ok()?.into_inner();
    let cfg = status.hardware_config?;
    let get = |k: &str| cfg.entry.iter().find(|e| e.key == k).and_then(|e| e.value.parse::<usize>().ok());
    Some((get("hw.lcd.width")?, get("hw.lcd.height")?))
}

async fn run(
    console_port: u16,
    frame: Arc<Mutex<Option<Frame>>>,
    mut input: mpsc::UnboundedReceiver<Input>,
    events: std::sync::mpsc::Sender<Event>,
    ctx: egui::Context,
) {
    let notify = |e: Event| {
        let _ = events.send(e);
        ctx.request_repaint();
    };

    // The gRPC server comes up a few seconds after the emulator process starts.
    let mut client = None;
    let mut last_err = String::new();
    for _ in 0..180 {
        match connect(console_port).await {
            Ok(c) => {
                client = Some(c);
                break;
            }
            Err(e) => last_err = e,
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let Some(mut client) = client else {
        notify(Event::Disconnected(format!("Can't connect to emulator-{console_port}: {last_err}")));
        return;
    };

    let (w, h) = loop {
        if let Some(size) = device_size(&mut client).await {
            break size;
        }
        // Fallback: native screenshot size.
        let req = ImageFormat { format: ImgFormat::Rgb888 as i32, ..Default::default() };
        if let Ok(img) = client.get_screenshot(req).await {
            let f = img.into_inner().format.unwrap_or_default();
            if f.width > 0 && f.height > 0 {
                break (f.width as usize, f.height as usize);
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    notify(Event::Connected { width: w, height: h });

    // Input handling runs alongside the frame stream.
    let mut input_client = client.clone();
    let ev2 = events.clone();
    let ctx2 = ctx.clone();
    tokio::spawn(async move {
        let mut queue: std::collections::VecDeque<Input> = std::collections::VecDeque::new();
        loop {
            let first = match queue.pop_front() {
                Some(i) => i,
                None => match input.recv().await {
                    Some(i) => i,
                    None => break,
                },
            };
            // Merge text typed in quick succession into one event, so non-ASCII
            // (pasted) text goes in as one paste instead of racing per character.
            let i = if let Input::Text(mut t) = first {
                if !t.is_ascii() {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
                while let Ok(next) = input.try_recv() {
                    queue.push_back(next);
                }
                while matches!(queue.front(), Some(Input::Text(_))) {
                    if let Some(Input::Text(more)) = queue.pop_front() {
                        t.push_str(&more);
                    }
                }
                Input::Text(t)
            } else {
                first
            };
            if let Err(e) = handle_input(&mut input_client, i, &ev2).await {
                let _ = ev2.send(Event::Log(format!("Couldn't send input: {}", e.message())));
                ctx2.request_repaint();
            }
        }
    });

    let reason = stream_frames(client, w, h, &frame, &ctx).await;
    notify(Event::Disconnected(reason));
}

/// Streams frames via shared memory. The emulator creates the file named in
/// the handle (if we pre-create it, it writes elsewhere after the first frame),
/// so we map it only after frames start arriving.
async fn stream_frames(mut client: Client, w: usize, h: usize, frame: &Arc<Mutex<Option<Frame>>>, ctx: &egui::Context) -> String {
    let path = std::env::temp_dir().join(format!("droidbox-{}-{w}x{h}.rgb", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let transport = Some(ImageTransport {
        channel: TransportChannel::Mmap as i32,
        handle: format!("file:///{}", path.to_string_lossy().replace('\\', "/")),
    });
    let req = ImageFormat { format: ImgFormat::Rgb888 as i32, width: w as u32, height: h as u32, transport, ..Default::default() };
    let mut stream = match client.stream_screenshot(req).await {
        Ok(s) => s.into_inner(),
        Err(e) => return format!("Couldn't start the screen stream: {}", e.message()),
    };
    let mut map: Option<memmap2::Mmap> = None;
    let reason = loop {
        match stream.message().await {
            Ok(Some(img)) => {
                let f = img.format.unwrap_or_default();
                let (fw, fh) = (f.width as usize, f.height as usize);
                let size = fw * fh * 3;
                if size == 0 {
                    continue; // display off
                }
                if img.image.len() < size && map.as_ref().map_or(true, |m| m.len() < size) {
                    map = std::fs::File::open(&path).ok().and_then(|file| unsafe { memmap2::Mmap::map(&file) }.ok());
                }
                // Pixels are inline (emulator fallback) or in the shared memory.
                let src: &[u8] = if img.image.len() >= size {
                    &img.image[..size]
                } else {
                    match &map {
                        Some(m) if m.len() >= size => &m[..size],
                        _ => continue,
                    }
                };
                // Convert here (off the UI thread), then swap in under a very short lock.
                let pixels: Vec<egui::Color32> =
                    src.chunks_exact(3).map(|p| egui::Color32::from_rgb(p[0], p[1], p[2])).collect();
                let image = egui::ColorImage { size: [fw, fh], pixels };
                *frame.lock().unwrap() = Some(Frame { image });
                ctx.request_repaint();
            }
            Ok(None) => break "The emulator has closed".to_string(),
            Err(e) => break format!("Screen stream lost: {}", e.message()),
        }
    };
    drop(map);
    let _ = std::fs::remove_file(&path);
    reason
}

fn key(event_type: KeyEventType, key: &str) -> KeyboardEvent {
    KeyboardEvent { event_type: event_type as i32, key: key.to_string(), ..Default::default() }
}

async fn press_ctrl(c: &mut Client, letter: char) -> Result<(), tonic::Status> {
    c.send_key(key(KeyEventType::Keydown, "Control")).await?;
    c.send_key(key(KeyEventType::Keypress, &letter.to_ascii_lowercase().to_string())).await?;
    c.send_key(key(KeyEventType::Keyup, "Control")).await?;
    Ok(())
}

async fn paste(c: &mut Client, text: String) -> Result<(), tonic::Status> {
    c.set_clipboard(ClipData { text }).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    press_ctrl(c, 'v').await?;
    // Keys are handled asynchronously in the guest: let the paste read the
    // clipboard before anything changes it again.
    tokio::time::sleep(Duration::from_millis(150)).await;
    Ok(())
}

async fn handle_input(c: &mut Client, i: Input, events: &std::sync::mpsc::Sender<Event>) -> Result<(), tonic::Status> {
    match i {
        Input::Touch { x, y, down } => {
            let t = Touch {
                x,
                y,
                identifier: 0,
                pressure: if down { 1024 } else { 0 },
                touch_major: if down { 8 } else { 0 },
                ..Default::default()
            };
            c.send_touch(TouchEvent { touches: vec![t], display: 0 }).await?;
        }
        Input::Wheel { dy } => {
            let ev = WheelEvent { dx: 0, dy, display: 0 };
            c.inject_wheel(tokio_stream::iter(vec![ev])).await?;
        }
        Input::KeyPress(k) => {
            c.send_key(key(KeyEventType::Keypress, &k)).await?;
        }
        Input::KeyDown(k) => {
            c.send_key(key(KeyEventType::Keydown, &k)).await?;
        }
        Input::KeyUp(k) => {
            c.send_key(key(KeyEventType::Keyup, &k)).await?;
        }
        Input::Text(t) => {
            // Type ASCII runs directly; paste anything else (Thai, emoji, ...).
            let mut ascii = String::new();
            let mut other = String::new();
            for ch in t.chars() {
                let typable = ch == '\n' || ch == '\t' || (' '..='~').contains(&ch);
                if typable {
                    if !other.is_empty() {
                        paste(c, std::mem::take(&mut other)).await?;
                    }
                    ascii.push(ch);
                } else {
                    if !ascii.is_empty() {
                        c.send_key(KeyboardEvent { text: std::mem::take(&mut ascii), ..Default::default() }).await?;
                    }
                    other.push(ch);
                }
            }
            if !ascii.is_empty() {
                c.send_key(KeyboardEvent { text: ascii, ..Default::default() }).await?;
            }
            if !other.is_empty() {
                paste(c, other).await?;
            }
        }
        Input::Paste(t) => paste(c, t).await?,
        Input::Ctrl(letter) => {
            press_ctrl(c, letter).await?;
            if letter == 'c' || letter == 'x' {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let clip = c.get_clipboard(()).await?.into_inner().text;
                if !clip.is_empty() {
                    let _ = events.send(Event::Clipboard(clip));
                }
            }
        }
    }
    Ok(())
}
