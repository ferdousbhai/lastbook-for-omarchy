// SPDX-License-Identifier: MIT
//! The Python engine (app/engine_pipe.py) as a child process: length-prefixed binary frames on stdin/stdout, no port.
//!
//! Each frame is `[magic: 0x01][header_len: u32 BE][payload_len: u32 BE][header_json][raw_payload]` (docs/ENGINE.md).
//! Requests send `{"id", "method", "path"}` + raw body bytes; answers return head, raw data frames (zero Base64), and
//! end, all carrying the id. The engine leaves when its input closes, which happens however this program ends.

use std::{
    collections::HashMap,
    io::{self, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Minimal async MPSC/MPMC unbounded channel built on std so worker threads can wake the GLib main loop without
/// pulling an external async channel stack.
pub mod chan {
    use std::{
        collections::VecDeque,
        future::poll_fn,
        sync::{Arc, Condvar, Mutex},
        task::{Poll, Waker},
    };

    struct State<T> {
        queue: VecDeque<T>,
        senders: usize,
        receivers: usize,
        wakers: Vec<Waker>,
    }

    struct Inner<T> {
        state: Mutex<State<T>>,
        wake: Condvar,
    }

    pub struct Sender<T>(Arc<Inner<T>>);
    pub struct Receiver<T>(Arc<Inner<T>>);

    pub fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
        let inner = Arc::new(Inner {
            state: Mutex::new(State { queue: VecDeque::new(), senders: 1, receivers: 1, wakers: Vec::new() }),
            wake: Condvar::new(),
        });
        (Sender(inner.clone()), Receiver(inner))
    }

    impl<T> Clone for Sender<T> {
        fn clone(&self) -> Self {
            self.0.state.lock().unwrap_or_else(|e| e.into_inner()).senders += 1;
            Self(self.0.clone())
        }
    }

    impl<T> Drop for Sender<T> {
        fn drop(&mut self) {
            let wakers = {
                let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                s.senders -= 1;
                if s.senders == 0 {
                    self.0.wake.notify_all();
                    std::mem::take(&mut s.wakers)
                } else {
                    Vec::new()
                }
            };
            for w in wakers {
                w.wake();
            }
        }
    }

    impl<T> Sender<T> {
        pub fn send(&self, value: T) -> Result<(), T> {
            let wakers = {
                let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                if s.receivers == 0 {
                    return Err(value);
                }
                s.queue.push_back(value);
                self.0.wake.notify_one();
                std::mem::take(&mut s.wakers)
            };
            for w in wakers {
                w.wake();
            }
            Ok(())
        }
    }

    impl<T> Clone for Receiver<T> {
        fn clone(&self) -> Self {
            self.0.state.lock().unwrap_or_else(|e| e.into_inner()).receivers += 1;
            Self(self.0.clone())
        }
    }

    impl<T> Drop for Receiver<T> {
        fn drop(&mut self) {
            self.0.state.lock().unwrap_or_else(|e| e.into_inner()).receivers -= 1;
        }
    }

    impl<T> Receiver<T> {
        pub fn try_recv(&self) -> Option<T> {
            self.0.state.lock().unwrap_or_else(|e| e.into_inner()).queue.pop_front()
        }

        pub async fn recv(&self) -> Result<T, ()> {
            poll_fn(|cx| {
                let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(v) = s.queue.pop_front() {
                    Poll::Ready(Ok(v))
                } else if s.senders == 0 {
                    Poll::Ready(Err(()))
                } else {
                    if !s.wakers.iter().any(|w| w.will_wake(cx.waker())) {
                        s.wakers.push(cx.waker().clone());
                    }
                    Poll::Pending
                }
            })
            .await
        }

        #[cfg(test)]
        pub fn recv_blocking(&self) -> Result<T, ()> {
            let mut s = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(v) = s.queue.pop_front() {
                    return Ok(v);
                }
                if s.senders == 0 {
                    return Err(());
                }
                s = self.0.wake.wait(s).unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

pub const FRAME_MAGIC: u8 = 0x01;
const MAX_HEADER: usize = 1024 * 1024;
const MAX_PAYLOAD: usize = 65 * 1024 * 1024;

fn write_frame(w: &mut impl Write, header: &[u8], payload: &[u8]) -> io::Result<()> {
    let hlen = u32::try_from(header.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame header too large"))?;
    let plen = u32::try_from(payload.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame payload too large"))?;
    let mut prefix = [0u8; 9];
    prefix[0] = FRAME_MAGIC;
    prefix[1..5].copy_from_slice(&hlen.to_be_bytes());
    prefix[5..9].copy_from_slice(&plen.to_be_bytes());
    w.write_all(&prefix)?;
    w.write_all(header)?;
    if !payload.is_empty() {
        w.write_all(payload)?;
    }
    w.flush()
}

fn read_frame(r: &mut impl Read) -> io::Result<Option<(Vec<u8>, Vec<u8>)>> {
    let mut prefix = [0u8; 9];
    match r.read_exact(&mut prefix[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    if prefix[0] != FRAME_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid engine frame magic"));
    }
    r.read_exact(&mut prefix[1..])?;
    let hlen = u32::from_be_bytes(prefix[1..5].try_into().unwrap()) as usize;
    let plen = u32::from_be_bytes(prefix[5..9].try_into().unwrap()) as usize;
    if hlen > MAX_HEADER || plen > MAX_PAYLOAD {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "engine frame exceeds size limit"));
    }
    let mut header = vec![0u8; hlen];
    r.read_exact(&mut header)?;
    let mut payload = vec![0u8; plen];
    if plen > 0 {
        r.read_exact(&mut payload)?;
    }
    Ok(Some((header, payload)))
}

#[derive(Deserialize)]
struct EngineHeader {
    id: Option<u64>,
    head: Option<u16>,
    #[serde(rename = "type")]
    ctype: Option<String>,
    data: Option<bool>,
    end: Option<bool>,
}

#[derive(Serialize)]
struct RequestHeader<'a> {
    id: u64,
    method: &'a str,
    path: &'a str,
}

#[derive(Debug, Clone)]
pub enum Piece {
    Head(u16, String),
    Bytes(Vec<u8>),
    /// False: the answer stopped short, or never came (the engine ended).
    End(bool),
}

#[derive(Debug, Clone, Deserialize)]
pub struct Ready {
    /// True when there is no library yet and the engine runs first-run setup.
    #[serde(default)]
    pub setup: bool,
    pub data: Option<PathBuf>,
    #[serde(default)]
    pub library: PathBuf,
    pub version: Option<String>,
    /// A sentence for the person, when a library switch failed or was undone at this start.
    pub notice: Option<String>,
}

type Waiters = Arc<Mutex<HashMap<u64, chan::Sender<Piece>>>>;

pub struct Engine {
    stdin: Mutex<Option<ChildStdin>>,
    waiters: Waiters,
    next: AtomicU64,
    pub ready: Ready,
    /// Messages the engine sends on its own (not answers): {"restart": folder} when setup has finished, and
    /// {"job": state} whenever a setup job's state changes (setup.rs, `follow`).
    pub notices: chan::Receiver<Value>,
    child: Mutex<Option<Child>>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Close stdin first so the engine leaves on its own, then reap it without hanging forever.
        self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(mut child) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            for _ in 0..50 {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Debug)]
pub struct EngineError(pub String);

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the engine's program files are: LASTBOOK_ENGINE, else beside the installed binary, else this checkout's app/.
pub fn engine_script() -> PathBuf {
    if let Some(p) = std::env::var_os("LASTBOOK_ENGINE") {
        return PathBuf::from(p);
    }
    let installed = PathBuf::from("/usr/lib/lastbook-for-omarchy/app/engine_pipe.py");
    if std::env::current_exe().is_ok_and(|e| e.starts_with("/usr/")) && installed.is_file() {
        return installed;
    }
    // A checkout's own engine, for development builds only: a release build must not carry the build folder's path.
    #[cfg(debug_assertions)]
    {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../app/engine_pipe.py")
    }
    #[cfg(not(debug_assertions))]
    {
        std::env::current_exe()
            .ok()
            .and_then(|e| e.ancestors().nth(4).map(|root| root.join("app/engine_pipe.py")))   // <checkout>/native/target/release/lastbook
            .filter(|p| p.is_file())
            .unwrap_or(installed)
    }
}

/// Python running one of the engine's programs (the file beside engine_pipe.py named `program`).
pub fn python(program: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/python3");
    // -I keeps PYTHON* settings and the user's site-packages out of the packaged engine; a checkout run passes its
    // own PYTHONPATH (LASTBOOK_DEV=1) for dependencies the system lacks.
    if std::env::var_os("LASTBOOK_DEV").is_none() {
        cmd.arg("-I");
    }
    cmd.arg("-B").arg(engine_script().with_file_name(program));
    cmd
}

/// Reads a JSON file of the person's own (saved items); nothing there or unreadable is the default.
pub fn load_json<T: serde::de::DeserializeOwned + Default>(path: &std::path::Path) -> T {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Writes such a file whole or not at all (`write_atomic`), making its folder first. What stopped it is the caller's
/// to show the person: something they saved that is not on the disk must not look saved.
pub fn store_json<T: serde::Serialize + ?Sized>(path: &std::path::Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    write_atomic(path, &serde_json::to_vec(value)?)
}

/// Writes `bytes` to `path` whole or not at all: to a unique file beside it, sent to the disk, then renamed over it.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let written = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);   // nothing half-written is left beside the file
    }
    written
}

impl Engine {
    /// Starts the engine and waits for its ready line (it loads the catalog and opens the indexes first, which takes
    /// from a moment to many seconds). Never called on the main thread: the window is up before the engine is
    /// (main.rs).
    pub fn start(data: Option<&str>) -> Result<Arc<Self>, EngineError> {
        let mut cmd = python("engine_pipe.py");
        if let Some(d) = data {
            cmd.arg("--data").arg(d);
        }
        Self::connect(cmd, &engine_script().display().to_string())
    }

    /// Runs `cmd` as the engine, named `what` in an error, and waits for its ready line.
    fn connect(mut cmd: Command, what: &str) -> Result<Arc<Self>, EngineError> {
        struct ChildGuard(Option<Child>);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                if let Some(mut c) = self.0.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        }
        let child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| EngineError(format!("could not start the engine ({what}): {e}")))?;
        let mut guard = ChildGuard(Some(child));
        let stdin = guard.0.as_mut().unwrap().stdin.take().expect("piped");
        let mut out = BufReader::new(guard.0.as_mut().unwrap().stdout.take().expect("piped"));
        let (first, _) = read_frame(&mut out)
            .map_err(|e| EngineError(format!("the engine did not start: {e}")))?
            .ok_or_else(|| EngineError("the engine did not start".into()))?;
        let head: Value = serde_json::from_slice(&first).map_err(|_| EngineError("the engine did not start".into()))?;
        let ready: Ready = match head.get("ready") {
            Some(r) if !r.is_null() => serde_json::from_value(r.clone()).map_err(|e| EngineError(e.to_string()))?,
            _ => return Err(EngineError(head.get("error").and_then(Value::as_str).unwrap_or("no library").to_owned())),
        };
        let waiters: Waiters = Arc::default();
        let w = waiters.clone();
        let (notice_tx, notices) = chan::unbounded();
        std::thread::Builder::new()
            .name("engine-read".into())
            .spawn(move || {
                while let Ok(Some((header, payload))) = read_frame(&mut out) {
                    let Ok(msg) = serde_json::from_slice::<EngineHeader>(&header) else { continue };
                    let Some(id) = msg.id else {
                        if let Ok(notice) = serde_json::from_slice::<Value>(&header) {
                            let _ = notice_tx.send(notice);
                        }
                        continue;
                    };
                    let piece = if let Some(s) = msg.head {
                        Piece::Head(s, msg.ctype.unwrap_or_default())
                    } else if msg.data == Some(true) {
                        Piece::Bytes(payload)
                    } else if let Some(ok) = msg.end {
                        Piece::End(ok)
                    } else {
                        continue;
                    };
                    let end = matches!(piece, Piece::End(_));
                    let tx = if end { w.lock().unwrap().remove(&id) } else { w.lock().unwrap().get(&id).cloned() };
                    if let Some(tx) = tx {
                        let _ = tx.send(piece);
                    }
                }
                // The engine ended: every request still waiting gets an end, so nothing hangs.
                for (_, tx) in w.lock().unwrap().drain() {
                    let _ = tx.send(Piece::End(false));
                }
            })
            .expect("thread");
        let child = guard.0.take().unwrap();
        Ok(Arc::new(Self { stdin: Mutex::new(Some(stdin)), waiters, next: AtomicU64::new(1), ready, notices, child: Mutex::new(Some(child)) }))
    }

    /// Sends a request; its answer arrives on the returned channel, piece by piece.
    pub fn request(&self, method: &str, path: &str, body: Option<&Value>) -> (u64, chan::Receiver<Piece>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = chan::unbounded();
        self.waiters.lock().unwrap().insert(id, tx);
        let header = serde_json::to_vec(&RequestHeader { id, method, path }).unwrap_or_default();
        let payload = body.map(|b| serde_json::to_vec(b).unwrap_or_default()).unwrap_or_default();
        let wrote = self.stdin.lock().unwrap().as_mut().is_some_and(|s| write_frame(s, &header, &payload).is_ok());
        if !wrote
            && let Some(tx) = self.waiters.lock().unwrap().remove(&id)
        {
            let _ = tx.send(Piece::End(false));
        }
        (id, rx)
    }

    /// Stops request `id`. The engine sends nothing more for it, so its answer ends here.
    pub fn cancel(&self, id: u64) {
        let header = format!("{{\"cancel\":{id}}}");
        if let Some(s) = self.stdin.lock().unwrap().as_mut() {
            let _ = write_frame(s, header.as_bytes(), &[]);
        }
        if let Some(tx) = self.waiters.lock().unwrap().remove(&id) {
            let _ = tx.send(Piece::End(false));
        }
    }

    /// The whole answer to a GET, read as JSON.
    pub async fn get(&self, path: &str) -> Result<Value, EngineError> {
        self.call("GET", path, None).await
    }

    /// The whole answer to a POST of `body`, read as JSON (an error answer's JSON too: setup explains itself in it).
    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, EngineError> {
        self.call("POST", path, Some(body)).await
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, EngineError> {
        let (status, _, text) = self.collect(method, path, body).await;
        match serde_json::from_slice::<Value>(&text) {
            Ok(v) if status == 200 || (method == "POST" && v.get("error").is_some()) => Ok(v),
            Ok(v) => Err(EngineError(
                v.get("error")
                    .map(|e| e.as_str().unwrap_or("error").to_owned())
                    .unwrap_or_else(|| format!("{path}: {status}")),
            )),
            Err(_) if status != 200 => Err(EngineError(format!("{path}: {status}"))),
            Err(e) => Err(EngineError(format!("{path}: {e}"))),
        }
    }

    /// The whole answer to a GET as bytes, with its status and content type (pages and their images, for the web view).
    pub async fn fetch(&self, path: &str) -> (u16, String, Vec<u8>) {
        self.collect("GET", path, None).await
    }

    /// The whole answer to a request: its status, content type and body. An answer that stopped short has status 0,
    /// as one that never came does: a cut page must not be shown as if it were whole.
    async fn collect(&self, method: &str, path: &str, body: Option<&Value>) -> (u16, String, Vec<u8>) {
        let (_, rx) = self.request(method, path, body);
        let (mut status, mut ctype, mut bytes) = (0, String::new(), Vec::new());
        while let Ok(piece) = rx.recv().await {
            match piece {
                Piece::Head(s, t) => (status, ctype) = (s, t),
                Piece::Bytes(b) => {
                    if bytes.is_empty() {
                        bytes = b;
                    } else {
                        bytes.extend_from_slice(&b);
                    }
                }
                Piece::End(ok) => {
                    if !ok {
                        status = 0;
                    }
                    break;
                }
            }
        }
        (status, ctype, bytes)
    }
}

/// Percent-encodes `s` for a URL path segment or query value (RFC 3986 unreserved bytes stay untouched).
pub fn percent_encode(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

/// Decodes `%XX` escapes once, leaving any incomplete or non-hex `%` untouched.
pub fn percent_decode_bytes(bytes: &[u8]) -> Vec<u8> {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Decodes `%XX` escapes once into UTF-8, falling back to `s` if the decoded bytes are not valid UTF-8.
pub fn percent_decode(s: &str) -> String {
    String::from_utf8(percent_decode_bytes(s.as_bytes())).unwrap_or_else(|_| s.to_owned())
}

/// `path?key=value&...`, with every value encoded.
pub fn query(path: &str, params: &[(&str, &str)]) -> String {
    let q: Vec<String> = params.iter().map(|(k, v)| format!("{k}={}", percent_encode(v))).collect();
    if q.is_empty() { path.to_owned() } else { format!("{path}?{}", q.join("&")) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A stand-in engine: a tiny Python script that speaks length-prefixed binary frames on stdin/stdout.
    fn stand_in(script: &str) -> Command {
        let prelude = r#"
import json, struct, sys, time
OUT = sys.stdout.buffer
IN = sys.stdin.buffer
def send(h, p=b''):
    hb = json.dumps(h, separators=(',', ':')).encode('utf-8')
    OUT.write(struct.pack('>BII', 1, len(hb), len(p)) + hb + p)
    OUT.flush()
def recv():
    m = IN.read(1)
    if not m: return None
    hl, pl = struct.unpack('>II', IN.read(8))
    return json.loads(IN.read(hl)), IN.read(pl)
"#;
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.arg("-B").arg("-c").arg(format!("{prelude}\n{script}\nwhile recv() is not None:\n    pass\n"));
        cmd
    }

    #[test]
    fn the_engine_is_connected_once_it_says_it_is_ready() {
        let engine = Engine::connect(stand_in(r#"time.sleep(0.1); send({'ready': {'setup': True, 'version': '9'}})"#), "test").unwrap();
        assert!(engine.ready.setup);
        assert_eq!(engine.ready.version.as_deref(), Some("9"));
    }

    #[test]
    fn what_the_engine_says_unasked_arrives_as_a_notice() {
        let engine = Engine::connect(stand_in(r#"send({'ready': {'setup': True}}); send({'job': 'done'})"#), "test").unwrap();
        assert_eq!(engine.notices.recv_blocking().unwrap(), json!({"job": "done"}));
    }

    #[test]
    fn an_answer_is_put_together_and_one_cut_short_is_no_answer() {
        let engine = Engine::connect(
            stand_in(concat!(
                "send({'ready': {'setup': True}})\n",
                "h1, p1 = recv()\n",
                "send({'id': h1['id'], 'head': 200, 'type': 'text/html'})\n",
                "send({'id': h1['id'], 'data': True}, '<p>é'.encode('utf-8'))\n",
                "send({'id': h1['id'], 'data': True}, b'!\\x00\\xff')\n",
                "send({'id': h1['id'], 'end': True})\n",
                "h2, p2 = recv()\n",
                "send({'id': h2['id'], 'head': 200, 'type': 'text/html'})\n",
                "send({'id': h2['id'], 'data': True}, b'!')\n",
                "send({'id': h2['id'], 'end': False})\n",
                "h3, p3 = recv()\n",
                "send({'id': h3['id'], 'head': 200, 'type': 'application/json'})\n",
                "send({'id': h3['id'], 'data': True}, p3)\n",
                "send({'id': h3['id'], 'end': True})\n",
            )),
            "test",
        )
        .unwrap();
        let ctx = gtk::glib::MainContext::new();
        let mut expected = "<p>é!".as_bytes().to_vec();
        expected.extend_from_slice(&[0x00, 0xff]);
        assert_eq!(ctx.block_on(engine.fetch("/pages/a.html")), (200, "text/html".to_owned(), expected));
        assert_eq!(ctx.block_on(engine.fetch("/pages/b.html")).0, 0, "a page that stopped short is not shown as whole");
        assert_eq!(ctx.block_on(engine.post("/api/echo", &json!({"k": "v"}))).unwrap(), json!({"k": "v"}));
    }

    #[test]
    fn an_engine_that_cannot_open_the_library_says_why() {
        let Err(e) = Engine::connect(stand_in(r#"send({'error': 'The library is on a disk that is not here.'})"#), "test") else {
            panic!("connected to an engine that had no library");
        };
        assert_eq!(e.to_string(), "The library is on a disk that is not here.");
    }

    #[test]
    fn binary_frame_round_trip_and_invalid_magic_rejected() {
        let mut wire = Vec::new();
        write_frame(&mut wire, br#"{"id":7,"data":true}"#, &[0, 1, 2, 254, 255]).unwrap();
        let mut cursor = io::Cursor::new(&wire);
        let (h, p) = read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(h, br#"{"id":7,"data":true}"#);
        assert_eq!(p, vec![0, 1, 2, 254, 255]);
        assert!(read_frame(&mut cursor).unwrap().is_none());
        let mut bad = io::Cursor::new(b"{not-binary}\n");
        assert!(read_frame(&mut bad).is_err());
    }

    #[test]
    fn an_engine_that_ends_before_it_is_ready_is_an_error() {
        assert!(Engine::connect(Command::new("true"), "test").is_err());
        let Err(e) = Engine::connect(Command::new("/nonexistent/lastbook-engine"), "the stand-in") else {
            panic!("started a program that is not there");
        };
        assert!(e.to_string().contains("the stand-in"), "{e}");
    }

    #[test]
    fn percent_encoding_round_trips_and_leaves_invalid_escapes() {
        assert_eq!(percent_encode("a-z_0.9~"), "a-z_0.9~");
        assert_eq!(percent_encode("boil water/100% + é"), "boil%20water%2F100%25%20%2B%20%C3%A9");
        assert_eq!(percent_decode(&percent_encode("boil water/100% + é")), "boil water/100% + é");
        assert_eq!(percent_decode("bad%2g%2"), "bad%2g%2");
        assert_eq!(percent_decode("%ff"), "%ff");
        assert_eq!(percent_decode_bytes(b"/%61pi/%ff"), b"/api/\xff");
    }

    #[test]
    fn a_saved_file_is_written_whole_and_a_failure_is_told() {
        let dir = std::env::temp_dir().join(format!("lastbook-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("deeper").join("saved.json");
        store_json(&file, &vec!["a", "b"]).unwrap();
        assert_eq!(load_json::<Vec<String>>(&file), ["a", "b"]);
        store_json(&file, &vec!["c"]).unwrap();
        assert_eq!(load_json::<Vec<String>>(&file), ["c"]);
        let names: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, [std::ffi::OsStr::new("saved.json")], "no temporary file is left beside it");
        // A folder that cannot be made (a file is in its way): the error comes back, and nothing is written.
        let blocked = file.join("under-a-file").join("saved.json");
        assert!(store_json(&blocked, &vec!["d"]).is_err());
        assert_eq!(load_json::<Vec<String>>(&file), ["c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
