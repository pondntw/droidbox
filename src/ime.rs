//! Fast typing through DroidBox's own Android keyboard (ime/, built into
//! assets/droidbox-ime.apk). Text goes over a socket and is committed straight
//! into the focused field: no clipboard, no key-code mapping, any language.
//!
//! The keyboard listens on the abstract socket "droidbox_ime"; we reach it with
//! `adb forward tcp:0 localabstract:droidbox_ime` and keep one connection open.

use crate::sdk::Sdk;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

pub const APK: &[u8] = include_bytes!("../assets/droidbox-ime.apk");
/// Must match -VersionCode in ime/build-apk.ps1.
pub const VERSION: u32 = 3;
pub const PACKAGE: &str = "dev.droidbox.ime";
pub const ID: &str = "dev.droidbox.ime/.DroidBoxIme";
pub const SOCKET: &str = "droidbox_ime";

/// Android key codes for keys we send through the keyboard while a text field
/// is focused, so they stay in order with the typed text.
pub mod keycode {
    pub const TAB: i32 = 61;
    pub const ENTER: i32 = 66;
    pub const DEL: i32 = 67; // Backspace
    pub const FORWARD_DEL: i32 = 112; // Delete
    pub const UP: i32 = 19;
    pub const DOWN: i32 = 20;
    pub const LEFT: i32 = 21;
    pub const RIGHT: i32 = 22;
    pub const MOVE_HOME: i32 = 122;
    pub const MOVE_END: i32 = 123;
}

pub struct ImeLink {
    tx: Sender<Vec<u8>>,
    /// Socket up *and* our keyboard is the active one in Android.
    connected: Arc<AtomicBool>,
    editing: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}

/// What the keyboard last reported.
struct State {
    active: AtomicBool,
    editing: Arc<AtomicBool>,
}

impl ImeLink {
    /// Installs/enables the keyboard on `serial` and keeps a connection to it
    /// in the background. Until it is connected, callers should fall back to
    /// the old typing path.
    pub fn start(sdk: Sdk, serial: String, on_log: impl Fn(String) + Send + 'static) -> ImeLink {
        let (tx, rx) = channel();
        let connected = Arc::new(AtomicBool::new(false));
        let editing = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (c, e, a) = (connected.clone(), editing.clone(), alive.clone());
        std::thread::spawn(move || run(sdk, serial, rx, c, e, a, on_log));
        ImeLink { tx, connected, editing, alive }
    }

    /// Ready for text.
    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Connected and a text field has focus (keys can go through the keyboard).
    pub fn editing(&self) -> bool {
        self.connected() && self.editing.load(Ordering::Relaxed)
    }

    pub fn text(&self, text: &str) {
        let mut msg = Vec::with_capacity(5 + text.len());
        msg.push(b'T');
        msg.extend_from_slice(&(text.len() as u32).to_be_bytes());
        msg.extend_from_slice(text.as_bytes());
        let _ = self.tx.send(msg);
    }

    pub fn key(&self, code: i32) {
        let mut msg = vec![b'K'];
        msg.extend_from_slice(&code.to_be_bytes());
        let _ = self.tx.send(msg);
    }
}

impl Drop for ImeLink {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }
}

fn run(
    sdk: Sdk,
    serial: String,
    rx: Receiver<Vec<u8>>,
    connected: Arc<AtomicBool>,
    editing: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    on_log: impl Fn(String),
) {
    if let Err(e) = sdk.ensure_ime(&serial, APK, VERSION) {
        on_log(format!("Couldn't install the DroidBox keyboard (typing the old way instead): {e}"));
        return;
    }
    let mut port = None;
    while alive.load(Ordering::Relaxed) {
        if port.is_none() {
            port = sdk.forward_local(&serial, SOCKET).ok();
        }
        let Some(p) = port else {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };
        match open(p) {
            Some(stream) => {
                serve(stream, &rx, &connected, &editing, &alive);
                connected.store(false, Ordering::Relaxed);
                editing.store(false, Ordering::Relaxed);
            }
            // The forward accepts even when the keyboard isn't running yet
            // (it starts once Android binds it); retry.
            None => std::thread::sleep(Duration::from_millis(1500)),
        }
    }
}

/// Connects and checks the keyboard's "DBX1\n" greeting.
fn open(port: u16) -> Option<TcpStream> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)).ok()?;
    s.set_nodelay(true).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut hello = [0u8; 5];
    s.read_exact(&mut hello).ok()?;
    (&hello == b"DBX1\n").then_some(s)
}

fn serve(
    stream: TcpStream,
    rx: &Receiver<Vec<u8>>,
    connected: &Arc<AtomicBool>,
    editing: &Arc<AtomicBool>,
    alive: &Arc<AtomicBool>,
) {
    let broken = Arc::new(AtomicBool::new(false));
    // Reader: state updates from the keyboard. Text only goes this way while
    // our keyboard is the active one (the user may switch to another).
    if let Ok(mut reader) = stream.try_clone() {
        let (connected, broken) = (connected.clone(), broken.clone());
        let state = State { active: AtomicBool::new(false), editing: editing.clone() };
        let _ = reader.set_read_timeout(None);
        std::thread::spawn(move || {
            let mut msg = [0u8; 2];
            while reader.read_exact(&mut msg).is_ok() {
                match msg[0] {
                    b'A' => state.active.store(msg[1] == 1, Ordering::Relaxed),
                    b'E' => state.editing.store(msg[1] == 1, Ordering::Relaxed),
                    _ => {}
                }
                connected.store(state.active.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            connected.store(false, Ordering::Relaxed);
            broken.store(true, Ordering::Relaxed);
        });
    }
    let mut writer = stream;
    while alive.load(Ordering::Relaxed) && !broken.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(msg) => {
                if writer.write_all(&msg).is_err() {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = writer.shutdown(std::net::Shutdown::Both);
}
