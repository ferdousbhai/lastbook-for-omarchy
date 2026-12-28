"""No-port transport between the app's window and the engine. Nothing in here opens a socket.

A request from the window runs the engine's request Handler directly on a worker thread, over in-memory streams
with no fake HTTP/1.1 serialization or parsing. engine_pipe.py (the native window's engine process) calls
start(...), which feeds a Sink piece by piece. The Sink's write to the window's pipe blocks while the window is
behind, and that is all that holds an answer back.

What holds:
  - Lanes. The app's own small requests, page renders and large files each have their own workers, so a flood of one
    never takes a worker from another. A lane starts a worker whenever a request finds every one busy, up to its most,
    and keeps it (the engine keeps database connections per thread): the small lane's most is high, because a slow
    answer mostly sleeps and must not hold up a quick one behind it.
  - The flood gate. An answer over BIG_BODY is refused before any of it moves: the window holds a whole answer in memory.
  - No PDF ever reaches the web view. A PDF can carry scripts and the system's viewers run them, so what arrives is a page of images PDFium has drawn (_answer_pdf).
"""
import hashlib
import html
import io
import os
import re
import threading
import traceback
import urllib.parse
from collections import deque

MiB = 1024 * 1024
CHUNK = MiB                         # largest piece handed to a stream Sink
VIDEO_PIECE = 8 * MiB               # all of a video an answer holds: its start. A memory guard for a page that names one; the window plays the library's videos from disk.
BIG_BODY = 64 * MiB                 # the largest answer handed over whole. The largest real saved page is 44 MB.
MAX_POST = 256 * 1024               # setup POSTs; /api/chat uses BIG_BODY so long threads do not hit 413

LANES = {           # name: most workers
    'small': 48,    # /api/
    'render': 2,    # PDF page images: PDFium runs one at a time anyway, so more would only sit waiting
    'chat': 8,      # long-lived SSE streams: must not hold a small worker for the length of an answer
    'large': 6,     # video, PDF, saved pages, encyclopedia entries
}

FILE_PREFIXES = ('/documents/', '/pages/', '/videos/', '/videos-external/', '/transcripts/', '/metadata/videos/', '/courses/', '/collections/', '/assets/')
VIDEO_SUFFIXES = ('.mp4', '.webm', '.mkv')
PDF_PAGE = re.compile(r'[?&]pdf-page=(\d+)(?:&|$)')
PDF_WIDTH = 1400                    # the longer side of a drawn page
PDF_MAX_PAGES = 20000               # the most one viewer page lists
PDF_SIZES_KEPT = 16
PDF_NOTICE = b'This PDF could not be shown here.'
BAD_TARGET = re.compile(r'[\x00-\x20\x7f]')
TOO_LARGE = b'This file is too large to show here.'
GONE = (BrokenPipeError, ConnectionResetError, ConnectionAbortedError)


class Sink:
    """What the caller implements (engine_pipe.PipeSink). All three run on a worker thread, in order, for one request."""

    def head(self, status, reason, headers):
        """headers: a list of (name, value)."""

    def data(self, chunk):
        """chunk: bytes, at most CHUNK. Taking as long as the window needs is how a fast answer is slowed to its pace."""

    def finish(self, ok):
        """The last call. ok False: the answer stopped short."""


class _Lane:
    def __init__(self, most):
        self.most, self.threads, self.active = most, 0, 0
        self.waiting = deque()
        self.cond = threading.Condition()

    def submit(self, ex):
        with self.cond:
            self.waiting.append(ex)
            if self.threads < self.most and self.threads < self.active + len(self.waiting):
                self.threads += 1
                threading.Thread(target=self._work, daemon=True, name='lane').start()
            self.cond.notify()

    def _work(self):
        while True:
            with self.cond:
                while not self.waiting:
                    self.cond.wait()
                ex = self.waiting.popleft()
                self.active += 1
            try:
                ex.run()
            except Exception:
                traceback.print_exc()
            finally:
                with self.cond:
                    self.active -= 1


class _Headers:
    """Minimal case-insensitive request header mapping without email/HTTP parsing overhead."""
    __slots__ = ('_items', '_lower')

    def __init__(self, items):
        self._items = list(items)
        self._lower = {k.lower(): v for k, v in self._items}

    def get(self, name, default=None):
        return self._lower.get(name.lower(), default)

    def __getitem__(self, name):
        return self._lower[name.lower()]

    def __contains__(self, name):
        return name.lower() in self._lower

    def items(self):
        return list(self._items)

    def keys(self):
        return [k for k, _ in self._items]

    def values(self):
        return [v for _, v in self._items]

    def __iter__(self):
        return iter(self.keys())


