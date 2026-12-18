"""What the QA scripts' stand-in engines (<script>.engine/engine_pipe.py, see native/dev/qa.sh) share: the engine's
side of the pipe (docs/ENGINE.md), and the real engine run with some of its answers made up.

Never packaged."""
import json
import os
import runpy
import struct
import sys
import threading
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
_lock = threading.Lock()
_FRAME_HDR = struct.Struct('>BII')


def send(obj, payload=b''):
    """One binary frame to the window; a timer's thread may send one too."""
    header = json.dumps(obj, ensure_ascii=False, separators=(',', ':')).encode('utf-8')
    with _lock:
        sys.stdout.buffer.write(_FRAME_HDR.pack(1, len(header), len(payload)))
        sys.stdout.buffer.write(header)
        if payload:
            sys.stdout.buffer.write(payload)
        sys.stdout.buffer.flush()


def answer(rid, body, status=200):
    send({'id': rid, 'head': status, 'type': 'application/json'})
    send({'id': rid, 'data': True}, json.dumps(body, ensure_ascii=False, separators=(',', ':')).encode('utf-8'))
    send({'id': rid, 'end': True})


def data():
    """The library folder the window opens (--data)."""
    return sys.argv[sys.argv.index('--data') + 1]


def _read_exact(stream, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = stream.read(n - len(buf))
        if not chunk:
            return None
        buf += chunk
    return bytes(buf)


def requests():
    """Each request the window sends, but the cancels of one."""
    stream = sys.stdin.buffer
    while True:
        magic = stream.read(1)
        if not magic:
            return
        if magic[0] != 1:
            stream.readline()
            continue
        meta = _read_exact(stream, 8)
        if meta is None:
            return
        hlen, plen = struct.unpack('>II', meta)
        header = _read_exact(stream, hlen)
        payload = _read_exact(stream, plen) if plen else b''
        if header is None or payload is None:
            return
        req = json.loads(header)
        if payload:
            req['body'] = json.loads(payload)
        if 'cancel' not in req:
            yield req


def fail_but(path, body):
    """Starts over the library, then answers every request with an error, except `path`, answered with `body` from the
    second time it is asked (so Try again is seen to ask again)."""
    send({'ready': {'setup': False, 'data': data(), 'library': data() + '/library-data', 'version': 'stand-in'}})
    asked = set()
    for req in requests():
        if req['path'] == path and path in asked:
            answer(req['id'], body)
        else:
            answer(req['id'], {'error': 'The stand-in engine could not answer.'}, 500)
        asked.add(req['path'])


def made_up_download(api):
    """Setup's start, for the real engine's routes: a job for the region asked for that is at once downloading, and
    paused when asked, with nothing fetched."""
    job = {}

    def become(s, state):
        job['state'] = job['items'][0]['state'] = state
        if s.on_job:
            s.on_job(state)
        return job

    def start(s, body):
        rid = body['regions'][0]
        job.update(id='made-up', error=None, folder=os.environ['LASTBOOK_DATA'], items=[{
            'id': rid, 'kind': 'osm', 'title': f'{rid.title()} streets', 'source': 'download', 'bytes_done': 40_000_000,
            'bytes_total': 120_000_000, 'rate_bps': 2_000_000, 'eta_s': 40, 'error': None}])
        return become(s, 'downloading')
    api.ROUTES.update({('POST', 'start'): start, ('GET', 'job'): lambda s, b: job or None,
                       ('POST', 'pause'): lambda s, b: become(s, 'paused')})


def use_real_engine(*more):
    """Makes the real engine's modules importable over the library, before any of them is imported: they are then
    changed, and the engine run (`run_real_engine`). `more`: other folders to import from."""
    sys.path[:0] = [str(REPO / 'app'), str(REPO), *map(str, more)]
    os.environ['LASTBOOK_DATA'] = data()   # engine/paths.py reads it when first imported


def run_real_engine():
    sys.argv[0] = str(REPO / 'app' / 'engine_pipe.py')
    runpy.run_path(sys.argv[0], run_name='__main__')
