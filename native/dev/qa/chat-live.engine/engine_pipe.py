"""Stand-in engine for chat-live.jsonl: runs the real engine backed by an in-process mock OpenAI server."""
import http.server
import json
import os
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import standin  # noqa: E402


class _MockHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.rstrip('/') == '/v1/models':
            body = json.dumps({'object': 'list', 'data': [{'id': 'inkling-2-mini-mock'}]}).encode('utf-8')
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.send_header('Content-Length', str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        self.send_response(404)
        self.end_headers()

    def do_POST(self):
        n = int(self.headers.get('Content-Length') or 0)
        _ = self.rfile.read(n)
        self.send_response(200)
        self.send_header('Content-Type', 'text/event-stream')
        self.end_headers()
        pieces = [
            {'choices': [{'delta': {'reasoning_content': 'checking water page'}}]},
            {'choices': [{'delta': {'content': '### Boil water\n1. Filter cloudy water through a clean cloth [S2].\n2. **Boil for one minute** to kill germs [S2].'}}]},
        ]
        for chunk in pieces:
            self.wfile.write(b'data: ' + json.dumps(chunk).encode('utf-8') + b'\n\n')
            self.wfile.flush()
        self.wfile.write(b'data: [DONE]\n\n')
        self.wfile.flush()

    def log_message(self, *args):
        pass


_srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), _MockHandler)
threading.Thread(target=_srv.serve_forever, daemon=True).start()
os.environ['LASTBOOK_LLM_URL'] = f'http://127.0.0.1:{_srv.server_address[1]}/v1'

standin.use_real_engine()
standin.run_real_engine()
