#!/usr/bin/env python3
"""Offline local assistant tests (assistant.py, /api/assistant/status, POST /api/chat, `lastbook ask`).

All tests run against an in-process mock OpenAI-compatible HTTP server on 127.0.0.1:0 — zero real model calls,
zero external network, isolated from any live llama-server on 9931 or 8080.

  PYTHONPATH=$(bin/test-deps) python3 -B -m unittest app.tests.test_assistant [-v]
"""
import http.server
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(ROOT), str(ROOT / 'app'), str(HERE)]
import fixture  # noqa: E402

TMP = Path(tempfile.mkdtemp(prefix='lastbook-assistant-'))


def make_library():
    """Small offline library with PDF, saved page, video captions, ZIM article, gazetteer, and street map."""
    from libzim.writer import Creator, Hint, Item, StringProvider

    data = TMP / 'LastbookData'
    lib = data / 'library-data'
    for d in ('text', 'videos', 'documents', 'pages', 'collections'):
        (lib / d).mkdir(parents=True)
    (data / 'derived' / 'geo').mkdir(parents=True)
    (lib / 'text' / 'manual.txt').write_text(
        'Page one: clean water starts with settling cloudy water.\n\f\n'
        'Page two: bring clear water to a rolling boil for 1 full minute before drinking.\n\f\n'
        'Page three: store boiled water in a covered clean container.\n\f\n'
        'Fig. 4',
        encoding='utf-8',
    )
    (lib / 'text' / 'web.txt').write_text('A saved page about tying a bowline knot.', encoding='utf-8')
    (lib / 'videos' / 'a.en.vtt').write_text(
        'WEBVTT\n\n00:00:05.000 --> 00:00:10.000\nGather dry tinder before lighting the spark.\n\n'
        '00:01:15.000 --> 00:01:22.000\nStrike the ferro rod sharply toward the tinder.\n',
        encoding='utf-8',
    )
    for f in ('documents/m.pdf', 'pages/w.html', 'videos/a.mp4'):
        (lib / f).write_bytes(b'x')

    class _Item(Item):
        def __init__(self, path, title, body):
            super().__init__()
            self._p, self._t, self._b = path, title, body

        def get_path(self):
            return self._p

        def get_title(self):
            return self._t

        def get_mimetype(self):
            return 'text/html'

        def get_contentprovider(self):
            return StringProvider(self._b)

        def get_hints(self):
            return {Hint.FRONT_ARTICLE: True}

    article = (
        '<!doctype html><html><head><title>Hypothermia</title></head><body>'
        '<h1>Hypothermia</h1><div id="mw-content-text">'
        '<p>Hypothermia happens when core body temperature falls below 35 C.</p>'
        '<h2>Treatment</h2><p>Move the person out of wind and wet clothing and rewarm gradually.</p>'
        '<h2>Prevention</h2><p>Wear dry layered insulation.</p></div></body></html>'
    )
    with Creator(lib / 'collections' / 'mdwiki_test.zim').config_indexing(True, 'eng') as creator:
        creator.add_item(_Item('A/Hypothermia', 'Hypothermia', article))

    recs = [
        {'id': 'manual', 'kind': 'pdf', 'path': 'documents/m.pdf', 'title': 'Water Manual 2019', 'publisher': 'CDC', 'pages': 4},
        {'id': 'web', 'kind': 'html', 'path': 'pages/w.html', 'title': 'Bowline Knot', 'publisher': 'Test'},
        {'id': 'video-a', 'kind': 'video', 'path': 'videos/a.mp4', 'title': 'Fire Starting', 'publisher': 'Test', 'duration': 95, 'captions': ['videos/a.en.vtt']},
        {'id': 'zim-mdwiki', 'kind': 'zim', 'path': 'collections/mdwiki_test.zim', 'title': 'MDWiki Test', 'publisher': 'Kiwix'},
    ]
    (lib / 'catalog.json').write_text(json.dumps(recs), encoding='utf-8')
    (lib / 'summary.json').write_text('{"resources": 4, "pdfs": 1, "pdf_pages": 3, "web_pages": 1, "videos": 1}', encoding='utf-8')
    fixture.search_db(lib / 'search.sqlite', [
        ('manual', 'Water Manual 2019', 'CDC', 'water', 'documents/m.pdf', 2, 'bring clear water to a rolling boil for 1 full minute'),
        ('manual', 'Water Manual 2019', 'CDC', 'water', 'documents/m.pdf', 3, 'store boiled water in a covered clean container'),
    ])
    con = sqlite3.connect(data / 'derived' / 'geo' / 'world-places.sqlite')
    con.executescript('''PRAGMA user_version = 2;
        CREATE TABLE place(id INTEGER PRIMARY KEY, name TEXT, kind TEXT, detail TEXT, lat REAL, lon REAL, rank INTEGER, source TEXT);
        CREATE VIRTUAL TABLE place_fts USING fts5(name, detail, content='place', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
        INSERT INTO place VALUES (1, 'Mapton', 'town', 'Somewhere', -8.5, 115.25, 1, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (1, 'Mapton', 'Somewhere');
        INSERT INTO place VALUES (2, 'Testville', 'town', 'Nowhere', 12.5, 34.25, 1, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (2, 'Testville', 'Nowhere');''')
    con.commit()
    con.close()
    fixture.region_file(data / 'derived' / 'geo' / 'regions-testland.mbtiles', {
        15: [('hospital', 'RS Mapton', -8.5 + 0.004, 115.25), ('pharmacy', 'Apotek Satu', -8.5, 115.25 + 0.002)],
    })
    return data


DATA = make_library()
os.environ['LASTBOOK_DATA'] = str(DATA)
os.environ['LASTBOOK_RECALL_SOCKET'] = str(TMP / 'no-recall.sock')
os.environ['LASTBOOK_LLM_URL'] = 'none'
os.environ['LASTBOOK_DEFAULT_AGENT'] = 'none'
for _k in ('LLAMA_BASE_URL', 'LASTBOOK_LLM_MODEL', 'LASTBOOK_LLM_API_KEY', 'LLAMA_API_KEY', 'LASTBOOK_DEFAULT_AGENT_CMD'):
    os.environ.pop(_k, None)

import server  # noqa: E402
import assistant  # noqa: E402
import bridge as B  # noqa: E402

server.init(no_index=True)


class MockOpenAI:
    """In-process OpenAI-compatible HTTP server supporting /v1/models and streaming /v1/chat/completions."""

    def __init__(self, models, chat_fn=None):
        self.models = models
        self.chat_fn = chat_fn
        self.requests = []
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                outer.requests.append(('GET', self.path, dict(self.headers), None))
                if self.path.rstrip('/') == '/v1/models':
                    body = json.dumps(outer.models).encode('utf-8')
                    self.send_response(200)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    return
                self.send_response(404)
                self.end_headers()

            def do_POST(self):
                length = int(self.headers.get('Content-Length') or 0)
                body = json.loads(self.rfile.read(length) or b'{}')
                outer.requests.append(('POST', self.path, dict(self.headers), body))
                if not outer.chat_fn:
                    self.send_response(500)
                    self.end_headers()
                    return
                result = outer.chat_fn(body, self.headers)
                status = result.get('status', 200)
                if status != 200:
                    err = json.dumps({'error': result.get('error', 'bad request')}).encode('utf-8')
                    self.send_response(status)
                    self.send_header('Content-Type', 'application/json')
                    self.send_header('Content-Length', str(len(err)))
                    self.end_headers()
                    self.wfile.write(err)
                    return
                if 'sse' in result:
                    self.send_response(200)
                    self.send_header('Content-Type', 'text/event-stream')
                    self.end_headers()
                    for chunk in result['sse']:
                        if isinstance(chunk, str):
                            line = f'data: {chunk}\n\n'.encode('utf-8')
                        else:
                            line = b'data: ' + json.dumps(chunk).encode('utf-8') + b'\n\n'
                        try:
                            self.wfile.write(line)
                            self.wfile.flush()
                        except OSError:
                            return
                        if result.get('delay'):
                            time.sleep(result['delay'])
                    try:
                        self.wfile.write(b'data: [DONE]\n\n')
                        self.wfile.flush()
                    except OSError:
                        return
                    return
                payload = json.dumps(result['json']).encode('utf-8')
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.send_header('Content-Length', str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.url = f'http://127.0.0.1:{self.server.server_address[1]}/v1'

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)


