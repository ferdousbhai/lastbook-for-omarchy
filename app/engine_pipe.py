"""The engine for the native app: length-prefixed binary frames on stdin/stdout, no port, no socket.

Wire format (both directions):
  [magic: 1 byte = 0x01][header_len: u32 BE][payload_len: u32 BE][header_json][raw_payload]

The native window (native/, Rust and GTK 4) starts this as a child process and sends request frames:
  header:  {"id": 7, "method": "GET", "path": "/api/find?q=water"}   payload: b""
  header:  {"id": 8, "method": "POST", "path": "/api/setup/start"}   payload: raw JSON body bytes
  header:  {"cancel": 8}                                             payload: b""

Each answer comes back as frames carrying the same id: one head, any number of raw data frames, one end:
  header:  {"id": 7, "head": 200, "type": "application/json"}        payload: b""
  header:  {"id": 7, "data": true}                                   payload: raw body bytes (zero Base64)
  header:  {"id": 7, "end": true}                                    payload: b""

Frames with no id are unsolicited notices: {"ready": {...}}, {"error": "..."}, {"restart": folder}, {"job": state}.
Requests run through app/bridge.py's Bridge (lanes, limits and direct Handler dispatch): this process and the window
are one program, split so the engine can stay in Python. It leaves when its standard input closes.
"""
import json
import os
import struct
import sys
import threading
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE), str(HERE.parent)]
if (HERE.parent / 'lib').is_dir():   # the installed package: its lib/ before the system (engine/paths.py INSTALLED)
    sys.path.insert(2, str(HERE.parent / 'lib'))

FRAME_MAGIC = 0x01
_FRAME_HDR = struct.Struct('>BII')
MAX_HEADER = 1024 * 1024
MAX_PAYLOAD = 65 * 1024 * 1024

OUT = sys.stdout.buffer
sys.stdout = sys.stderr          # anything the engine prints goes to the log, never into the protocol
_out_lock = threading.Lock()
_open = threading.Condition()
_running = 0     # requests still being answered. Under _open.
_active = {}     # rid -> bridge.Exchange for in-flight requests (cancel support). Under _open.


def encode_frame(obj, payload=b''):
    header = json.dumps(obj, ensure_ascii=False, separators=(',', ':')).encode('utf-8')
    if isinstance(payload, memoryview):
        payload = payload.tobytes()
    return _FRAME_HDR.pack(FRAME_MAGIC, len(header), len(payload)), header, payload


def write_frame(stream, obj, payload=b''):
    prefix, header, payload = encode_frame(obj, payload)
    stream.write(prefix)
    stream.write(header)
    if payload:
        stream.write(payload)
    stream.flush()


def _read_exact(stream, n):
    if n == 0:
        return b''
    buf = bytearray()
    while len(buf) < n:
        chunk = stream.read(n - len(buf))
        if not chunk:
            return None
        buf += chunk
    return bytes(buf)


def read_frame(stream):
    """Reads one length-prefixed binary frame from `stream`.
    Returns (header_bytes, payload_bytes), or None on EOF. Stray non-frame lines return (b'', b'')."""
    magic = stream.read(1)
    if not magic:
        return None
    if magic[0] != FRAME_MAGIC:
        stream.readline()
        return b'', b''
    meta = _read_exact(stream, 8)
    if meta is None:
        return None
    hlen, plen = struct.unpack('>II', meta)
    if hlen > MAX_HEADER or plen > MAX_PAYLOAD:
        # Drain up to limit? Out-of-range lengths mean stream corruption; abort reading cleanly.
        return None
    header = _read_exact(stream, hlen)
    if header is None:
        return None
    payload = _read_exact(stream, plen)
    if payload is None:
        return None
    return header, payload


def send(obj, payload=b''):
    prefix, header, payload = encode_frame(obj, payload)
    with _out_lock:
        OUT.write(prefix)
        OUT.write(header)
        if payload:
            OUT.write(payload)
        OUT.flush()


class PipeSink:
    """A bridge Sink that forwards an answer to the window as raw binary frames."""

    def __init__(self, rid):
        global _running
        self.rid = rid
        self.done = False
        with _open:
            _running += 1

    def head(self, status, reason, headers):
        ctype = next((v for k, v in headers if k.lower() == 'content-type'), '')
        send({'id': self.rid, 'head': status, 'type': ctype})

    def data(self, chunk):
        if chunk:
            send({'id': self.rid, 'data': True}, chunk)

    def finish(self, ok):
        global _running
        try:
            send({'id': self.rid, 'end': bool(ok)})
        finally:     # also when the window has gone and the pipe is closed: the request is over, and main() is waiting to leave
            with _open:
                self.done = True
                _active.pop(self.rid, None)
                _running -= 1
                _open.notify_all()


