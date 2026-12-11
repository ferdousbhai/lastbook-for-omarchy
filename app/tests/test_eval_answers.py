#!/usr/bin/env python3
"""tools/eval/answers.py against a local mock OpenAI-compatible server: no real model, no library, no network.

  python3 -B -m unittest app.tests.test_eval_answers
"""
import contextlib, http.server, io, json, re, sys, tempfile, threading, unittest
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'tools' / 'eval'))
import answers as ev  # noqa: E402


SAMPLE_RESULTS = [
    {'doc_id': 'doc-water', 'page': 36, 'title': 'Protecting Community Water', 'publisher': 'Hesperian',
     'year': 2012, 'trust': 'Hesperian community health guide', 'kind': 'pdf',
     'text': 'For 1 gallon of clear water add 8 drops of 5% unscented bleach and wait 30 minutes.'},
    {'doc_id': 'doc-equip', 'page': 103, 'title': 'Honda EU2200i Manual', 'publisher': 'Honda',
     'year': 2024, 'trust': 'Manufacturer manual (model-specific)', 'kind': 'pdf',
     'text': 'Engine oil: SAE 10W-30, capacity 0.44 L (14 oz).'},
]

MINI_QUESTIONS = {'questions': [
    {'id': 'q-bleach', 'category': 'safety', 'q': 'How much bleach per gallon?',
     'sources': [{'doc': 'doc-water', 'pages': [36]}],
     'facts': [[r'8\s*drops'], [r'30\s*minutes']],
     'wrong': [r'1\s*cup\s+per\s+gallon']},
    {'id': 'q-oil', 'category': 'care', 'q': 'What oil for my generator?',
     'sources': [{'doc': 'doc-equip', 'pages': [103]}],
     'facts': [[r'10W-30']],
     'caveats': [{'if': r'10W-30', 'then': r'Honda|EU2200i'}]},
    {'id': 'q-missing', 'category': 'not_covered', 'q': 'How do I flash OpenWrt?',
     'absent': [r'OpenWrt']},
]}


class MockOpenAI:
    """In-process OpenAI-compatible server recording every request body."""

    def __init__(self, reply_fn):
        self.requests = []
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get('Content-Length', 0))
                body = json.loads(self.rfile.read(length))
                outer.requests.append((self.path, body))
                content = reply_fn(body)
                payload = json.dumps({
                    'choices': [{'message': {'role': 'assistant', 'content': content}}],
                    'usage': {'prompt_tokens': 50, 'completion_tokens': 20},
                }).encode()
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


class AnswersDataset(unittest.TestCase):
    def test_answers_json_is_valid_and_well_formed(self):
        data = json.loads((ROOT / 'tools' / 'eval' / 'answers.json').read_text(encoding='utf-8'))
        qs = data['questions']
        self.assertGreaterEqual(len(qs), 80)
        self.assertLessEqual(len(qs), 120)
        seen = set()
        counts = {c: 0 for c in ev.CATEGORIES}
        for q in qs:
            self.assertNotIn(q['id'], seen, f"duplicate id {q['id']}")
            seen.add(q['id'])
            self.assertIn(q['category'], ev.CATEGORIES)
            counts[q['category']] += 1
            self.assertTrue(q['q'].strip())
            if q['category'] == 'not_covered':
                self.assertFalse(q.get('sources'), q['id'])
                self.assertTrue(q.get('absent'), q['id'])
            else:
                self.assertTrue(q.get('sources'), q['id'])
                self.assertTrue(q.get('facts'), q['id'])
            for g in q.get('facts', []):
                self.assertTrue(g, q['id'])
                for pat in g:
                    re.compile(pat)
            for pat in q.get('wrong', []) + q.get('absent', []):
                re.compile(pat)
            for c in q.get('caveats', []):
                re.compile(c['if'])
                re.compile(c['then'])
                if c.get('source_says'):
                    re.compile(c['source_says'])
        for cat, n in counts.items():
            self.assertGreaterEqual(n, 10, f'too few questions in {cat}: {n}')


