#!/usr/bin/env python3
"""Meaning-based search through Recall's socket, against a stand-in Recall, and the encyclopedia article reader.

  PYTHONPATH=<deps> python3 -B app/tests/test_semantic.py [-v]

The stand-in speaks Recall's api 1 (capabilities, embed) on a Unix socket in a temporary folder and embeds by hashing words,
so similar wording gives similar vectors. No model, no network. Never packaged."""
import json, shutil, sys, tempfile, unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT)]
import numpy as np  # noqa: E402
import retrieval, encyclopedia  # noqa: E402
from app.tests.fixture import FakeRecall, search_db  # noqa: E402

DIM = 64   # the stand-in Recall's width


PAGES = {
    'water': ['Boil the water for one minute to kill the germs. If the water is cloudy, let it settle and filter it through a clean cloth first, then boil it.',
              'Store the treated water in a clean container with a lid and keep it in a cool place away from the sun and from animals.'],
    'fire': ['Keep the fire small and clear the ground around it of dry grass and leaves. Never leave a fire alone and put it out with water and soil.'],
    'bleeding': ['Press firmly on the wound with a clean cloth and keep pressing. If the bleeding does not stop, press harder and get help from a trained person.'],
}


def make_library(root=None):
    lib = (Path(root) if root else Path(tempfile.mkdtemp(prefix='lastbook-semantic-'))) / 'library-data'
    lib.mkdir(parents=True, exist_ok=True)
    db = search_db(lib / 'search.sqlite', [(d, d.title(), 'Manuals', 'health', f'documents/{d}.pdf', i, body)
                                           for d, pages in PAGES.items() for i, body in enumerate(pages, 1)])
    by_id = {d: {'id': d, 'kind': 'pdf', 'title': d.title() + ' manual', 'sha256': d * 4, 'pages': len(p), 'path': f'documents/{d}.pdf'} for d, p in PAGES.items()}
    return {'by_id': by_id, 'by_path': {}, 'video_tx': {}, 'thumbs': {}}, db