class _Conn:
    """Minimal connection handle carrying the active Exchange (used by server.py for cancel hooks)."""
    __slots__ = ('ex',)

    def __init__(self, ex):
        self.ex = ex


class _DirectWFile:
    """Response body writer wired straight to Exchange._body with zero HTTP framing."""
    __slots__ = ('ex',)

    def __init__(self, ex):
        self.ex = ex

    def write(self, b):
        if isinstance(b, memoryview):
            b = b.tobytes()
        elif isinstance(b, bytearray):
            b = bytes(b)
        self.ex._body(b)
        return len(b)

    def flush(self):
        pass


def _make_handler(base):
    class BridgeHandler(base):
        def send_response(self, code, message=None):
            ex = self.connection.ex
            if message is None:
                message = self.responses.get(code, ('',))[0]
            ex.set_status(code, message)

        def send_header(self, keyword, value):
            self.connection.ex.add_header(keyword, str(value))

        def end_headers(self):
            self.connection.ex.commit_head()

        def send_error(self, code, message=None, explain=None):
            ex = self.connection.ex
            if ex.head_done:
                return
            if message is None:
                message = self.responses.get(code, ('',))[0]
            body = f'{code} {message}\n'.encode('utf-8', 'replace')
            ex.set_status(code, message)
            ex.add_header('Content-Type', 'text/plain; charset=utf-8')
            ex.add_header('Content-Length', str(len(body)))
            ex.commit_head()
            ex._body(body)

        def copyfile(self, source, outputfile):
            self.connection.ex.file_body(source)

        def send_head(self):
            self.connection.ex.local = self.translate_path(self.path)
            return super().send_head()

    return BridgeHandler


