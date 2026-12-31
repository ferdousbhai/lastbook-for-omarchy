#!/usr/bin/env python3
"""Encyclopedia search without Recall, and reading one section of an article (encyclopedia.py), against a ZIM file of a
few made-up articles written here. Skipped where there is no libzim to write one.

  PYTHONPATH=<deps> python3 -B -m unittest app.tests.test_search_encyclopedia
"""
import shutil, subprocess, sys, tempfile, unittest
from unittest import mock
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT)]
import encyclopedia  # noqa: E402

ZIM = 'tiny_en_search.zim'
LONG = ' This sentence is here so that the passage is long enough to be kept as one that people can read and search.'
ARTICLES = {  # path: (title, body of the article inside #mw-content-text)
    'Burn': ('Burn', '<p>A burn is an injury to the skin. To treat a burn, cool it under running water.' + LONG + '</p>'
                     '<h2>Signs</h2><p>Red skin and blisters are signs of a burn and of how deep it is.' + LONG + '</p>'
                     '<h2>Management</h2><h3>First aid</h3><p>Cool the burn for twenty minutes and cover it loosely.' + LONG + '</p>'
                     '<h3>Medicines</h3><p>Pain relief may be given by mouth while the burn is dressed.' + LONG + '</p>'
                     '<h2>History</h2><p>Burns have been described since the earliest medical writing that is known.' + LONG + '</p>'
                     '<h2>References</h2><p>Not part of the article.</p>'),
    'Treated_straw_as_feed': ('Treated straw as feed', '<p>Farmers treat straw with urea, and some burn what cattle leave.' + LONG + '</p>'),
    'Wood_Harvesting_with_Hand_Tools/Cross-Cutting': ('Cross-Cutting', '<p>Cutting a log by hand: treat the saw well and do not burn the handle.' + LONG + '</p>'),
    'Thermal_burn': ('Thermal burn', '<p>A thermal burn comes from heat. Doctors treat a deep burn in hospital.' + LONG + '</p>'),
}


def write_zim(path):
    from libzim.writer import Creator, Hint, Item, StringProvider

    class Page(Item):
        def __init__(self, path, title, body):
            super().__init__()
            self.path, self.title, self.body = path, title, body
        def get_path(self): return self.path
        def get_title(self): return self.title
        def get_mimetype(self): return 'text/html'
        def get_contentprovider(self): return StringProvider(f'<html><head><title>{self.title}</title></head><body><div id="mw-content-text">{self.body}</div></body></html>')
        def get_hints(self): return {Hint.FRONT_ARTICLE: True}

    with Creator(path).config_indexing(True, 'eng') as c:
        for p, (title, body) in ARTICLES.items():
            c.add_item(Page(p, title, body))
        c.add_metadata('Title', 'Tiny')
        c.add_metadata('Language', 'eng')