class Semantic(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix='lastbook-semantic-'))
        cls.saved = (retrieval.IDX, retrieval.LIB)
        retrieval.IDX, retrieval.LIB = cls.tmp / 'derived' / 'index', cls.tmp / 'library-data'
        retrieval.IDX.mkdir(parents=True, exist_ok=True)
        cls.cat, cls.db = make_library(cls.tmp)
        cls.sock = cls.tmp / 'recall.sock'

    @classmethod
    def tearDownClass(cls):
        retrieval.IDX, retrieval.LIB = cls.saved
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def index(self, path=None):
        for f in ('semantic.sqlite', 'semantic.sqlite-wal', 'semantic.sqlite-shm', 'vectors.f16'):
            (retrieval.IDX / f).unlink(missing_ok=True)
        return retrieval.Index(lambda: self.cat, lambda r: ('Reference', 1.0), self.db, retrieval.Recall(path or self.sock))

    def test_without_recall_keyword_search_carries_on(self):
        ix = self.index(self.tmp / 'no-such.sock')
        self.assertEqual(ix.update(), 0)
        self.assertEqual(ix.status['state'], 'waiting for Recall')
        self.assertEqual(ix.status['recall'], 'not running')
        self.assertEqual(ix.semantic('boil water'), [])
        self.assertIsNone(ix.query_vector('boil water'))

    def test_vectors_that_are_not_numbers_mean_no_recall(self):
        """Whatever Recall answers that is not rows of numbers of one width is RecallUnavailable, which search treats as
        "by keyword only", never an error of another kind."""
        r = retrieval.Recall(self.tmp / 'no-such.sock')
        for bad in ([{'vector': ['a', 'b']}], [{'vector': [[1, 2]]}], [{'vector': 'ab'}], [{'vector': 7}], [{'vector': {'x': 1}}],
                    [{'vector': [1, None]}], [{'vector': [float('nan'), 1]}], [{'vector': []}], [{}], [5], 'ab', {'x': 1},
                    [{'vector': [json.loads('1' + '0' * 400), 1]}]):     # a JSON integer too large for a float: OverflowError
            with self.subTest(bad), mock.patch.object(r, 'call', return_value={'api': 1, 'embeddings': bad}), self.assertRaises(retrieval.RecallUnavailable):
                r.embed(['one'])
        with mock.patch.object(r, 'call', return_value={'api': 1, 'embeddings': [{'vector': [0.6, 0.8]}]}):
            self.assertEqual(r.embed(['one']).shape, (1, 2))

    def test_index_search_and_one_document(self):
        fake = FakeRecall(self.sock)
        try:
            ix = self.index()
            self.assertEqual(ix.update(), 3)
            self.assertEqual(ix.status['state'], 'up to date')
            self.assertEqual((ix.dim, ix.source), (DIM, 'fake-model@1'))
            self.assertEqual(len(ix.mat), 4)
            hits = ix.semantic('how long do I boil cloudy water', k=3, floor=0.1, margin=-1)
            self.assertEqual(hits[0]['doc_id'], 'water')
            self.assertEqual(hits[0]['page'], 1)
            self.assertIsInstance(hits[0]['z'], float)
            self.assertIsNotNone(ix._last_scale)
            # One document's passages, even when the question matches other documents far better (searching inside a
            # document used to pick the best passages of the whole library first, and then keep only that document's).
            inside = ix.semantic('how long do I boil cloudy water', k=2, doc='fire')
            self.assertEqual([h['doc_id'] for h in inside], ['fire'])
            self.assertNotIn('z', inside[0])
            # allowed filters without losing passages further down the ranking
            only = ix.semantic('how long do I boil cloudy water', k=5, floor=-1, margin=-1, allowed=lambda d: d == 'bleeding')
            self.assertEqual([h['doc_id'] for h in only], ['bleeding'])
            # As search calls it (FLOOR, MARGIN): a passage is offered when it stands out from the rest for this question.
            # Words the library does not hold stand out nowhere, and a question of them gets nothing, not the nearest noise.
            self.assertEqual(ix.semantic('zebra quantum mortgage', floor=-1), [])
            self.assertEqual(ix.semantic('xyzzyqqq'), [])
            self.assertEqual([h['doc_id'] for h in ix.semantic('press firmly on the wound with a clean cloth', floor=0.5)], ['bleeding'])
            self.assertEqual(ix.semantic('press firmly on the wound with a clean cloth', floor=0.999), [])
            # unchanged documents are not embedded again
            calls = fake.calls
            self.assertEqual(ix.update(), 0)
            self.assertEqual(fake.calls - calls, 2)   # which model, and how wide its vectors are: nothing of the library
            # the question is embedded once, then cached
            calls = fake.calls
            ix.semantic('store the water', floor=-1, margin=-1)
            ix.semantic('store the water', floor=-1, margin=-1)
            self.assertEqual(fake.calls - calls, 1)
        finally:
            fake.close()
            self.sock.unlink(missing_ok=True)

    def test_errors_back_off(self):
        fake = FakeRecall(self.sock)
        try:
            r = retrieval.Recall(self.sock)
            fake.fail = 'Recall models are not ready'
            with self.assertRaises(retrieval.RecallUnavailable):
                r.embed(['x'])
            fake.fail = None
            calls = fake.calls
            with self.assertRaises(retrieval.RecallUnavailable):   # still backing off: Recall is not asked again yet
                r.embed(['x'])
            self.assertEqual(fake.calls, calls)
            r.down_until = 0
            self.assertEqual(r.embed(['boil water'] * 40).shape, (40, DIM))   # two requests: Recall takes 32 at a time
            r.close()
        finally:
            fake.close()
            self.sock.unlink(missing_ok=True)

    def test_persistent_socket_reuses_and_reconnects(self):
        """A persistent Recall connection stays open across calls and reconnects transparently if the peer closes it."""
        import socket, threading
        sock_path = self.tmp / 'persist-recall.sock'
        sock_path.unlink(missing_ok=True)
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(sock_path))
        srv.listen(4)
        accepts = [0]
        drop_after = [2]   # close connection 1 after 2 requests to exercise reconnect

        def serve():
            while True:
                try:
                    c, _ = srv.accept()
                except OSError:
                    return
                accepts[0] += 1
                served = 0
                with c:
                    while True:
                        buf = b''
                        while not buf.endswith(b'\n'):
                            chunk = c.recv(65536)
                            if not chunk:
                                break
                            buf += chunk
                        if not buf:
                            break
                        req = json.loads(buf)
                        n = len(req.get('inputs', []))
                        reply = {'api': 1, 'source': 'fake@1', 'embeddings': [{'vector': [1.0, 0.0]} for _ in range(n)]}
                        c.sendall(json.dumps(reply).encode() + b'\n')
                        served += 1
                        if accepts[0] == 1 and served >= drop_after[0]:
                            break

        t = threading.Thread(target=serve, daemon=True)
        t.start()
        r = retrieval.Recall(sock_path)
        try:
            self.assertEqual(r.embed(['one']).shape, (1, 2))
            self.assertEqual(r.embed(['two']).shape, (1, 2))
            self.assertEqual(accepts[0], 1)   # reused the same Unix connection
            # Peer closed after the 2nd request; the 3rd must transparently reconnect and succeed.
            self.assertEqual(r.embed(['three']).shape, (1, 2))
            self.assertEqual(accepts[0], 2)
            self.assertEqual(r.embed(['four']).shape, (1, 2))
            self.assertEqual(accepts[0], 2)   # reused the 2nd connection too
        finally:
            r.close()
            srv.close()
            t.join(timeout=2)
            sock_path.unlink(missing_ok=True)


ARTICLE = '''<html><body><div id="bodyContent"><h1>Choking</h1><div id="mw-content-text"><div class="mw-parser-output">
<style>.x{color:red}</style><table class="infobox"><tr><td>Specialty: Emergency medicine</td></tr></table>
<p>Choking is when the airway gets blocked<sup class="reference">[1]</sup> so that a person cannot breathe.</p>
<div class="hatnote navigation-not-searchable">Not to be confused with strangling.</div>
<h2><span class="mw-headline">Treatment</span></h2><ul><li>Give up to five back blows.</li><li>Then five abdominal thrusts.</li></ul>
<figure><figcaption>A diagram</figcaption></figure>
<h2>References</h2><ol class="references"><li>Some journal</li></ol><p>After the references.</p>
</div></div></div><div class="navbox">Health topics</div></body></html>'''


def article_sections(html, lead_only=False):
    """[(heading, text)] of an article's page, as Encyclopedias.article reads it."""
    p = encyclopedia._Text(lead_only)
    p.feed(html)
    p.close()
    return p.result()


class Articles(unittest.TestCase):
    def test_sections(self):
        self.assertEqual(article_sections(ARTICLE), [
            ('', 'Choking is when the airway gets blocked so that a person cannot breathe.'),
            ('Treatment', 'Give up to five back blows.\nThen five abdominal thrusts.')])

    def test_lead_only(self):
        self.assertEqual(article_sections(ARTICLE, lead_only=True),
                         [('', 'Choking is when the airway gets blocked so that a person cannot breathe.')])


if __name__ == '__main__':
    unittest.main()