def answer(bridge, header_bytes, payload=b''):
    """One frame from the window: a request handed to the bridge, or {"cancel": id} to stop an active request.
    A frame that is not valid (not JSON, not an object, no id that can be answered) is passed over."""
    if not header_bytes:
        return
    try:
        req = json.loads(header_bytes)
    except ValueError:      # UnicodeDecodeError too: the header's bytes are not UTF-8
        return
    if not isinstance(req, dict):
        return
    if 'cancel' in req and 'id' not in req:
        cid = req.get('cancel')
        if isinstance(cid, (int, str)) and not isinstance(cid, bool):
            with _open:
                ex = _active.get(cid)
            if ex is not None:
                ex.cancel()
        return
    rid = req.get('id')
    if not isinstance(rid, (int, str)) or isinstance(rid, bool):
        return
    method = req.get('method', 'GET')
    path = req.get('path', '/')
    if payload:
        body = payload
    elif 'body' in req and req['body'] is not None:
        body = json.dumps(req['body']).encode('utf-8')
    else:
        body = b'' if method == 'POST' else None
    sink = PipeSink(rid)
    ex = bridge.start(method, path, body, sink)
    if ex is not None:
        with _open:
            if not sink.done:
                _active[rid] = ex


def open_library(setup_api, settings_dir, note):
    """The engine, on the library LASTBOOK_DATA names. If it does not open and a switch has just put it there (note), the
    old library is put back, once, and opened instead; note['error'] then says so. Any other failure is raised as it is."""
    import server
    from engine.setup import install
    try:     # upstream's US-only map data, which nothing reads: gone from a library an earlier version unpacked
        install.drop_upstream_maps(os.environ['LASTBOOK_DATA'])
    except Exception as e:
        print('setup: upstream map data not removed:', e, flush=True)
    try:
        server.init()
    except Exception:
        said = setup_api.rolled_back(settings_dir) if note else None
        if not said:
            raise
        import traceback
        traceback.print_exc()
        print('setup:', said, flush=True)
        install.rolled_back_note(note, said)
        server.init()
    return server


def failed_start(note, e):
    """What the window says when the library does not open: with what setup did at this start (a switch undone), which
    would otherwise never be told, since the notice rides on the ready frame that is then never sent."""
    said = f'The engine could not open the library ({type(e).__name__}: {str(e)[:300]}).'
    return f'{note["error"]} {said}' if note and note.get('error') else said


def options(app_main):
    """Setup's hooks for this window: a finished setup asks the window to restart on the new library (it starts this
    engine again), and each change of a job's state is told, so the window reads the job then and not on a timer (it
    still reads progress on one, while someone is looking: bytes arriving are not events)."""
    def finished(folder):
        app_main.remember(Path(folder))
        send({'restart': str(folder)})

    def job_changed(state):
        try:
            send({'job': state})
        except (OSError, ValueError):     # the window has gone and the pipe with it: the job carries on
            pass
    return dict(app_main.setup_options(), on_finish=finished, on_job=job_changed)


def main():
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument('--data', help='the data folder holding library-data/ (else LASTBOOK_DATA, else the library opened last)')
    a = ap.parse_args()
    import main as app_main
    import bridge as B
    from engine.setup import api as setup_api
    # A switch setup staged (a new library, an upgrade, a map) is made now, before anything is open. A folder named outright
    # (--data, LASTBOOK_DATA) is opened as it is: only its own staged switch is made.
    given = a.data or os.environ.get('LASTBOOK_DATA')
    lib, note = setup_api.startup(app_main.app_folders()[0], only=Path(given) if given else None)
    if lib and not given:
        app_main.remember(lib)
    data = app_main.data_folder(a.data)
    found = app_main.check(data)[0] if data is not None else None
    if found is None:
        # No library yet: first-run setup. Nothing here reaches the network until the person starts a download.
        work = app_main.app_folders()[1] / 'Setup'
        app_main.open_log(work)
        setup_api.configure(mode='first-run', **options(app_main))
        bridge = B.Bridge(setup_api.SetupServer)
        ready = {'setup': True, 'data': None, 'library': '', 'version': app_main.version()}
        if not given and (chosen := app_main.remembered()):
            ready['notice'] = app_main.away(chosen)
        send({'ready': ready})
    else:
        data = found
        os.environ['LASTBOOK_DATA'] = str(data)
        app_main.open_log(data)     # the installed app's output goes to the log from here; the protocol stays on OUT
        try:
            server = open_library(setup_api, app_main.app_folders()[0], note)
        except Exception as e:
            send({'error': failed_start(note, e)})      # the window shows it in place of the library
            raise
        if not given or note:   # the library opened: delete the old library an upgrade moved aside
            setup_api.opened(app_main.app_folders()[0], data, note)
        if not given:           # the person's own library (not one named for this run): its short, stable path
            app_main.link_library(data)
        import retrieval
        retrieval.kick(default_library=not given)   # the background indexer, if documents wait and Recall is there; never raises
        setup_api.configure(mode='manage', current=data, **options(app_main))
        bridge = B.Bridge(server)
        ready = {'setup': False, 'data': str(data), 'library': str(server.LIB), 'version': app_main.version()}
        if note and note.get('error'):
            ready['notice'] = note['error']     # a switch that failed or was undone at this start, in a sentence
        send({'ready': ready})
    stdin = sys.stdin.buffer
    while (frame := read_frame(stdin)) is not None:
        header, payload = frame
        if header:
            answer(bridge, header, payload)
    with _open:   # the window has gone: finish what it asked for, then leave
        _open.wait_for(lambda: not _running, timeout=30)
    return 0


if __name__ == '__main__':
    sys.exit(main())