class Exchange:
    """One request. `stopped` is safe to read from any thread; cancel() may be called from any thread."""

    def __init__(self, bridge, method, target, req_headers, body, sink, lane=None):
        self.b, self.method, self.target, self.req_headers, self.body, self.sink, self.lane = (
            bridge, method, target, req_headers, body, sink, lane
        )
        self.path = urllib.parse.unquote(target.split('?', 1)[0])
        self.stopped = False
        self._cancel_lock = threading.Lock()
        self._cancel_cbs = []
        self.head_done = False
        self.status = None
        self.reason = ''
        self.headers = []
        self.announced = None    # Content-Length, when the engine gave one
        self.sent = 0
        self.local = None        # the file the engine is answering from, once it has found one
        self.swallow = False     # the engine's body is not wanted: a refusal or a redirect replaced it
        self.cut = False         # stopped here: a body that never said how long it was grew past the limit

    def run(self):
        try:
            h = self.b.Handler.__new__(self.b.Handler)
            root_fn = getattr(self.b.Handler, '_root_dir', None)
            if root_fn is not None:
                h.directory = root_fn()
            h.connection = _Conn(self)
            h.client_address = ('127.0.0.1', 0)
            h.server = None
            h.command = self.method
            h.path = self.target
            h.request_version = 'HTTP/1.1'
            h.headers = _Headers(self.req_headers)
            h.rfile = io.BytesIO(self.body)
            h.wfile = _DirectWFile(self)
            if self.method == 'GET':
                h.do_GET()
            elif self.method == 'POST':
                h.do_POST()
        except GONE:
            pass
        except Exception:
            traceback.print_exc()
        if not self.head_done:
            self.status, self.reason = 502, 'No Answer'
            self.headers = [('Content-Length', '0')]
            self.head_done = True
            self.announced = 0
            self._send_head()
        short = self.announced is not None and not self.swallow and self.sent < self.announced and self.status not in (204, 304)
        self.sink.finish(not (short or self.cut))

    def on_cancel(self, fn):
        """Register `fn()` to run immediately when cancel() is called (or at once if already stopped). Returns an unregister callable."""
        fire_now = False
        with self._cancel_lock:
            if self.stopped:
                fire_now = True
            else:
                self._cancel_cbs.append(fn)
        if fire_now:
            try:
                fn()
            except Exception:
                pass
            return lambda: None

        def unregister():
            with self._cancel_lock:
                try:
                    self._cancel_cbs.remove(fn)
                except ValueError:
                    pass
        return unregister

    def cancel(self):
        with self._cancel_lock:
            self.stopped = True
            cbs, self._cancel_cbs = self._cancel_cbs, []
        for fn in cbs:
            try:
                fn()
            except Exception:
                pass

    def set_status(self, code, reason):
        if self.stopped:
            raise BrokenPipeError
        if not self.head_done:
            self.status = int(code)
            self.reason = reason or ''
            self.headers = []

    def add_header(self, name, value):
        if self.stopped:
            raise BrokenPipeError
        if not self.head_done:
            self.headers.append((name, value))

    def commit_head(self):
        if self.stopped:
            raise BrokenPipeError
        if self.head_done:
            return
        self.head_done = True
        self._on_head()

    def _header(self, name):
        return next((v for k, v in self.headers if k.lower() == name), None)

    def _replace(self, status, reason, ctype, body):
        """This answer instead of the engine's, whose body is no longer wanted."""
        self.status, self.reason, self.swallow, self.announced = status, reason, True, len(body)
        self.headers = [('Content-Type', ctype), ('Content-Length', str(len(body)))]
        self._send_head()
        self._send(body)

    def _answer_pdf(self):
        """The file itself is never handed over, whoever asks: not to a frame, an object or a fetch. A library address with ?pdf-page=N is one page as a picture.
        Without it, it is a page holding them all. PDFium as packaged has no script engine, and the engine draws pages with it already.
        The engine has already judged the address, so everything it refuses stays refused."""
        path = self.path
        if self.local and path.startswith(FILE_PREFIXES) and os.path.isfile(self.local):
            try:
                m = PDF_PAGE.search(self.target)
                if m:
                    return self._replace(200, 'OK', 'image/png', self.b.pdf_page(path, self.local, int(m.group(1))))
                return self._replace(200, 'OK', 'text/html; charset=utf-8', self.b.pdf_viewer(path, self.local))
            except GONE:
                raise
            except Exception as e:     # a damaged or locked PDF
                print('PDF not shown:', type(e).__name__, flush=True)
        self._replace(404, 'Not Found', 'text/html; charset=utf-8', PDF_NOTICE)

    def _on_head(self):
        """The Handler's headers are in and no body has moved. Everything that can change the answer happens here."""
        if self.status in (200, 206) and 'pdf' in (self._header('content-type') or '').lower():
            self._answer_pdf()
            raise BrokenPipeError   # stops the Handler before it sends any of the file
        length = self._header('content-length')
        self.announced = int(length) if length and length.isascii() and length.isdigit() else None
        refusal = self._flood_gate()
        if refusal:
            self._replace(*refusal, 'text/html; charset=utf-8', TOO_LARGE)   # as plain text, a frame showed it blank
            raise BrokenPipeError   # stops the Handler before it reads the file
        if 300 <= self.status < 400 and self._header('location'):
            # No public URI scheme call follows a redirect, so hand the frame a page that moves itself. It holds only the engine's address, escaped.
            body = f'<!doctype html><meta http-equiv="refresh" content="0;url={html.escape(self._header("location"), quote=True)}">'.encode()
            return self._replace(200, 'OK', 'text/html; charset=utf-8', body)
        self._send_head()

    def _flood_gate(self):
        if self.method == 'GET' and self.status in (200, 206) and self.announced is not None and self.announced > BIG_BODY:
            return 403, 'Not For This Page'
        return None

    def file_body(self, source):
        """The Handler offers a whole open file."""
        if self.swallow:
            return
        while b := source.read(CHUNK):
            self._body(b)

    def _body(self, b):
        if self.stopped:
            raise BrokenPipeError
        if self.swallow or not b:
            return
        self.sent += len(b)
        unknown_limit = None if self.lane is self.b.lanes['chat'] else BIG_BODY
        if self.announced is None and unknown_limit and self.sent > unknown_limit:   # a body that never said how long it was
            self.cut = True
            raise BrokenPipeError
        self._send(b)

    def _send_head(self):
        self.sink.head(self.status, self.reason, list(self.headers))

    def _send(self, b):
        for i in range(0, len(b), CHUNK):
            self.sink.data(b[i:i + CHUNK])


