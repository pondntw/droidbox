package dev.droidbox.ime;

import android.inputmethodservice.InputMethodService;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.os.Handler;
import android.os.Looper;
import android.text.InputType;
import android.view.KeyEvent;
import android.view.inputmethod.EditorInfo;
import android.view.inputmethod.InputConnection;

import java.io.BufferedInputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;

/**
 * Keyboard for DroidBox: text typed on the PC arrives over a local socket and
 * is committed straight into the focused field, so every language (e.g. Thai)
 * types instantly, without the clipboard or key-code mapping.
 *
 * DroidBox reaches the socket with: adb forward tcp:0 localabstract:droidbox_ime
 *
 * Protocol (big-endian), after the keyboard sends "DBX1\n":
 *   to the keyboard:   'T' int length, UTF-8 bytes   commit text
 *                      'K' int keyCode               press and release a key (Backspace, Enter, arrows...)
 *   from the keyboard: 'A' byte 1/0                  this keyboard is / isn't the active one
 *                      'E' byte 1/0                  a text field gained / lost focus
 */
public class DroidBoxIme extends InputMethodService {
    private static final String SOCKET = "droidbox_ime";
    private static final Handler MAIN = new Handler(Looper.getMainLooper());

    /** The live keyboard service; the socket server outlives service restarts. */
    private static volatile DroidBoxIme current;
    private static boolean serverStarted;
    private static final Object OUT_LOCK = new Object();
    private static OutputStream clientOut;
    private static volatile boolean editing;

    @Override
    public void onCreate() {
        super.onCreate();
        current = this;
        startServer();
        send(new byte[] {'A', 1});
    }

    // The user picked another keyboard: tell DroidBox to type the old way.
    @Override
    public void onDestroy() {
        if (current == this) current = null;
        setEditing(false);
        send(new byte[] {'A', 0});
        super.onDestroy();
    }

    @Override
    public void onStartInput(EditorInfo attribute, boolean restarting) {
        super.onStartInput(attribute, restarting);
        setEditing(attribute != null && attribute.inputType != InputType.TYPE_NULL);
    }

    @Override
    public void onFinishInput() {
        super.onFinishInput();
        setEditing(false);
    }

    private static void setEditing(boolean on) {
        editing = on;
        send(new byte[] {'E', (byte) (on ? 1 : 0)});
    }

    private static void send(byte[] msg) {
        synchronized (OUT_LOCK) {
            if (clientOut == null) return;
            try {
                clientOut.write(msg);
                clientOut.flush();
            } catch (IOException e) {
                clientOut = null;
            }
        }
    }

    // Typing comes from the PC keyboard: never show an on-screen keyboard.
    @Override
    public boolean onEvaluateInputViewShown() {
        return false;
    }

    @Override
    public boolean onEvaluateFullscreenMode() {
        return false;
    }

    /** One server per process: an abstract socket name can only be bound once. */
    private static synchronized void startServer() {
        if (serverStarted) return;
        serverStarted = true;
        Thread t = new Thread(DroidBoxIme::serve, "droidbox-ime");
        t.setDaemon(true);
        t.start();
    }

    private static void serve() {
        LocalServerSocket server;
        try {
            server = new LocalServerSocket(SOCKET);
        } catch (IOException e) {
            return;
        }
        while (true) {
            try (LocalSocket client = server.accept()) {
                handle(client);
            } catch (IOException ignored) {
                // client went away; wait for the next one
            }
        }
    }

    private static void handle(LocalSocket client) throws IOException {
        synchronized (OUT_LOCK) {
            OutputStream out = client.getOutputStream();
            out.write("DBX1\n".getBytes(StandardCharsets.US_ASCII));
            out.write(new byte[] {'A', (byte) (current != null ? 1 : 0), 'E', (byte) (editing ? 1 : 0)});
            out.flush();
            clientOut = out;
        }
        DataInputStream in = new DataInputStream(new BufferedInputStream(client.getInputStream()));
        while (true) {
            int type = in.read();
            if (type < 0) return;
            if (type == 'T') {
                int n = in.readInt();
                if (n < 0 || n > (1 << 20)) return;
                byte[] bytes = new byte[n];
                in.readFully(bytes);
                final String text = new String(bytes, StandardCharsets.UTF_8);
                MAIN.post(new Runnable() {
                    @Override
                    public void run() {
                        commit(text);
                    }
                });
            } else if (type == 'K') {
                final int keyCode = in.readInt();
                MAIN.post(new Runnable() {
                    @Override
                    public void run() {
                        key(keyCode);
                    }
                });
            } else {
                return; // unknown message: drop the connection
            }
        }
    }

    private static void commit(String text) {
        DroidBoxIme ime = current;
        if (ime == null) return;
        InputConnection ic = ime.getCurrentInputConnection();
        if (ic != null) ic.commitText(text, 1);
    }

    private static void key(int keyCode) {
        DroidBoxIme ime = current;
        if (ime == null) return;
        InputConnection ic = ime.getCurrentInputConnection();
        if (ic == null) return;
        // Deletes go through the InputConnection like commitText, so they stay in
        // order with the text (key events take a separate, later queue).
        if (keyCode == KeyEvent.KEYCODE_DEL || keyCode == KeyEvent.KEYCODE_FORWARD_DEL) {
            CharSequence selected = ic.getSelectedText(0);
            if (selected != null && selected.length() > 0) {
                ic.commitText("", 1);
            } else if (keyCode == KeyEvent.KEYCODE_DEL) {
                ic.deleteSurroundingTextInCodePoints(1, 0);
            } else {
                ic.deleteSurroundingTextInCodePoints(0, 1);
            }
            return;
        }
        if (keyCode == KeyEvent.KEYCODE_ENTER) {
            // Single-line fields: Enter runs the field's action (search, send, next...).
            EditorInfo ei = ime.getCurrentInputEditorInfo();
            if (ei != null && (ei.inputType & InputType.TYPE_TEXT_FLAG_MULTI_LINE) == 0
                    && (ei.imeOptions & EditorInfo.IME_FLAG_NO_ENTER_ACTION) == 0) {
                int action = ei.imeOptions & EditorInfo.IME_MASK_ACTION;
                if (action != EditorInfo.IME_ACTION_NONE && action != EditorInfo.IME_ACTION_UNSPECIFIED) {
                    ic.performEditorAction(action);
                    return;
                }
            }
        }
        ime.sendDownUpKeyEvents(keyCode);
    }
}