class Articles(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix='lastbook-enc-'))
        (cls.tmp / 'collections').mkdir()
        zim = cls.tmp / 'collections' / ZIM
        r = subprocess.run([sys.executable, '-B', __file__, '--zim', str(zim)], capture_output=True)   # libzim prints from C++
        if r.returncode or not zim.is_file():
            raise unittest.SkipTest('no libzim here to write the small ZIM file')
        from libzim.reader import Archive
        arc = Archive(zim)
        cat = {'by_id': {'zim-tiny': {'id': 'zim-tiny', 'kind': 'zim', 'path': f'collections/{ZIM}', 'title': 'Tiny', 'publisher': 'Test'}}}
        cls.enc = encyclopedia.Encyclopedias(cls.tmp, lambda: cat, lambda name: arc, None)
        cls.burn = encyclopedia.Encyclopedias.doc_id(ZIM, 'Burn')

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def found(self, words, groups, k=8):
        return [h['record']['title'] for h in self.enc.search(words, groups, None, k)]

    def test_without_recall_a_title_must_be_the_questions_words(self):
        groups = [['treat'], ['burn', 'burns', 'scald']]
        # "Treated straw as feed" and "Cross-Cutting" hold both words in their text, and letters of them in their titles.
        self.assertEqual(self.found(['treat', 'burn'], groups), ['Burn', 'Thermal burn'])
        self.assertEqual(self.found(['treat', 'burn'], groups, 1), ['Burn'])
        self.assertEqual(self.found(['cut', 'hand'], [['cut'], ['hand']]), [])       # no article is about that
        self.assertEqual(self.found(['burns'], [['burns']])[:1], ['Burn'])           # whole words, in any of their forms

    def test_a_section_brings_the_sections_under_it(self):
        _, text = self.enc.read(self.burn, 'management')
        self.assertEqual([l for l in text.splitlines() if l.startswith('## ')], ['## First aid', '## Medicines'])
        self.assertNotIn('earliest medical writing', text)
        _, text = self.enc.read(self.burn, 'first aid')
        self.assertIn('twenty minutes', text)
        self.assertNotIn('Pain relief', text)

    def test_a_section_that_is_not_there_matches_nothing(self):
        self.assertEqual(self.enc.matched(self.burn, 'treatment'), [])
        self.assertEqual(self.enc.read(self.burn, 'treatment')[1], '')
        self.assertEqual(self.enc.headings(self.burn), ['Signs', 'Management', 'First aid', 'Medicines', 'History'])
        _, whole = self.enc.read(self.burn)
        self.assertIn('A burn is an injury', whole)
        self.assertIn('earliest medical writing', whole)
        self.assertIsNone(self.enc.read(encyclopedia.Encyclopedias.doc_id(ZIM, 'No_such_article'), 'x'))

    def test_damaged_cache_and_missing_record_are_handled(self):
        import retrieval
        old_idx = retrieval.IDX
        idx = self.tmp / 'cache-idx'
        idx.mkdir()
        cache = idx / 'encyclopedia-cache.sqlite'
        cache.write_bytes(b'not sqlite')
        cache.with_name(cache.name + '-wal').write_bytes(b'stale wal')
        cache.with_name(cache.name + '-shm').write_bytes(b'stale shm')
        retrieval.IDX = idx
        try:
            enc = encyclopedia.Encyclopedias(self.tmp, lambda: {'by_id': {}}, lambda name: None, None)
            db = enc._cache()
            self.assertEqual(db.execute('SELECT count(*) FROM sqlite_master').fetchone()[0] >= 2, True)
            self.assertFalse(cache.with_name(cache.name + '-wal').exists() and cache.with_name(cache.name + '-wal').read_bytes() == b'stale wal')
            self.assertIsNone(enc._hit('gone.zim', {'path': 'A', 'passages': [('H', 'T')]}, 0, None))
            db.close()
        finally:
            retrieval.IDX = old_idx

    def test_an_article_that_could_not_be_read_is_not_remembered_as_empty(self):
        import retrieval
        old_idx, retrieval.IDX = retrieval.IDX, self.tmp / 'failed-read-idx'
        retrieval.IDX.mkdir()
        try:
            enc = encyclopedia.Encyclopedias(self.tmp, self.enc.catalog_fn, self.enc.archive, None)
            words, groups = ['burn'], [['burn']]
            with mock.patch.object(encyclopedia, '_Text', side_effect=OSError('read error')):
                self.assertEqual(enc.prepare_leads(words, groups), [])
            self.assertEqual(enc._cache().execute(f'SELECT count(*) FROM lead{encyclopedia.CACHE}').fetchone()[0], 0)
            self.assertIn('Burn', [lead[1] for _, lead in enc.prepare_leads(words, groups)])
            enc._cache().close()
        finally:
            retrieval.IDX = old_idx

    def test_a_damaged_encyclopedia_is_named(self):
        def damaged(name):
            raise RuntimeError('zim file(s) is of bad size or corrupted')
        enc = encyclopedia.Encyclopedias(self.tmp, self.enc.catalog_fn, damaged, None)
        self.assertEqual(enc.unreadable(), [ZIM])
        self.assertEqual([(e['file'], e['main']) for e in enc.installed()], [(ZIM, ZIM + '/')])
        self.assertEqual(self.enc.unreadable(), [])

    def test_deep_floor_skips_off_topic_and_reuses_matching_lead_score(self):
        """Off-topic leads below DEEP_FLOOR skip full article parsing/embedding; short opening passages reuse lead_scores."""
        import numpy as np
        qv = np.array([1.0, 0.0], dtype=np.float32)

        class StubEnc(encyclopedia.Encyclopedias):
            def __init__(self, score):
                super().__init__(Path('/nonexistent'), lambda: {}, lambda n: None, None)
                self.score = score
                self.article_calls = 0
                self.embed_batches = []
                self._rec = {'id': 'z', 'kind': 'zim', 'title': 'Tiny', 'publisher': 'Test'}

            def files(self):
                return {'t.zim': self._rec}

            def prepare_leads(self, words, groups):
                return [('t.zim', ('Burn', 'Burn', 'Short opening text.'))]

            def article(self, name, path, lead_only=False):
                self.article_calls += 1
                return {'path': 'Burn', 'title': 'Burn',
                        'sections': [('', 'Short opening text.')], 'trails': [()],
                        'passages': [('', 'Short opening text.')]}

            def _embed(self, keys_texts):
                self.embed_batches.append(keys_texts)
                s = self.score
                return np.tile(np.array([s, (1.0 - s * s) ** 0.5], dtype=np.float32), (len(keys_texts), 1))

        # Below DEEP_FLOOR: no deep article parse or second embed call.
        low = StubEnc(encyclopedia.DEEP_FLOOR - 0.05)
        self.assertEqual(low.search(['burn'], [['burn']], qv=qv, k=2), [])
        self.assertEqual(low.article_calls, 0)
        self.assertEqual(len(low.embed_batches), 1)

        # Above FLOOR with a single short passage equal to the lead: reuses lead score with no second embed call.
        high = StubEnc(encyclopedia.FLOOR + 0.05)
        hits = high.search(['burn'], [['burn']], qv=qv, k=2)
        self.assertEqual(len(hits), 1)
        self.assertAlmostEqual(hits[0]['sem'], encyclopedia.FLOOR + 0.05, places=5)
        self.assertEqual(high.article_calls, 1)
        self.assertEqual(len(high.embed_batches), 1)

    def test_no_40_passage_cap_and_full_read_with_pagination(self):
        """Articles with >40 passages keep late sections searchable, and read() returns full text or paginates via offset/limit."""
        from libzim.writer import Creator, Hint, Item, StringProvider
        from libzim.reader import Archive

        sections_html = ''.join(
            f'<h2>Section {i}</h2><p>'
            f'In section {i} of this guide, you should check the person before you move them and keep the area safe from harm. '
            f'If there is clean water on hand, wash the wound with it and cover the skin with a clean cloth so that dirt does not get in. '
            f'When help is far away, write down the time and what you did so that the next responder can see all of the steps for case {i}. '
            f'Keep the person warm and dry if the weather is cold, and check on their breathing every few minutes until you are able to get to a clinic or hospital.'
            '</p>'
            for i in range(1, 46)
        )
        sections_html += (
            '<h2>Late Treatment</h2><p>'
            'For the late protocol xylophone_dose_99, give clean water to the person if they are awake and able to drink, '
            'and keep a close watch on their breathing until they can be seen by a doctor.' + LONG + '</p>'
        )

        class LongPage(Item):
            def get_path(self): return 'Long_Manual'
            def get_title(self): return 'Long Manual'
            def get_mimetype(self): return 'text/html'
            def get_contentprovider(self):
                return StringProvider(f'<html><head><title>Long Manual</title></head><body><div id="mw-content-text"><p>Opening paragraph.{LONG}</p>{sections_html}</div></body></html>')
            def get_hints(self): return {Hint.FRONT_ARTICLE: True}

        long_zim = self.tmp / 'collections' / 'long_test.zim'
        with Creator(long_zim).config_indexing(True, 'eng') as c:
            c.add_item(LongPage())
            c.add_metadata('Title', 'LongTest')
            c.add_metadata('Language', 'eng')

        arc = Archive(long_zim)
        cat = {'by_id': {'zim-long': {'id': 'zim-long', 'kind': 'zim', 'path': 'collections/long_test.zim', 'title': 'LongTest', 'publisher': 'Test'}}}
        enc = encyclopedia.Encyclopedias(self.tmp, lambda: cat, lambda name: arc, None)
        art = enc.article('long_test.zim', 'Long_Manual')
        self.assertGreater(len(art['passages']), 45)
        self.assertTrue(any('xylophone_dose_99' in text for _, text in art['passages']))
        hits = enc.search(['long', 'manual', 'xylophone_dose_99'], [['long'], ['manual'], ['xylophone_dose_99']], None, 5)
        self.assertEqual(len(hits), 1)
        self.assertIn('xylophone_dose_99', hits[0]['text'])

        doc_id = encyclopedia.Encyclopedias.doc_id('long_test.zim', 'Long_Manual')
        _, full_text = enc.read(doc_id)
        self.assertGreater(len(full_text), 20000)
        self.assertIn('xylophone_dose_99', full_text)

        # Pagination via read_slice reconstructs the entire article cleanly.
        rebuilt, off = '', 0
        while True:
            _, chunk, total, nxt = enc.read_slice(doc_id, offset=off, limit=8000)
            self.assertEqual(total, len(full_text))
            rebuilt += chunk
            if nxt is None:
                break
            off = nxt
        self.assertEqual(rebuilt, full_text)

    def test_iter_candidates_allows_more_than_7_words_and_all_synonyms(self):
        """Leave-one-word-out runs for >7 content words and title suggestions use synonyms beyond index 3."""
        class FakeFt:
            def __init__(self):
                self.queries = []

            def search(self, q):
                self.queries.append(q)
                class Res:
                    def get_results(self, a, b):
                        return []
                return Res()

        class FakeSg:
            def __init__(self):
                self.terms = []

            def suggest(self, term):
                self.terms.append(term)
                class Res:
                    def get_results(self, a, b):
                        return []
                return Res()

        ft, sg = FakeFt(), FakeSg()
        enc = encyclopedia.Encyclopedias(self.tmp, lambda: {'by_id': {}}, lambda n: None, None)
        enc.files = lambda: {'fake.zim': {'id': 'z', 'kind': 'zim'}}
        enc.archive = lambda n: object()
        enc._zim_searchers = lambda n, a: (ft, sg)

        words = ['alpha', 'bravo', 'charlie', 'delta', 'echo', 'foxtrot', 'golf', 'hotel', 'india']
        groups = [['cut', 'wound', 'wounds', 'laceration', 'bleeding']] + [[w] for w in words]
        list(enc._iter_candidates(words, groups))
        # Synonym at index 4 ('bleeding') reached title suggestion searcher.
        self.assertIn('bleeding', sg.terms)
        # 1 full query + 9 leave-one-word-out queries = 10 fulltext queries for 9 words.
        self.assertEqual(len(ft.queries), 1 + len(words))


if __name__ == '__main__':
    if sys.argv[1:2] == ['--zim']:
        write_zim(sys.argv[2])
    else:
        unittest.main()