class Bridge:
    def __init__(self, server_module):
        """server_module: the imported engine, after server.init()."""
        self.server = server_module
        self.Handler = _make_handler(server_module.Handler)
        self.lanes = {n: _Lane(most) for n, most in LANES.items()}
        self.pdf_sizes = {}
        self.pdf_lock = threading.Lock()

    # ---- requests
    def start(self, method, path, body, sink):
        """Runs sink's calls on a worker, or here and now for a refusal.
        path: as the window sent it, query included. body: bytes or None."""
        refused, prepared = self._prepare(method, path, body)
        if refused:
            status, reason, hs, text = refused
            sink.head(status, reason, hs)
            sink.data(text)
            sink.finish(True)
            return None
        target, req_headers, req_body, lane = prepared
        ex = Exchange(self, method, target, req_headers, req_body, sink, lane=lane)
        lane.submit(ex)
        return ex

    # ---- PDFs, as pictures
    def pdf_page(self, path, real, n):
        rel = urllib.parse.unquote(path).lstrip('/')
        rec = self.server.catalog()['by_path'].get(rel)
        if not rec or rec.get('kind') != 'pdf':     # a file a course page links to, with no entry of its own
            rec = {'id': 'file-' + hashlib.sha256(path.encode()).hexdigest()[:32], 'path': rel}
        return self.server.render_page(rec, n, PDF_WIDTH)

    def _pdf_page_sizes(self, real):
        st = os.stat(real)
        key = (real, st.st_mtime_ns, st.st_size)
        with self.pdf_lock:
            sizes = self.pdf_sizes.get(key)
        if sizes is None:
            import pypdfium2
            with self.server._pdf_lock:
                pdf = pypdfium2.PdfDocument(real)
                try:
                    sizes = [pdf.get_page_size(i) for i in range(min(len(pdf), PDF_MAX_PAGES))]
                finally:
                    pdf.close()
            with self.pdf_lock:
                while len(self.pdf_sizes) >= PDF_SIZES_KEPT:
                    self.pdf_sizes.pop(next(iter(self.pdf_sizes)))
                self.pdf_sizes[key] = sizes
        return sizes

    def pdf_viewer(self, path, real):
        """A page this program writes, with no script in it. Each picture loads when it comes near the view; the ids are what #page=N looks for."""
        rec = self.server.catalog()['by_path'].get(path.lstrip('/')) or {}
        title = html.escape(str(rec.get('title') or os.path.basename(real)))
        rows = [f'<div class="p" id="page={i}"><img loading="lazy" decoding="async" alt="Page {i}" width="{max(round(w), 1)}" height="{max(round(h), 1)}" src="?pdf-page={i}"></div>'
                for i, (w, h) in enumerate(self._pdf_page_sizes(real), 1)]
        return ('<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>' + title + '</title><style>'
                'html{background:#525659}body{margin:0;padding:8px}'
                '.p{max-width:1000px;margin:0 auto 8px}'
                '.p img{display:block;width:100%;height:auto;background:#fff}'
                '</style></head><body>' + ''.join(rows) + '</body></html>').encode()

    # ---- inside
    def _prepare(self, method, path, body):
        """Validates the request and builds minimal headers/body directly without HTTP/1.1 framing."""
        target = re.sub(r'[\x80-\U0010ffff]', lambda m: urllib.parse.quote(m.group()), str(path).split('#', 1)[0])
        if not target.startswith('/') or target.startswith('//') or BAD_TARGET.search(target):
            return _plain(400, 'Bad Request', b'refused'), None
        if method not in ('GET', 'POST'):
            return _plain(405, 'Method Not Allowed', b'refused'), None
        clean_path = target.split('?', 1)[0]
        post_limit = BIG_BODY if clean_path == '/api/chat' else MAX_POST
        if method == 'POST' and body is not None and len(body) > post_limit:
            return _plain(413, 'Too Large', b'refused'), None
        req_headers = [('Host', 'localhost'), ('Connection', 'close')]
        real = urllib.parse.unquote(clean_path).lower()
        if method == 'GET' and real.endswith(VIDEO_SUFFIXES) and real.startswith(FILE_PREFIXES):
            req_headers.append(('Range', f'bytes=0-{VIDEO_PIECE - 1}'))   # the pipe carries no Range, so the engine is asked for a video's first piece and no more
        req_body = b''
        if method == 'POST':
            req_body = body or b''
            req_headers.append(('Content-Length', str(len(req_body))))
        return None, (target, req_headers, req_body, self.lanes[_lane_for(method, clean_path, target)])


def _plain(status, reason, text):
    return status, reason, [('Content-Type', 'text/plain'), ('Content-Length', str(len(text)))], text


def _lane_for(method, path, target=''):
    if method == 'POST' and path == '/api/chat':
        return 'chat'
    if PDF_PAGE.search(target):
        return 'render'
    if path.startswith('/api/') or path == '/reader.css':
        return 'small'
    return 'large'