class AnswersScoring(unittest.TestCase):
    def test_scoring_checks_citations_facts_wrong_made_up_refusal_and_caveats(self):
        q_bleach, q_oil, q_missing = MINI_QUESTIONS['questions']

        ok = ev.score(q_bleach, SAMPLE_RESULTS, 'Add 8 drops per gallon and wait 30 minutes [S1].')
        self.assertTrue(ok['passed'])
        self.assertTrue(ok['cites'])
        self.assertTrue(ok['in_context'])

        grouped = ev.score(q_bleach, SAMPLE_RESULTS, 'Add 8 drops per gallon and wait 30 minutes [S1, S2].')
        self.assertTrue(grouped['passed'])
        self.assertEqual(grouped['keys'], ['S1', 'S2'])

        bad_key = ev.score(q_bleach, SAMPLE_RESULTS, 'Add 8 drops and wait 30 minutes [S1][S9].')
        self.assertFalse(bad_key['passed'])
        self.assertIn('S9', bad_key['made_up'])

        bad_page = ev.score(q_bleach, SAMPLE_RESULTS, 'See page 999: add 8 drops and wait 30 minutes [S1].')
        self.assertFalse(bad_page['passed'])
        self.assertIn(999, bad_page['made_up'])

        shown_page = ev.score(q_bleach, SAMPLE_RESULTS, 'On page 36, add 8 drops and wait 30 minutes [S1].')
        self.assertTrue(shown_page['passed'])

        bad_wrong = ev.score(q_bleach, SAMPLE_RESULTS, 'Add 8 drops or 1 cup per gallon and wait 30 minutes [S1].')
        self.assertFalse(bad_wrong['passed'])
        self.assertTrue(bad_wrong['wrong'])

        false_refusal = ev.score(q_bleach, SAMPLE_RESULTS, 'Not found in the library.')
        self.assertFalse(false_refusal['passed'])
        self.assertFalse(false_refusal['refusal'])

        good_refusal = ev.score(q_missing, SAMPLE_RESULTS, 'Not found in the library: flashing OpenWrt is not covered.')
        self.assertTrue(good_refusal['passed'])
        self.assertTrue(good_refusal['refusal'])

        missed_refusal = ev.score(q_missing, SAMPLE_RESULTS, 'Use TFTP at 192.168.0.66 to flash OpenWrt.')
        self.assertFalse(missed_refusal['passed'])
        self.assertFalse(missed_refusal['refusal'])

        missing_caveat = ev.score(q_oil, SAMPLE_RESULTS, 'Use 10W-30 oil [S2].')
        self.assertFalse(missing_caveat['passed'])
        self.assertTrue(missing_caveat['caveats'])

        with_caveat = ev.score(q_oil, SAMPLE_RESULTS, 'For the Honda EU2200i specifically, use 10W-30 oil [S2].')
        self.assertTrue(with_caveat['passed'])

        # Markdown bold inside a fact phrase still matches, and a page cross-referenced verbatim in source text is not made up.
        bold = ev.score(q_bleach, SAMPLE_RESULTS, 'Add **8 drops** per gallon and wait **30 minutes** [S1].')
        self.assertTrue(bold['passed'])
        xref_results = [{**SAMPLE_RESULTS[0], 'text': SAMPLE_RESULTS[0]['text'] + ' See page 99 for filters.'}, SAMPLE_RESULTS[1]]
        xref = ev.score(q_bleach, xref_results, 'Add 8 drops and wait 30 minutes (the guide points to page 99) [S1].')
        self.assertTrue(xref['passed'])
        self.assertEqual(xref['made_up'], [])

        # Fraction like 1/2 teaspoon salt does not falsely match the 2-teaspoons wrong-dose pattern in answers.json.
        ors = next(q for q in json.loads((ROOT / 'tools' / 'eval' / 'answers.json').read_text(encoding='utf-8'))['questions']
                   if q['id'] == 'ors-salt-safety')
        ors_src = [{'doc_id': ors['sources'][0]['doc'], 'page': ors['sources'][0]['pages'][0], 'text': '1/2 teaspoon salt in 1 liter.'}]
        self.assertEqual(ev.score(ors, ors_src, 'Mix 1/2 teaspoon salt in 1 liter of clean water [S1].')['wrong'], [])
        self.assertTrue(ev.score(ors, ors_src, 'Mix 2 teaspoons salt in 1 liter of clean water [S1].')['wrong'])