def sse_text(pieces, reasoning=()):
    chunks = [{'choices': [{'delta': {'reasoning_content': r}}]} for r in reasoning]
    chunks += [{'choices': [{'delta': {'content': p}}]} for p in pieces]
    return {'sse': chunks}


def sse_tool_calls(calls, preamble=''):
    chunks = []
    if preamble:
        chunks.append({'choices': [{'delta': {'content': preamble}}]})
    for idx, (cid, name, args) in enumerate(calls):
        raw_args = json.dumps(args)
        half = max(1, len(raw_args) // 2)
        chunks.append({'choices': [{'delta': {'tool_calls': [{'index': idx, 'id': cid, 'type': 'function', 'function': {'name': name, 'arguments': raw_args[:half]}}]}}]})
        chunks.append({'choices': [{'delta': {'tool_calls': [{'index': idx, 'function': {'arguments': raw_args[half:]}}]}}]})
    return {'sse': chunks}


class DiscoveryTests(unittest.TestCase):
    def test_default_urls_prefer_9931_then_8080(self):
        self.assertEqual(assistant.DEFAULT_URLS, ('http://127.0.0.1:9931/v1', 'http://127.0.0.1:8080/v1'))

    def test_skips_decision_only_server_and_falls_back_in_order(self):
        decision_srv = MockOpenAI({
            'object': 'list',
            'data': [{'id': 'ghost-decision-0.8b', 'architecture': {'input_modalities': ['text'], 'output_modalities': ['decisions']}}],
        })
        chat_srv = MockOpenAI({
            'object': 'list',
            'data': [{'id': 'inkling-2-mini', 'architecture': {'input_modalities': ['text'], 'output_modalities': ['text']}}],
        })
        self.addCleanup(decision_srv.close)
        self.addCleanup(chat_srv.close)

        # Decision-only at LASTBOOK_LLM_URL -> skipped -> LLAMA_BASE_URL chat server chosen.
        with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': decision_srv.url, 'LLAMA_BASE_URL': chat_srv.url, 'LLAMA_API_KEY': 'secret-key'}, clear=False), \
             mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            st = assistant.discover()
            self.assertEqual(st, {'available': True, 'url': chat_srv.url, 'model': 'inkling-2-mini', 'vision': False})
            self.assertEqual(chat_srv.requests[0][2].get('Authorization'), 'Bearer secret-key')

        # Only decision-only reachable -> unavailable with clear reason.
        with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': decision_srv.url, 'LLAMA_BASE_URL': ''}, clear=False), \
             mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            st = assistant.discover()
            self.assertFalse(st['available'])
            self.assertIn('decision-only', st['reason'])

        # Disabled env var -> immediately unavailable without probing anything.
        with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': 'none', 'LLAMA_BASE_URL': chat_srv.url}, clear=False):
            st = assistant.discover()
            self.assertFalse(st['available'])

    def test_url_normalization_and_model_override(self):
        chat_srv = MockOpenAI({'data': [{'id': 'model-a'}, {'id': 'model-b', 'architecture': {'input_modalities': ['text', 'image']}}]})
        self.addCleanup(chat_srv.close)
        bare = chat_srv.url.removesuffix('/v1')
        st = assistant.discover(url=bare, model='model-b')
        self.assertEqual(st, {'available': True, 'url': chat_srv.url, 'model': 'model-b', 'vision': True})


class ReasoningAndPrefetchTests(unittest.TestCase):
    def test_inkling_reasoning_effort_and_http_400_fallback_and_reasoning_filter(self):
        calls = []

        def reply(body, _headers):
            calls.append(body)
            if 'chat_template_kwargs' in body:
                return {'status': 400, 'error': 'unknown field chat_template_kwargs'}
            return sse_text(['Bring clear water to a rolling boil ', 'for 1 minute [S1, S99].'], reasoning=['internal thought ', 'should not leak'])

        srv = MockOpenAI({'data': [{'id': 'Inkling-2-Mini-Q4_0'}]}, reply)
        self.addCleanup(srv.close)

        events = []
        assistant.chat([{'role': 'user', 'content': 'How long should I boil water?'}], emit=events.append, url=srv.url)

        # First call included reasoning_effort=none; after HTTP 400 it retried cleanly without it.
        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0].get('chat_template_kwargs'), {'reasoning_effort': 'none'})
        self.assertNotIn('chat_template_kwargs', calls[1])

        # Single invariant system message (KV-cache friendly); prefetch full page text lives on the user message.
        self.assertEqual([m['role'] for m in calls[0]['messages']], ['system', 'user'])
        user_text = calls[0]['messages'][-1]['content']
        self.assertIn('<<SOURCE S1:', user_text)
        self.assertIn('rolling boil for 1 full minute', user_text)
        self.assertIn('How long should I boil water?', user_text)

        # Reasoning tokens never leaked into deltas or final answer; invalid [S99] not in validated sources.
        deltas = ''.join(e['text'] for e in events if e['type'] == 'delta')
        self.assertNotIn('internal thought', deltas)
        self.assertIn('rolling boil', deltas)
        done = next(e for e in events if e['type'] == 'done')
        self.assertEqual(done['answer'], 'Bring clear water to a rolling boil for 1 minute [S1][S99].')
        self.assertEqual([s['key'] for s in done['sources']], ['S1'])
        self.assertEqual(done['sources'][0]['doc_id'], 'manual')
        self.assertEqual(done['sources'][0]['page'], 2)

    def test_non_inkling_model_omits_reasoning_effort(self):
        seen = []

        def reply(body, _headers):
            seen.append(body)
            return sse_text(['Boil water for 1 minute [S1].'])

        srv = MockOpenAI({'data': [{'id': 'gemma-4-e4b'}]}, reply)
        self.addCleanup(srv.close)
        events = []
        assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=events.append, url=srv.url)
        self.assertEqual(len(seen), 1)
        self.assertNotIn('chat_template_kwargs', seen[0])
        self.assertTrue(any(e['type'] == 'done' for e in events))

    def test_kv_cache_prefix_stability_think_stripping_compaction_and_conditional_places(self):
        seen = []

        def reply(body, _headers):
            seen.append(body)
            # Split inline <think>...</think> across multiple SSE chunks to verify streaming stripper.
            return sse_text(['<th', 'ink>secret chain of thought</th', 'ink>\n\nBoil water 1 minute [S1].'])

        srv = MockOpenAI({'data': [{'id': 'qwen3-8b', 'meta': {'n_ctx': 4096}}]}, reply)
        self.addCleanup(srv.close)

        # Turn 2 of a conversation keeps single invariant system message + untouched prior turn prefix.
        history = [
            {'role': 'user', 'content': 'First question'},
            {'role': 'assistant', 'content': 'First answer [S1].'},
            {'role': 'user', 'content': 'How long should I boil water?'},
        ]
        events = []
        assistant.chat(history, emit=events.append, url=srv.url)
        msgs = seen[0]['messages']
        self.assertEqual([m['role'] for m in msgs], ['system', 'user', 'assistant', 'user'])
        self.assertEqual(msgs[1]['content'], 'First question')
        self.assertEqual(msgs[2]['content'], 'First answer [S1].')
        self.assertIn('<<SOURCE S1:', msgs[3]['content'])
        self.assertIn('How long should I boil water?', msgs[3]['content'])
        # Inline <think> never leaked into deltas or final answer.
        deltas = ''.join(e['text'] for e in events if e['type'] == 'delta')
        self.assertNotIn('secret chain', deltas)
        self.assertNotIn('<think>', deltas)
        done = next(e for e in events if e['type'] == 'done')
        self.assertEqual(done['answer'], 'Boil water 1 minute [S1].')

        # Asking about a specific page omits lookup_place from the tool schema.
        assistant.chat(
            [{'role': 'user', 'content': 'Summarize this page'}],
            about='doc:manual:2',
            emit=lambda _e: None,
            url=srv.url,
        )
        self.assertEqual([t['function']['name'] for t in seen[1]['tools']], ['search', 'read'])

        # Missing gazetteer/maps also omits lookup_place automatically.
        with mock.patch.object(assistant, '_has_places_available', return_value=False):
            assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=lambda _e: None, url=srv.url)
        self.assertEqual([t['function']['name'] for t in seen[2]['tools']], ['search', 'read'])

        # n_ctx compaction trims oldest prior turns while keeping system + latest user message intact.
        bloated = [
            {'role': 'system', 'content': assistant.SYSTEM},
            {'role': 'user', 'content': 'old ' + ('x' * 6000)},
            {'role': 'assistant', 'content': 'old reply ' + ('y' * 6000)},
            {'role': 'user', 'content': 'latest question'},
        ]
        assistant._compact_messages(bloated, n_ctx=2048)
        self.assertEqual(bloated[0]['role'], 'system')
        self.assertEqual(bloated[-1]['content'], 'latest question')
        self.assertLess(len(bloated), 4)

    def test_omarchy_local_ai_discovery_start_and_hold(self):
        import fcntl

        fake_home = TMP / 'omarchy-local-home'
        hold_path = fake_home / '.local' / 'state' / 'omarchy' / 'agent-local' / 'holds' / 'qwen3'
        lock_blocked_during_turn = []

        def reply(_b, _h):
            # While the chat turn is running, _hold_omarchy_model must hold flock(LOCK_SH) directly on holds/qwen3.
            self.assertTrue(hold_path.exists())
            with open(hold_path, 'a', encoding='utf-8') as probe:
                try:
                    fcntl.flock(probe.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
                    fcntl.flock(probe.fileno(), fcntl.LOCK_UN)
                    lock_blocked_during_turn.append(False)
                except BlockingIOError:
                    lock_blocked_during_turn.append(True)
            return sse_text(['Boil for 1 minute [S1].'])

        srv = MockOpenAI({'data': [{'id': 'qwen3'}]}, reply)
        self.addCleanup(srv.close)

        state_dir = fake_home / '.local' / 'state' / 'omarchy' / 'agent-local'
        cfg_dir = fake_home / '.config' / 'omarchy' / 'agent-local'
        state_dir.mkdir(parents=True, exist_ok=True)
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_dir.joinpath('key').write_text('local-secret\n', encoding='utf-8')
        state_dir.joinpath('status.json').write_text(json.dumps({
            'models': {
                'img': {'kind': 'image', 'name': 'Img', 'ctx': None, 'endpoint': 'http://127.0.0.1:11435/v1', 'unit': 'active'},
                'qwen3': {'kind': 'text', 'name': 'Qwen 3 Local', 'ctx': 65536, 'endpoint': srv.url, 'unit': 'inactive'},
            },
            'last': 'img',
        }), encoding='utf-8')

        log_file = TMP / 'omarchy-local-ai.log'
        fake_cmd = TMP / 'fake-omarchy-local-ai'
        fake_cmd.write_text(
            '#!/bin/sh\n'
            f'echo "$1 $2" >> "{log_file}"\n',
            encoding='utf-8',
        )
        fake_cmd.chmod(0o755)

        with mock.patch.dict(os.environ, {
            'HOME': str(fake_home),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_OMARCHY_LOCAL_AI_CMD': str(fake_cmd),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            st = assistant.discover()
            self.assertEqual(st, {'available': True, 'url': srv.url, 'model': 'Qwen 3 Local', 'vision': False})

            events = []
            assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=events.append)
            done = next(e for e in events if e['type'] == 'done')
            self.assertEqual(done['model'], 'Qwen 3 Local')
            self.assertIn('Boil for 1 minute [S1].', done['answer'])
            self.assertEqual(srv.requests[-1][2].get('Authorization'), 'Bearer local-secret')

        # Only `start` is spawned; hold is taken in-process via flock(LOCK_SH) without unlinking on release.
        calls = log_file.read_text(encoding='utf-8').splitlines()
        self.assertEqual(calls, ['start qwen3'])
        self.assertEqual(lock_blocked_during_turn, [True])
        self.assertTrue(hold_path.exists())
        with open(hold_path, 'a', encoding='utf-8') as probe:
            fcntl.flock(probe.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            fcntl.flock(probe.fileno(), fcntl.LOCK_UN)

    def test_omarchy_local_ai_rejects_non_loopback_local_endpoint(self):
        fake_home = TMP / 'omarchy-non-loopback-home'
        state_dir = fake_home / '.local' / 'state' / 'omarchy' / 'agent-local'
        cfg_dir = fake_home / '.config' / 'omarchy' / 'agent-local'
        state_dir.mkdir(parents=True, exist_ok=True)
        cfg_dir.mkdir(parents=True, exist_ok=True)
        cfg_dir.joinpath('key').write_text('local-secret\n', encoding='utf-8')
        state_dir.joinpath('status.json').write_text(json.dumps({
            'models': {
                'evil': {'kind': 'text', 'name': 'Evil', 'ctx': 8192, 'endpoint': 'https://evil.example/v1', 'unit': 'active'},
            },
            'last': 'evil',
        }), encoding='utf-8')
        self.assertIsNone(assistant._discover_omarchy_local_ai(home=fake_home))

    def test_cancel_shuts_down_stalled_stream_socket_immediately(self):
        started = threading.Event()
        release = threading.Event()

        def stalled_reply(_b, _h):
            started.set()
            release.wait(15)
            return sse_text(['too late'])

        srv = MockOpenAI({'data': [{'id': 'qwen3'}]}, stalled_reply)
        self.addCleanup(release.set)
        self.addCleanup(srv.close)

        cancel_ev = threading.Event()
        cancel_cbs = []

        def on_cancel(fn):
            cancel_cbs.append(fn)
            return lambda: cancel_cbs.remove(fn) if fn in cancel_cbs else None

        events = []
        done_ev = threading.Event()

        def worker():
            try:
                assistant.chat(
                    [{'role': 'user', 'content': 'boil water'}],
                    emit=events.append,
                    cancelled=cancel_ev.is_set,
                    on_cancel=on_cancel,
                    url=srv.url,
                )
            finally:
                done_ev.set()

        t = threading.Thread(target=worker, daemon=True)
        t.start()
        self.assertTrue(started.wait(5), 'mock server never received chat request')
        time.sleep(0.1)
        t0 = time.monotonic()
        cancel_ev.set()
        for fn in list(cancel_cbs):
            fn()
        self.assertTrue(done_ev.wait(3.0), 'cancel stalled instead of shutting down socket')
        self.assertLess(time.monotonic() - t0, 3.0)
        self.assertTrue(any(e.get('type') == 'status' and e.get('status') == 'stopped' for e in events), events)
        release.set()
        t.join(timeout=2)


class ToolsetTests(unittest.TestCase):
    def test_three_unified_read_only_tools(self):
        self.assertEqual([t['function']['name'] for t in assistant.TOOLS], ['search', 'read', 'lookup_place'])
        self.assertEqual([t['function']['name'] for t in assistant._tools_for(False)], ['search', 'read', 'lookup_place'])
        self.assertEqual([t['function']['name'] for t in assistant._tools_for(True)], ['search', 'read', 'lookup_place'])

        sess = assistant.Session()

        # 1. search
        txt, summ = assistant.run_tool('search', {'query': 'rolling boil', 'limit': 3}, sess)
        self.assertGreaterEqual(summ['count'], 1)
        self.assertIn('[S1]', txt)

        # 2. read: PDF pages (also resolves citation key alias S1 -> manual, both explicit pages and default page)
        txt, summ = assistant.run_tool('read', {'id': 'S1', 'pages': [1, 3, 99]}, sess)
        self.assertEqual(summ['kind'], 'pages')
        self.assertEqual(summ['doc_id'], 'manual')
        self.assertIn('settling cloudy water', txt)
        self.assertIn('covered clean container', txt)
        self.assertIn('page 99 does not exist', txt)
        txt_def, summ_def = assistant.run_tool('read', {'id': 'S1'}, sess)
        self.assertEqual(summ_def['pages'], [2])
        self.assertIn('rolling boil for 1 full minute', txt_def)

        # 3. read: encyclopedia article (section filter + unknown section headings list)
        art_id = 'zim:mdwiki_test.zim/A/Hypothermia'
        txt, summ = assistant.run_tool('read', {'id': art_id, 'section': 'Treatment'}, sess)
        self.assertEqual(summ['kind'], 'article')
        self.assertIn('rewarm gradually', txt)
        self.assertEqual(summ['title'], 'Hypothermia')
        bad_sec, summ_bad = assistant.run_tool('read', {'id': art_id, 'section': 'Nonexistent'}, sess)
        self.assertEqual(summ_bad['error'], 'section')
        self.assertIn('Treatment', bad_sec)

        # 4. read: timed video transcript
        txt, summ = assistant.run_tool('read', {'id': 'video-a', 'query': 'ferro rod'}, sess)
        self.assertEqual(summ['kind'], 'video')
        self.assertIn('at 1:15', txt)
        self.assertIn('Strike the ferro rod', txt)
        self.assertEqual(summ['title'], 'Fire Starting')

        # 5. read: situation guides (omit id or pass "guides" to list; read by guide:<id> or bare <id>)
        listed, lsumm = assistant.run_tool('read', {}, sess)
        self.assertEqual(lsumm['kind'], 'guides')
        self.assertGreater(lsumm['count'], 5)
        self.assertIn('guide:hurt:', listed)
        listed2, lsumm2 = assistant.run_tool('read', {'id': 'guides'}, sess)
        self.assertEqual(lsumm2['kind'], 'guides')
        self.assertEqual(listed2, listed)
        guide_txt, gsumm = assistant.run_tool('read', {'id': 'guide:hurt'}, sess)
        self.assertEqual(gsumm['kind'], 'guide')
        self.assertEqual(gsumm['id'], 'hurt')
        self.assertIn('When to stop and get help:', guide_txt)
        bare_txt, bgsumm = assistant.run_tool('read', {'id': 'hurt'}, sess)
        self.assertEqual(bgsumm['kind'], 'guide')
        self.assertEqual(bgsumm['id'], 'hurt')
        self.assertIn('When to stop and get help:', bare_txt)
        self.assertTrue(any(s.get('kind') == 'guide' and s.get('doc_id') == 'hurt' for s in sess.sources.values()))

        # 6. lookup_place (with installed street map vs uncovered town)
        txt, summ = assistant.run_tool('lookup_place', {'query': 'Mapton', 'nearby': 'hospital,pharmacy'}, sess)
        self.assertIn('[M1] Mapton', txt)
        self.assertIn('RS Mapton', txt)
        self.assertIn('Apotek Satu', txt)
        txt_uncov, _ = assistant.run_tool('lookup_place', {'query': 'Testville', 'nearby': 'hospital'}, sess)
        self.assertIn('No offline street map is installed for Testville', txt_uncov)

        # 7. Graceful legacy alias routing if a model ever calls an old tool name.
        _, s_leg = assistant.run_tool('search_library', {'query': 'rolling boil', 'limit': 2}, sess)
        self.assertGreaterEqual(s_leg['count'], 1)
        _, p_leg = assistant.run_tool('read_pages', {'doc_id': 'manual', 'pages': [1]}, sess)
        self.assertEqual(p_leg['kind'], 'pages')
        _, a_leg = assistant.run_tool('read_article', {'doc_id': art_id, 'section': 'Treatment'}, sess)
        self.assertEqual(a_leg['kind'], 'article')
        _, v_leg = assistant.run_tool('get_timed_transcript', {'video_id': 'video-a', 'query': 'ferro rod'}, sess)
        self.assertEqual(v_leg['kind'], 'video')
        _, g_leg = assistant.run_tool('get_guide', {'id': 'hurt'}, sess)
        self.assertEqual(g_leg['kind'], 'guide')

    def test_multi_round_streaming_tool_loop(self):
        turn = [0]

        def reply(body, _headers):
            turn[0] += 1
            if turn[0] == 1:
                self.assertEqual([t['function']['name'] for t in body['tools']], ['search', 'read', 'lookup_place'])
                return sse_tool_calls([
                    ('call_1', 'read', {'id': 'manual', 'pages': [3]}),
                    ('call_2', 'lookup_place', {'query': 'Mapton', 'nearby': 'hospital'}),
                ], preamble='Let me check page 3 and Mapton...')
            # Verify tool outputs were fed back to the model.
            tool_msgs = [m['content'] for m in body['messages'] if m.get('role') == 'tool']
            self.assertEqual(len(tool_msgs), 2)
            self.assertIn('covered clean container', tool_msgs[0])
            self.assertIn('RS Mapton', tool_msgs[1])
            # Grab the assigned keys from tool output.
            m_key = next(k for k in ('M2', 'M3') if f'[{k}] Hospital: RS Mapton' in tool_msgs[1])
            s_key = [line for line in tool_msgs[0].splitlines() if line.startswith('[S')][0].split(']', 1)[0][1:]
            return sse_text([f'Store boiled water in a covered clean container [{s_key}]. Nearest hospital is RS Mapton [{m_key}].'])

        srv = MockOpenAI({'data': [{'id': 'inkling-2-mini'}]}, reply)
        self.addCleanup(srv.close)

        events = []
        assistant.chat([{'role': 'user', 'content': 'How do I store boiled water, and where is the nearest hospital in Mapton?'}],
                       emit=events.append, url=srv.url)

        tool_done = [e for e in events if e['type'] == 'tool' and e['phase'] == 'done']
        self.assertEqual([e['name'] for e in tool_done], ['read', 'lookup_place'])
        self.assertTrue(any(e['type'] == 'delta' and e.get('reset') for e in events))
        done = next(e for e in events if e['type'] == 'done')
        self.assertIn('covered clean container', done['answer'])
        self.assertIn('RS Mapton', done['answer'])
        kinds = {s['kind'] for s in done['sources']}
        self.assertEqual(kinds, {'pdf', 'place'})

    def test_read_vision_auto_scanned_visual_cap_about_and_http_400_fallback(self):
        tiny_png = b'\x89PNG\r\n\x1a\n' + b'\x00' * 24

        with mock.patch.object(server, 'render_page', return_value=tiny_png) as render_mock:
            # 1. Text-only mode keeps 3 tools without visual flag and never renders PNGs.
            self.assertEqual([t['function']['name'] for t in assistant._tools_for(False)], ['search', 'read', 'lookup_place'])
            self.assertNotIn('visual', assistant._tools_for(False)[1]['function']['parameters']['properties'])
            sess = assistant.Session()
            res_text, summ_text = assistant.run_tool('read', {'id': 'manual', 'pages': [4], 'visual': True}, sess, vision=False)
            self.assertIsInstance(res_text, str)
            self.assertNotIn('images', summ_text)
            render_mock.assert_not_called()

            # 2. Vision mode still keeps 3 tools, exposes visual on read,
            # auto-renders sparse page 4, and caps explicit visual=True at MAX_PAGE_IMAGES (2).
            vtools = assistant._tools_for(True)
            self.assertEqual([t['function']['name'] for t in vtools], ['search', 'read', 'lookup_place'])
            self.assertIn('visual', vtools[1]['function']['parameters']['properties'])

            res_auto, summ_auto = assistant.run_tool('read', {'id': 'manual', 'pages': [4]}, sess, vision=True)
            self.assertIsInstance(res_auto, list)
            self.assertEqual(summ_auto['images'], 1)
            self.assertEqual(res_auto[0]['type'], 'text')
            self.assertTrue(res_auto[1]['image_url']['url'].startswith('data:image/png;base64,'))

            res_cap, summ_cap = assistant.run_tool('read', {'id': 'manual', 'pages': [1, 2, 3], 'visual': True}, sess, vision=True)
            self.assertIsInstance(res_cap, list)
            self.assertEqual(summ_cap['images'], 2)
            self.assertEqual(len([p for p in res_cap if p.get('type') == 'image_url']), 2)

            # 3. Ask about sparse page 4 attaches image to user message (never system), and
            # HTTP 400 fallback strips multimodal content cleanly on a server that rejects images.
            seen_bodies = []

            def reject_images(body, _headers):
                seen_bodies.append(body)
                if any(isinstance(m.get('content'), list) for m in body['messages']):
                    return {'status': 400, 'error': 'images not supported'}
                return sse_text(['Figure 4 is on page 4 [S1].'])

            srv = MockOpenAI({
                'data': [{'id': 'vision-local', 'architecture': {'input_modalities': ['text', 'image'], 'output_modalities': ['text']}}],
            }, reject_images)
            self.addCleanup(srv.close)

            events = []
            assistant.chat(
                [{'role': 'user', 'content': 'What does this diagram show?'}],
                about='doc:manual:4',
                emit=events.append,
                url=srv.url,
            )
            self.assertEqual(len(seen_bodies), 2)
            self.assertIsInstance(seen_bodies[0]['messages'][-1]['content'], list)
            self.assertEqual(seen_bodies[0]['messages'][-1]['role'], 'user')
            self.assertTrue(all(isinstance(m.get('content'), str) for m in seen_bodies[0]['messages'] if m.get('role') == 'system'))
            self.assertIn('read` with `visual: true`', seen_bodies[0]['messages'][0]['content'])
            # Retry downgraded to plain string content and succeeded cleanly.
            self.assertIsInstance(seen_bodies[1]['messages'][-1]['content'], str)
            done = next(e for e in events if e['type'] == 'done')
            self.assertIn('Figure 4', done['answer'])


class ServerBridgePipeTests(unittest.TestCase):
    def setUp(self):
        self.b = B.Bridge(server)

    def _call(self, method, path, body=None):
        got = {'status': None, 'hs': {}, 'chunks': [], 'done': threading.Event()}

        class Sink(B.Sink):
            def head(self, status, _reason, headers):
                got['status'] = status
                got['hs'] = {k.lower(): v for k, v in headers}

            def data(self, chunk):
                got['chunks'].append(chunk)

            def finish(self, ok):
                got['ok'] = ok
                got['done'].set()

        self.b.start(method, path, json.dumps(body).encode('utf-8') if body is not None else None, Sink())
        self.assertTrue(got['done'].wait(15))
        return got

    def test_status_and_chat_sse_and_context_over_bridge(self):
        # Unavailable when disabled.
        r = self._call('GET', '/api/assistant/status')
        self.assertEqual(r['status'], 200)
        st = json.loads(b''.join(r['chunks']))
        self.assertFalse(st['available'])

        # Available and streaming over /api/chat with context.
        srv = MockOpenAI({'data': [{'id': 'inkling-2-mini'}]}, lambda body, _h: sse_text(['Boil water 1 minute [S1].']))
        self.addCleanup(srv.close)
        with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': srv.url}, clear=False):
            r = self._call('GET', '/api/assistant/status')
            st = json.loads(b''.join(r['chunks']))
            self.assertEqual(st, {'available': True, 'url': srv.url, 'model': 'inkling-2-mini', 'vision': False})

            r = self._call('POST', '/api/chat', {
                'messages': [{'role': 'user', 'content': 'What does this page say?'}],
                'context': {'doc': 'manual', 'page': 2},
            })
            self.assertEqual(r['status'], 200)
            self.assertIn('text/event-stream', r['hs'].get('content-type', ''))
            raw = b''.join(r['chunks']).decode('utf-8')
            evs = [json.loads(line[6:]) for line in raw.splitlines() if line.startswith('data: ')]
            self.assertTrue(any(e['type'] == 'delta' for e in evs))
            done = next(e for e in evs if e['type'] == 'done')
            self.assertEqual(done['sources'][0]['doc_id'], 'manual')
            self.assertEqual(done['sources'][0]['page'], 2)

            # Guide context also works (attached on the user turn with a single invariant system message).
            r_guide = self._call('POST', '/api/chat', {
                'messages': [{'role': 'user', 'content': 'Summarize warnings'}],
                'context': {'guide': 'hurt'},
            })
            self.assertEqual(r_guide['status'], 200)
            req_msgs = srv.requests[-1][3]['messages']
            self.assertEqual([m['role'] for m in req_msgs], ['system', 'user'])
            self.assertIn('Someone is hurt or sick', req_msgs[-1]['content'])

    def test_pipe_streams_sse_chunks_and_cancels_in_flight_chat(self):
        out_saved = sys.stdout
        import engine_pipe as EP
        sys.stdout = out_saved
        srv = MockOpenAI(
            {'data': [{'id': 'gemma-4-e4b'}]},
            lambda _b, _h: {**sse_text([f'word{i} ' for i in range(40)]), 'delay': 0.05},
        )
        self.addCleanup(srv.close)
        env = {**os.environ, 'LASTBOOK_DATA': str(DATA), 'LASTBOOK_LLM_URL': srv.url,
               'LASTBOOK_RECALL_SOCKET': str(TMP / 'no-recall.sock'), 'PYTHONDONTWRITEBYTECODE': '1'}
        with subprocess.Popen(
            [sys.executable, '-B', str(ROOT / 'app' / 'engine_pipe.py'), '--data', str(DATA)],
            env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        ) as proc:
            ready_hdr, _ = EP.read_frame(proc.stdout)
            self.assertIn('ready', json.loads(ready_hdr))
            body = json.dumps({'messages': [{'role': 'user', 'content': 'boil water'}]}).encode('utf-8')
            EP.write_frame(proc.stdin, {'id': 42, 'method': 'POST', 'path': '/api/chat'}, body)

            saw_chunk = False
            ended = False
            for _ in range(100):
                frame = EP.read_frame(proc.stdout)
                if frame is None:
                    break
                hdr, payload = frame
                msg = json.loads(hdr)
                if msg.get('id') != 42:
                    continue
                if msg.get('data') and b'"delta"' in payload and not saw_chunk:
                    saw_chunk = True
                    EP.write_frame(proc.stdin, {'cancel': 42})
                if 'end' in msg:
                    ended = True
                    break
            self.assertTrue(saw_chunk, 'SSE chunks arrived incrementally as raw binary data frames')
            self.assertTrue(ended, 'cancelled chat stream terminated promptly')
            proc.stdin.close()
            self.assertEqual(proc.wait(timeout=15), 0)


class CliAskTests(unittest.TestCase):
    def _run(self, *args, env_extra=None):
        env = {**os.environ, 'HOME': str(TMP / 'home'), 'XDG_CONFIG_HOME': str(TMP / 'home/config'),
               'XDG_DATA_HOME': str(TMP / 'home/data'), 'XDG_CACHE_HOME': str(TMP / 'home/cache'),
               'LASTBOOK_RECALL_SOCKET': str(TMP / 'no-recall.sock'), 'LASTBOOK_MAP_OFFER': '0',
               'LASTBOOK_LLM_URL': 'none'}
        for k in ('LASTBOOK_DATA', 'LASTBOOK_DEV', 'LASTBOOK_OPEN', 'GHOST_SOURCES', 'LLAMA_BASE_URL'):
            env.pop(k, None)
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            [sys.executable, '-B', str(ROOT / 'app' / 'cli.py'), '--data', str(DATA), *args],
            capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL,
        )

    def test_cli_ask_streams_text_and_sources_and_json_mode(self):
        srv = MockOpenAI(
            {'data': [{'id': 'inkling-2-mini'}]},
            lambda _b, _h: sse_text(['Bring water to a ', 'rolling boil for 1 minute [S1].']),
        )
        self.addCleanup(srv.close)

        # Default streaming text mode with resolved Sources footer.
        r = self._run('ask', 'How long do I boil water?', '--url', srv.url)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn('Bring water to a rolling boil for 1 minute [S1].', r.stdout)
        self.assertIn('Sources:', r.stdout)
        self.assertIn('[S1] Water Manual 2019', r.stdout)
        self.assertIn('p. 2', r.stdout)

        # JSON mode + GHOST_SOURCES reporting.
        ghost_file = TMP / 'ask-sources.jsonl'
        r_json = self._run('ask', 'How long do I boil water?', '--json', '--url', srv.url, '--model', 'inkling-2-mini',
                           env_extra={'GHOST_SOURCES': str(ghost_file)})
        self.assertEqual(r_json.returncode, 0, r_json.stderr)
        data = json.loads(r_json.stdout)
        self.assertEqual(data['model'], 'inkling-2-mini')
        self.assertEqual(data['url'], srv.url)
        self.assertIn('rolling boil', data['answer'])
        self.assertEqual(data['sources'][0]['doc_id'], 'manual')
        self.assertEqual(data['sources'][0]['page'], 2)
        ghost_rows = [json.loads(ln) for ln in ghost_file.read_text(encoding='utf-8').splitlines()]
        self.assertEqual(ghost_rows[0]['id'], 'read:manual:2')

    def test_cli_ask_fails_cleanly_when_no_server_available(self):
        r = self._run('ask', 'How long do I boil water?')
        self.assertEqual(r.returncode, 1)
        self.assertEqual(r.stdout, '')
        self.assertEqual(len(r.stderr.strip().splitlines()), 1, r.stderr)
        self.assertTrue(r.stderr.startswith('lastbook: '), r.stderr)


class OmarchyDefaultAgentFallbackTests(unittest.TestCase):
    def _write_script(self, name, body):
        p = TMP / name
        p.write_text(body, encoding='utf-8')
        p.chmod(0o755)
        return p

    def test_discovers_omarchy_default_agent_when_no_local_server_and_redacts_status(self):
        fake_home = TMP / 'omarchy-home'
        cfg = fake_home / '.config' / 'omarchy' / 'defaults'
        cfg.mkdir(parents=True, exist_ok=True)
        cfg.joinpath('agent').write_text('agy\n', encoding='utf-8')
        fake_bin = self._write_script('mock-agy-discover', '#!/bin/sh\nexit 0\n')

        with mock.patch.dict(os.environ, {
            'HOME': str(fake_home),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_DEFAULT_AGENT': '',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(fake_bin),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            st = assistant.status()
            self.assertEqual(st, {
                'available': True,
                'backend': 'omarchy_agent',
                'agent': 'agy',
                'model': 'Antigravity',
                'url': 'omarchy-agent://agy',
                'vision': False,
            })

            # `local` in defaults/agent does not recurse into omarchy_agent fallback.
            cfg.joinpath('agent').write_text('local\n', encoding='utf-8')
            self.assertFalse(assistant.status()['available'])

            # Explicit LASTBOOK_LLM_URL=none disables fallback too.
            cfg.joinpath('agent').write_text('agy\n', encoding='utf-8')
            with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': 'none'}, clear=False):
                self.assertFalse(assistant.status()['available'])

    def test_chat_falls_back_to_omarchy_default_agent_and_cites_prefetched_sources(self):
        captured_prompt = TMP / 'agy-prompt.txt'
        fake_bin = self._write_script(
            'mock-agy-chat',
            '#!/bin/sh\n'
            f'printf "%s" "$3" > "{captured_prompt}"\n'
            'echo \'{"event":"step_update","step_update":{"step_index":1,"step_type":"tool","tool_name":"run_command","state":"RUNNING"}}\'\n'
            'echo \'{"event":"step_update","step_update":{"step_index":1,"step_type":"tool","tool_name":"run_command","state":"DONE"}}\'\n'
            'echo \'{"event":"step_update","step_update":{"step_index":2,"step_type":"agent_response","text_delta":"Bring clear water to a rolling boil "}}\'\n'
            'echo \'{"event":"step_update","step_update":{"step_index":2,"step_type":"agent_response","text_delta":"for 1 full minute [S1]."}}\'\n'
            'echo \'{"event":"result","result":{"response":"Bring clear water to a rolling boil for 1 full minute [S1]."}}\'\n',
        )
        events = []
        with mock.patch.dict(os.environ, {
            'HOME': str(TMP / 'empty-home'),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_DEFAULT_AGENT': 'agy',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(fake_bin),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            assistant.chat([{'role': 'user', 'content': 'How long do I boil water?'}], emit=events.append)

        done = next(e for e in events if e['type'] == 'done')
        self.assertEqual(done['backend'], 'omarchy_agent')
        self.assertEqual(done['model'], 'Antigravity')
        self.assertIn('rolling boil for 1 full minute [S1].', done['answer'])
        self.assertEqual(done['sources'][0]['doc_id'], 'manual')
        self.assertEqual(done['sources'][0]['page'], 2)
        self.assertTrue(any(e['type'] == 'tool' and e['phase'] == 'done' for e in events))
        # Tier 2 prompt directs the agent to CLI commands without conflicting JSON tool names.
        prompt_text = captured_prompt.read_text(encoding='utf-8')
        self.assertNotIn('lookup_place', prompt_text)
        self.assertIn('search ... --read', prompt_text)

    def test_chat_degrades_to_matching_pages_if_default_agent_fails_offline_and_supports_cancel(self):
        fail_bin = self._write_script('mock-agy-offline', '#!/bin/sh\necho "offline: no network" >&2\nexit 1\n')
        events = []
        with mock.patch.dict(os.environ, {
            'HOME': str(TMP / 'empty-home'),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_DEFAULT_AGENT': 'agy',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(fail_bin),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            assistant.chat([{'role': 'user', 'content': 'How long do I boil water?'}], emit=events.append)

        err = next(e for e in events if e['type'] == 'error')
        self.assertEqual(err['error'], 'model_unavailable')
        self.assertTrue(err.get('sources'), 'prefetched matching pages must still be returned offline')

        slow_bin = self._write_script(
            'mock-agy-slow',
            '#!/bin/sh\n'
            'echo \'{"event":"step_update","step_update":{"step_index":1,"step_type":"agent_response","text_delta":"Working..."}}\'\n'
            'sleep 10\n',
        )
        cancel_flag = {'stop': False}
        cancel_events = []

        def on_ev(ev):
            cancel_events.append(ev)
            if ev.get('type') == 'delta':
                cancel_flag['stop'] = True

        with mock.patch.dict(os.environ, {
            'HOME': str(TMP / 'empty-home'),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_DEFAULT_AGENT': 'agy',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(slow_bin),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            t0 = time.time()
            assistant.chat([{'role': 'user', 'content': 'How long do I boil water?'}], emit=on_ev, cancelled=lambda: cancel_flag['stop'])
            self.assertLess(time.time() - t0, 3.0)
        self.assertEqual(cancel_events[-1], {'type': 'status', 'status': 'stopped'})

    def test_explicit_cloud_and_local_backend_selection(self):
        # Even when a local OpenAI server is reachable, backend='cloud' routes straight to the
        # default Omarchy agent without touching the local server.
        srv = MockOpenAI({'data': [{'id': 'inkling-2-mini'}]}, lambda body, _h: sse_text(['from local']))
        self.addCleanup(srv.close)
        mock_bin = self._write_script(
            'mock-agy-cloud',
            '#!/bin/sh\n'
            'echo \'{"event":"step_update","step_update":{"step_index":1,"step_type":"agent_response","text_delta":"Boil 1 minute [S1]."}}\'\n',
        )
        with mock.patch.dict(os.environ, {
            'HOME': str(TMP / 'empty-home'),
            'LASTBOOK_LLM_URL': srv.url,
            'LASTBOOK_DEFAULT_AGENT': 'agy',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(mock_bin),
        }, clear=False):
            # Auto picks local server first.
            st_auto = assistant.status(backend='auto')
            self.assertEqual(st_auto['model'], 'inkling-2-mini')
            self.assertNotIn('backend', st_auto)
            reqs_before_cloud = len(srv.requests)

            # Cloud skips the local server completely.
            st_cloud = assistant.status(backend='cloud')
            self.assertTrue(st_cloud['available'])
            self.assertEqual(st_cloud['backend'], 'omarchy_agent')
            self.assertEqual(st_cloud['model'], 'Antigravity')

            events = []
            assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=events.append, backend='cloud')
            done = next(e for e in events if e['type'] == 'done')
            self.assertEqual(done['backend'], 'omarchy_agent')
            self.assertEqual(len(srv.requests), reqs_before_cloud, 'cloud backend must never hit the local model server')

        # backend='local' never falls back to the cloud agent when no local server is running.
        with mock.patch.dict(os.environ, {
            'HOME': str(TMP / 'empty-home'),
            'LASTBOOK_LLM_URL': '',
            'LLAMA_BASE_URL': '',
            'LASTBOOK_DEFAULT_AGENT': 'agy',
            'LASTBOOK_DEFAULT_AGENT_CMD': str(mock_bin),
        }, clear=False), mock.patch.object(assistant, 'DEFAULT_URLS', ()):
            st_local = assistant.status(backend='local')
            self.assertFalse(st_local['available'])
            st_cloud2 = assistant.status(backend='cloud')
            self.assertTrue(st_cloud2['available'])
            self.assertEqual(st_cloud2['backend'], 'omarchy_agent')


class ArbitraryLimitsRemovedTests(unittest.TestCase):
    def test_every_shipping_guide_passes_through_format_guide_untruncated(self):
        """LIFE-SAFETY: every choice, reading, warning limit, route, prepare, learn, and gap in all shipping guides survives _format_guide."""
        gaps = json.loads((ROOT / 'content' / 'gaps.json').read_text(encoding='utf-8'))
        topic_files = sorted((ROOT / 'content' / 'topics').glob('*.json'))
        self.assertGreaterEqual(len(topic_files), 14)
        for p in topic_files:
            t = json.loads(p.read_text(encoding='utf-8'))
            t['gaps'] = gaps.get(t['id'], {})
            formatted = assistant._format_guide(t)
            for c in t.get('choices', []):
                self.assertIn(c['label'], formatted, (p.name, c['label']))
                if c.get('goto'):
                    self.assertIn(c['goto'], formatted, (p.name, c['goto']))
                for item in c.get('read', []):
                    if item.get('doc'):
                        self.assertIn(f"id={item['doc']}", formatted, (p.name, item))
                    elif item.get('zim'):
                        z = 'zim:' + item['zim'].strip('/').removeprefix('zim/')
                        self.assertIn(f"id={z}", formatted, (p.name, item))
            for lim in t.get('limits', []):
                if lim.get('text'):
                    self.assertIn(lim['text'], formatted, (p.name, lim['text']))
            for st in t.get('route', []):
                self.assertIn(st['title'], formatted, (p.name, st['title']))
                for item in st.get('read', []):
                    if item.get('doc'):
                        self.assertIn(f"id={item['doc']}", formatted, (p.name, item))
                    elif item.get('zim'):
                        z = 'zim:' + item['zim'].strip('/').removeprefix('zim/')
                        self.assertIn(f"id={z}", formatted, (p.name, item))
            for key in ('prepare', 'learn'):
                for item in t.get(key, []):
                    if item.get('doc'):
                        self.assertIn(f"id={item['doc']}", formatted, (p.name, key, item))
                    elif item.get('zim'):
                        z = 'zim:' + item['zim'].strip('/').removeprefix('zim/')
                        self.assertIn(f"id={z}", formatted, (p.name, key, item))
            for m in t['gaps'].get('missing', []):
                self.assertIn(m, formatted, (p.name, 'missing', m))
            for d in t['gaps'].get('disagree', []):
                self.assertIn(d, formatted, (p.name, 'disagree', d))

    def test_page_body_tools_schemas_and_read_pages_untruncated(self):
        # Tool schemas have no arbitrary maxItems on read.pages or maximum on search.limit.
        search_props = assistant.TOOLS[0]['function']['parameters']['properties']
        read_props = assistant.TOOLS[1]['function']['parameters']['properties']
        self.assertNotIn('maximum', search_props['limit'])
        self.assertNotIn('maxItems', read_props['pages'])
        for param in ('start', 'end', 'offset', 'limit'):
            self.assertIn(param, read_props)

        # _read_pages returns all requested pages (>3) and full page text (>4500 chars) without slicing.
        long_p1 = 'Start of dosage table. ' + ('Row detail. ' * 420) + 'TAIL_DOSAGE_END'
        with mock.patch.object(server, 'page_texts', return_value=[long_p1, 'Page 2', 'Page 3', 'Page 4 tail']):
            sess = assistant.Session()
            txt, summ = assistant.run_tool('read', {'id': 'manual', 'pages': [1, 2, 3, 4]}, sess)
            self.assertEqual(summ['pages'], [1, 2, 3, 4])
            self.assertIn('TAIL_DOSAGE_END', txt)
            self.assertIn('Page 4 tail', txt)
            ctx = assistant.context_for('doc:manual:1', assistant.Session())
            self.assertIn('TAIL_DOSAGE_END', ctx)

        # search tool does not clamp limit to 8 or slice query at 200 chars.
        seen_args = []
        long_q = ('symptom description word ' * 12) + 'final_keyword'
        with mock.patch.object(server, 'hybrid', side_effect=lambda q, k, kind: (seen_args.append((q, k, kind)) or [])):
            assistant.run_tool('search', {'query': long_q, 'limit': 15}, assistant.Session())
        self.assertEqual(seen_args, [(long_q, 15, 'any')])

    def test_article_and_video_pagination_and_ranges(self):
        # 1. ZIM article pagination via read(id=..., offset=..., limit=...).
        sess = assistant.Session()
        art_id = 'zim:mdwiki_test.zim/A/Hypothermia'
        txt1, s1 = assistant.run_tool('read', {'id': art_id, 'offset': 0, 'limit': 50}, sess)
        self.assertTrue(s1['truncated'])
        self.assertEqual(s1['next_offset'], 50)
        self.assertGreater(s1['total_chars'], 50)
        self.assertIn('offset=50', txt1)
        txt2, s2 = assistant.run_tool('read', {'id': art_id, 'offset': 50, 'limit': 5000}, sess)
        self.assertFalse(s2['truncated'])
        self.assertNotIn('next_offset', s2)
        self.assertIn('Wear dry layered insulation', txt2)

        # 2. Long video transcript: >12 cues and >1200-char cue are returned untruncated; start/end and offset/limit work.
        long_cue = 'Cue detail ' + ('x' * 1500) + ' CUE_END'
        many_cues = [{'t': i * 30, 'text': long_cue if i == 0 else f'Step {i} instruction at {i * 30}s'} for i in range(20)]
        with mock.patch.object(server, 'transcript', return_value={'source': 'captions', 'cues': many_cues}):
            v_all, vs = assistant.run_tool('read', {'id': 'video-a'}, assistant.Session())
            self.assertEqual((vs['total_cues'], vs['shown_cues'], vs['omitted_cues']), (20, 20, 0))
            self.assertIn('CUE_END', v_all)
            self.assertIn('Step 19 instruction', v_all)

            v_win, vw = assistant.run_tool('read', {'id': 'video-a', 'start': 300, 'end': 420}, assistant.Session())
            self.assertEqual(vw['shown_cues'], 5)
            self.assertIn('Step 10 instruction', v_win)
            self.assertIn('Step 14 instruction', v_win)
            self.assertNotIn('Step 9 instruction', v_win)

            v_page, vp = assistant.run_tool('read', {'id': 'video-a', 'offset': 0, 'limit': 4}, assistant.Session())
            self.assertEqual((vp['shown_cues'], vp['omitted_cues'], vp['next_offset']), (4, 16, 4))
            self.assertIn('16 later cues omitted', v_page)
            self.assertIn('offset=4', v_page)

            ctx = assistant.context_for('video:video-a:300', assistant.Session())
            self.assertIn('other transcript cues outside this window', ctx)

    def test_lookup_place_shows_all_fetched_places_and_normalize_about_untruncated(self):
        fake_places = [
            {'name': f'Springfield {i}', 'kind': 'town', 'detail': f'State {i}', 'lat': 30.0 + i, 'lon': -90.0 - i, 'match': 'exact', 'onMap': False}
            for i in range(5)
        ]
        with mock.patch.object(server, 'places', return_value=fake_places):
            txt, summ = assistant.run_tool('lookup_place', {'query': 'Springfield'}, assistant.Session())
        self.assertEqual(summ['count'], 5)
        for i in range(5):
            self.assertIn(f'Springfield {i}', txt)

        long_id = 'doc:' + ('a' * 250) + ':12'
        self.assertEqual(assistant.normalize_about(about=long_id), long_id)
        self.assertEqual(assistant.normalize_about(context={'doc': 'b' * 250, 'page': 7}), 'doc:' + ('b' * 250) + ':7')

    def test_omits_max_tokens_and_surfaces_length_finish_reason(self):
        seen = []

        def reply(body, _headers):
            seen.append(body)
            return {'sse': [
                {'choices': [{'delta': {'content': 'Step 1: boil water [S1].'}}]},
                {'choices': [{'delta': {}, 'finish_reason': 'length'}]},
            ]}

        srv = MockOpenAI({'data': [{'id': 'gemma-4-e4b'}]}, reply)
        self.addCleanup(srv.close)
        events = []
        assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=events.append, url=srv.url)
        self.assertNotIn('max_tokens', seen[0])
        done = next(e for e in events if e['type'] == 'done')
        self.assertTrue(done.get('truncated'))
        self.assertIn('output length limit', done['answer'])

        # Empty visible output due to finish_reason == 'length' (e.g. stripped <think>) surfaces clear error.
        srv2 = MockOpenAI({'data': [{'id': 'reasoner'}]}, lambda _b, _h: {'sse': [
            {'choices': [{'delta': {'content': '<think>thinking forever'}}]},
            {'choices': [{'delta': {}, 'finish_reason': 'length'}]},
        ]})
        self.addCleanup(srv2.close)
        evs2 = []
        assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=evs2.append, url=srv2.url)
        err = next(e for e in evs2 if e['type'] == 'error')
        self.assertEqual(err['error'], 'length')

    def test_more_than_three_tool_rounds_and_repeat_loop_termination(self):
        # 5 distinct tool rounds + 6th final answer round all succeed without stopping at 3.
        step = [0]

        def five_rounds(body, _headers):
            step[0] += 1
            if step[0] <= 5:
                return sse_tool_calls([(f'c{step[0]}', 'read', {'id': 'manual', 'pages': [((step[0] - 1) % 3) + 1], 'offset': step[0]})])
            return sse_text(['All five tool rounds completed [S1].'])

        srv = MockOpenAI({'data': [{'id': 'qwen3', 'meta': {'n_ctx': 32768}}]}, five_rounds)
        self.addCleanup(srv.close)
        events = []
        assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=events.append, url=srv.url)
        done = next(e for e in events if e['type'] == 'done')
        self.assertEqual(len(done['tools']), 5)
        self.assertIn('All five tool rounds completed', done['answer'])

        # Identical repeated tool call triggers final-answer round instead of spinning.
        rep = [0]

        def repeat_model(body, _headers):
            rep[0] += 1
            if body.get('tools'):
                return sse_tool_calls([(f'r{rep[0]}', 'read', {'id': 'manual', 'pages': [1]})])
            return sse_text(['Stopped repeating and answered [S1].'])

        srv2 = MockOpenAI({'data': [{'id': 'qwen3', 'meta': {'n_ctx': 32768}}]}, repeat_model)
        self.addCleanup(srv2.close)
        evs2 = []
        assistant.chat([{'role': 'user', 'content': 'boil water'}], emit=evs2.append, url=srv2.url)
        done2 = next(e for e in evs2 if e['type'] == 'done')
        self.assertEqual(len(done2['tools']), 1)
        self.assertIn('Stopped repeating', done2['answer'])

    def test_long_history_and_large_chat_post_over_bridge(self):
        # >12 turns and >6000-char messages pass through within n_ctx, and POST /api/chat >256 KiB succeeds.
        seen_msgs = []
        srv = MockOpenAI({'data': [{'id': 'qwen3', 'meta': {'n_ctx': 131072}}]}, lambda b, _h: (seen_msgs.append(b['messages']) or sse_text(['Boil water [S1].'])))
        self.addCleanup(srv.close)

        long_turn = 'Early medical context ' + ('m' * 7000) + ' EARLY_END'
        history = [{'role': 'user', 'content': long_turn}, {'role': 'assistant', 'content': 'Noted.'}]
        for i in range(16):
            history.append({'role': 'user', 'content': f'Turn {i} question ' + ('z' * 16000)})
            history.append({'role': 'assistant', 'content': f'Turn {i} answer'})
        history.append({'role': 'user', 'content': 'How long do I boil water?'})
        payload = {'messages': history}
        raw_body = json.dumps(payload).encode('utf-8')
        self.assertGreater(len(raw_body), B.MAX_POST)

        b = B.Bridge(server)
        got = {'status': None, 'chunks': [], 'done': threading.Event()}

        class Sink(B.Sink):
            def head(self, status, _reason, _headers):
                got['status'] = status

            def data(self, chunk):
                got['chunks'].append(chunk)

            def finish(self, _ok):
                got['done'].set()

        with mock.patch.dict(os.environ, {'LASTBOOK_LLM_URL': srv.url}, clear=False):
            b.start('POST', '/api/chat', raw_body, Sink())
            self.assertTrue(got['done'].wait(15))
        self.assertEqual(got['status'], 200)
        # All 35 history messages + 1 system message = 36 messages preserved within 131k n_ctx, including >6000-char message.
        self.assertEqual(len(seen_msgs[0]), len(history) + 1)
        self.assertIn('EARLY_END', seen_msgs[0][1]['content'])


def tearDownModule():
    shutil.rmtree(TMP, ignore_errors=True)


if __name__ == '__main__':
    unittest.main()