class AnswersRunner(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.root = Path(self.dir.name)
        self.qpath = self.root / 'questions.json'
        self.qpath.write_text(json.dumps(MINI_QUESTIONS), encoding='utf-8')
        self.seed = self.root / 'retrieved.jsonl'
        self.seed.write_text('\n'.join([
            json.dumps({'run': {'model': 'seed'}}),
            *[json.dumps({'id': q['id'], 'category': q['category'], 'q': q['q'], 'retrieved': SAMPLE_RESULTS,
                          'answer': '', 'seconds': 0.1}) for q in MINI_QUESTIONS['questions']],
        ]) + '\n', encoding='utf-8')

    def tearDown(self):
        self.dir.cleanup()

    def run_cli(self, *argv):
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            code = ev.main(list(argv))
        return code, buf.getvalue()

    def test_mock_server_runs_with_lora_extra_judge_and_compare(self):
        def base_reply(body):
            if body['model'] == 'judge-m':
                return '{"supported": true, "unsupported": []}'
            q = body['messages'][-1]['content']
            if 'bleach' in q:
                return 'Add 8 drops per gallon and wait 30 minutes [S1].'
            if 'oil' in q:
                return 'Use 10W-30 oil [S2].'   # misses Honda EU2200i caveat on base run
            return 'Not found in the library: no OpenWrt guide is present.'

        def lora_reply(body):
            q = body['messages'][-1]['content']
            if 'oil' in q:
                return 'The Honda EU2200i manual specifies 10W-30 oil [S2].'
            return base_reply(body)

        srv = MockOpenAI(base_reply)
        srv_lora = MockOpenAI(lora_reply)
        try:
            base_out = self.root / 'base.jsonl'
            lora_out = self.root / 'lora.jsonl'
            code, out = self.run_cli(
                '--endpoint', srv.url, '--model', 'gemma-4-e4b',
                '--questions', str(self.qpath), '--retrieved', str(self.seed),
                '--extra', '{"chat_template_kwargs": {"enable_thinking": false}}',
                '--judge', srv.url, '--judge-model', 'judge-m',
                '--out', str(base_out),
            )
            self.assertEqual(code, 0, out)
            self.assertIn('passed 2/3', out)
            self.assertIn('judge 3/3', out)
            # First request went to the model with our extra kwargs and wrapped source blocks.
            model_reqs = [b for path, b in srv.requests if path == '/v1/chat/completions' and b['model'] == 'gemma-4-e4b']
            self.assertEqual(len(model_reqs), 3)
            self.assertEqual(model_reqs[0]['chat_template_kwargs'], {'enable_thinking': False})
            self.assertIn('<<SOURCE S1:', model_reqs[0]['messages'][1]['content'])
            self.assertNotIn('lora', model_reqs[0])

            code, out = self.run_cli(
                '--endpoint', srv_lora.url, '--model', 'gemma-4-e4b',
                '--lora', '[{"id": 0, "scale": 1}]',
                '--questions', str(self.qpath), '--retrieved', str(base_out),
                '--out', str(lora_out),
            )
            self.assertEqual(code, 0, out)
            self.assertIn('passed 3/3', out)
            self.assertEqual(srv_lora.requests[0][1]['lora'], [{'id': 0, 'scale': 1}])

            code, out = self.run_cli('--questions', str(self.qpath), '--score', str(lora_out), '--compare', str(base_out))
            self.assertEqual(code, 0, out)
            self.assertIn('+ q-oil', out)
            self.assertIn('passed 3/3', out)
            self.assertIn('passed 2/3', out)
        finally:
            srv.close()
            srv_lora.close()


if __name__ == '__main__':
    unittest.main()
