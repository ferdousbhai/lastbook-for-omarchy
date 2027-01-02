#!/usr/bin/env python3
"""The command line (app/cli.py): what each command prints, and its exit codes.

  PYTHONPATH=<deps> python3 -B app/tests/test_cli.py [-v]

Runs the commands as the native program does (a Python process each) against the made-up library the bridge tests use,
and against a second small one made here with a text, a transcript, a gazetteer and a street map of one of its two towns.
No Recall. Never packaged."""
import json, os, shutil, sqlite3, subprocess, sys, tempfile, unittest
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path[:0] = [str(HERE)]
import fixture  # noqa: E402
DATA = fixture.ensure()
TMP = Path(tempfile.mkdtemp(prefix='lastbook-cli-'))
ENV = {**os.environ, 'HOME': str(TMP / 'home'), 'XDG_CONFIG_HOME': str(TMP / 'home/config'), 'XDG_DATA_HOME': str(TMP / 'home/data'),
       'XDG_CACHE_HOME': str(TMP / 'home/cache'), 'LASTBOOK_RECALL_SOCKET': str(TMP / 'no-recall.sock'),
       'LASTBOOK_MAP_OFFER': '0', 'LASTBOOK_LLM_URL': 'none'}   # what the computer running the tests knows of where it is stays out of them (test_here.py)
for k in ('LASTBOOK_DATA', 'LASTBOOK_DEV', 'LASTBOOK_OPEN', 'GHOST_SOURCES', 'LLAMA_BASE_URL', 'LASTBOOK_LLM_MODEL', 'LASTBOOK_LLM_API_KEY', 'LLAMA_API_KEY'):
    ENV.pop(k, None)


def run(*args, data=DATA, env=ENV):
    """(exit code, the JSON printed or None, standard error)."""
    r = subprocess.run([sys.executable, '-B', str(ROOT / 'app' / 'cli.py'), *(['--data', str(data)] if data else []), *args],
                       capture_output=True, text=True, env=env, stdin=subprocess.DEVNULL)
    return r.returncode, json.loads(r.stdout) if r.stdout.strip() else None, r.stderr


def small_library():
    """A PDF's text (two pages), a saved page, a video with captions, and towns: Testville, which has no street map, and
    Mapton, which has one (its help points); upstream's US map files beside them, which are not read."""
    data = TMP / 'LastbookData'
    lib = data / 'library-data'
    for d in ('text', 'videos', 'documents', 'pages'):
        (lib / d).mkdir(parents=True)
    (data / 'derived' / 'geo').mkdir(parents=True)
    (lib / 'text' / 'manual.txt').write_text('Page one:   clean  water.\n\f\nPage two: boil it for one minute.', encoding='utf-8')
    (lib / 'text' / 'web.txt').write_text('A saved page about rope.', encoding='utf-8')
    (lib / 'videos' / 'a.en.vtt').write_text('WEBVTT\n\n00:00:01.000 --> 00:00:04.000\nGather dry tinder first\n\n'
                                              '00:01:10.000 --> 00:01:14.000\nThen strike the ferro rod\n', encoding='utf-8')
    for f in ('documents/m.pdf', 'pages/w.html', 'videos/a.mp4'):
        (lib / f).write_bytes(b'x')
    recs = [{'id': 'manual', 'kind': 'pdf', 'path': 'documents/m.pdf', 'title': 'Water Manual 2019', 'publisher': 'CDC', 'pages': 2},
            {'id': 'web', 'kind': 'html', 'path': 'pages/w.html', 'title': 'Rope', 'publisher': 'Test'},
            {'id': 'video-a', 'kind': 'video', 'path': 'videos/a.mp4', 'title': 'Fire', 'publisher': 'Test', 'duration': 90, 'captions': ['videos/a.en.vtt']}]
    (lib / 'catalog.json').write_text(json.dumps(recs))
    (lib / 'summary.json').write_text('{"resources": 3, "pdfs": 1, "pdf_pages": 2, "web_pages": 1, "videos": 1}')
    fixture.search_db(lib / 'search.sqlite', [('manual', 'Water Manual 2019', 'Test', 'test', 'documents/m.pdf', 2, 'boil it for one minute')])
    con = sqlite3.connect(data / 'derived' / 'geo' / 'world-places.sqlite')
    con.executescript('''PRAGMA user_version = 2;
        CREATE TABLE place(id INTEGER PRIMARY KEY, name TEXT, kind TEXT, detail TEXT, lat REAL, lon REAL, rank INTEGER, source TEXT);
        CREATE VIRTUAL TABLE place_fts USING fts5(name, detail, content='place', content_rowid='id', tokenize='unicode61 remove_diacritics 2');
        INSERT INTO place VALUES (1, 'Testville', 'town', 'Nowhere', 12.5, 34.25, 1, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (1, 'Testville', 'Nowhere');
        INSERT INTO place VALUES (2, 'Mapton', 'town', 'Somewhere', -8.5, 115.25, 1, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (2, 'Mapton', 'Somewhere');
        INSERT INTO place VALUES (3, 'Newbury', 'town', 'Elsewhere', 40.0, 10.0, 3, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (3, 'Newbury', 'Elsewhere · Newbury Old Borough');
        INSERT INTO place VALUES (4, '29 Palms', 'town', 'Desert', 34.1, -116.0, 3, 'made up');
        INSERT INTO place_fts(rowid, name, detail) VALUES (4, '29 Palms', 'Desert');''')
    con.commit()
    con.close()
    lat, lon = -8.5, 115.25
    fixture.region_file(data / 'derived' / 'geo' / 'regions-testland.mbtiles', {
        15: [('hospital', 'RS Mapton', lat + 0.004, lon), ('pharmacy', 'Apotek Satu', lat, lon + 0.002), ('pharmacy', None, lat - 0.01, lon),
             ('hospital', 'Klinik Utara', lat + 0.05, lon), ('restaurant', 'Warung', lat, lon), ('pharmacy', 'Apotek Jauh', lat, lon + 0.6),
             ('hospital', 'RS Provinsi', lat, lon - 0.6)]
            # At 60 N, 25 E, where a degree of longitude is 55.6 km: one pharmacy 1.3 km east, five 1.67 to 2.12 km north.
            + [('restaurant', 'Kahvila', 60.0, 25.0), ('pharmacy', 'East', 60.0, 25.0 + 1.3 / 55.6)] + [('pharmacy', f'North {i}', 60.0 + (1.67 + 0.1 * i) / 111.2, 25.0) for i in range(5)],
        14: [('hospital', 'RS Provinsi', lat, lon - 0.6)]})
    # Upstream's US map files, as a library that has not been cleaned still holds them: a hospital in a `poi` table and a
    # town in a US gazetteer, neither of which is ever given.
    con = sqlite3.connect(data / 'derived' / 'geo' / 'map.sqlite')
    con.executescript('CREATE TABLE poi(id INTEGER PRIMARY KEY, cls TEXT, name TEXT, lon REAL, lat REAL);')
    con.execute('INSERT INTO poi(cls,name,lon,lat) VALUES (?,?,?,?)', ('hospital', 'County Hospital', lon + 0.02, lat))
    con.commit()
    con.close()
    con = sqlite3.connect(data / 'derived' / 'geo' / 'places.sqlite')
    con.executescript('''CREATE TABLE place(id INTEGER PRIMARY KEY, name TEXT, kind TEXT, detail TEXT, lat REAL, lon REAL, rank INTEGER, source TEXT);
        CREATE VIRTUAL TABLE place_fts USING fts5(name, detail, content='place', content_rowid='id');
        INSERT INTO place VALUES (1, 'Oldtown', 'town', 'Some County, Ohio', -8.5, 115.25, 3, 'GNIS');
        INSERT INTO place_fts(rowid, name, detail) VALUES (1, 'Oldtown', 'Some County, Ohio');''')
    con.commit()
    con.close()
    return data


SMALL = small_library()


class Shapes(unittest.TestCase):
    def ok(self, *args, data=DATA):
        code, out, err = run(*args, data=data)
        self.assertEqual(code, 0, err)
        return out

    def test_search(self):
        out = self.ok('search', 'boil water', '--limit', '3')
        self.assertEqual(out['query'], 'boil water')
        hit = out['results'][0]
        self.assertEqual((hit['doc_id'], hit['kind'], hit['page']), ('pdfsmall', 'pdf', 1))
        for k in ('title', 'publisher', 'excerpt', 'trust'):
            self.assertIn(k, hit)
        for k in ('t', 'year', 'notes', 'score', 'found_by', 'cosine', 'z', 'word_coverage', 'pages'):   # what this result has none of, and the window's own fields
            self.assertNotIn(k, hit)
        self.assertNotIn('meaning', out)
        self.assertIn('words only', out['note'])        # no Recall here
        self.assertIn('boil', hit['excerpt'])
        self.assertNotIn('text', hit)

    def test_search_scores_and_keyword_only(self):
        out = self.ok('search', 'boil water', '--limit', '3', '--scores')
        self.assertEqual(out['meaning'], False)
        hit = out['results'][0]
        self.assertEqual(hit['doc_id'], 'pdfsmall')
        self.assertIsInstance(hit['score'], float)
        self.assertEqual(hit['found_by'], {'keyword': 1})
        self.assertGreater(hit['word_coverage'], 0.0)
        kw = self.ok('search', 'boil water', '--limit', '3', '--scores', '--keyword-only')
        self.assertEqual(kw['meaning'], False)
        self.assertEqual(kw['results'][0]['doc_id'], 'pdfsmall')

    def test_search_read_brings_the_whole_page_of_the_best_results(self):
        hit = self.ok('search', 'boil', '--read', data=SMALL)['results'][0]
        self.assertEqual((hit['doc_id'], hit['page'], hit['text']), ('manual', 2, 'Page two: boil it for one minute.'))
        self.assertNotIn('excerpt', hit)   # the page holds it

    def test_no_matches_is_success(self):
        self.assertEqual(self.ok('search', 'zzzqqqxxx')['results'], [])
        self.assertEqual(self.ok('search', 'boil water', '--kind', 'video')['results'], [])
        self.assertEqual(self.ok('place', 'zzzqqqxxx')['places'], [])

    def test_data_may_follow_the_command(self):
        code, out, err = run('search', 'boil water', '--data', str(DATA), data=None)
        self.assertEqual((code, out['results'][0]['doc_id']), (0, 'pdfsmall'), err)

    def test_read_pages(self):
        out = self.ok('read', 'manual', '--pages', '1-2', data=SMALL)
        self.assertEqual((out['doc_id'], out['title'], out['publisher'], out['year'], out['kind'], out['pages']), ('manual', 'Water Manual 2019', 'CDC', '2019', 'pdf', 2))
        self.assertEqual(out['trust'], 'Government guidance')
        self.assertEqual(out['texts'], [{'page': 1, 'text': 'Page one: clean water.'}, {'page': 2, 'text': 'Page two: boil it for one minute.'}])
        self.assertEqual(self.ok('read', 'manual', data=SMALL)['texts'][0]['page'], 1)                 # page 1 unless asked
        self.assertEqual(self.ok('read', 'web', data=SMALL)['texts'], [{'page': 1, 'text': 'A saved page about rope.'}])

    def test_transcript(self):
        out = self.ok('transcript', 'video-a', data=SMALL)
        self.assertEqual((out['doc_id'], out['kind'], out['duration'], out['query']), ('video-a', 'video', 90, None))
        self.assertEqual(out['lines'], [{'t': 1, 'text': 'Gather dry tinder first'}, {'t': 70, 'text': 'Then strike the ferro rod'}])
        out = self.ok('transcript', 'video-a', '--query', 'where is the ferro rod', data=SMALL)   # no Recall here: by words
        self.assertEqual((out['matched_by'], [c['t'] for c in out['lines']]), ('words', [70]))

    def test_place(self):
        out = self.ok('place', 'testville', '--nearby', 'hospital,pharmacy', data=SMALL)
        p = out['places'][0]
        self.assertEqual((p['name'], p['kind'], p['detail'], p['lat'], p['lon'], p['match'], p['onMap']),
                         ('Testville', 'town', 'Nowhere', 12.5, 34.25, 'exact', False))
        # No street map of it in this library: nothing is looked up, and the answer says so and what there is.
        self.assertEqual((out['nearby_of'], out['covered'], out['nearby'], out['regions_installed']), ('Testville', False, [], ['testland']))
        self.assertIn('No street-level map covers Testville', out['nearby_note'])
        self.assertNotIn('nearby', self.ok('place', 'testville', data=SMALL))
        self.assertEqual(self.ok('place', 'oldtown', data=SMALL)['places'], [])     # upstream's US gazetteer is not read

    def test_nothing_found_says_which_gazetteer_this_library_has(self):
        self.assertIn('places of 500 people or more', self.ok('place', 'zzzqqqxxx', '--nearby', 'hospital', data=SMALL)['nearby_note'])
        db = sqlite3.connect(SMALL / 'derived' / 'geo' / 'world-places.sqlite')
        try:
            db.execute('PRAGMA user_version = 0')                                    # as an earlier version made it
            db.commit()
            self.assertIn('the older one, of towns of 15,000+ only', self.ok('place', 'zzzqqqxxx', '--nearby', 'hospital', data=SMALL)['nearby_note'])
        finally:
            db.execute('PRAGMA user_version = 2')
            db.commit()
            db.close()

    def test_how_a_place_was_matched(self):
        self.assertEqual(self.ok('place', 'Testville, Nowhere', data=SMALL)['places'][0]['match'], 'exact')   # with its region
        self.assertEqual(self.ok('place', 'old borough', data=SMALL)['places'][0]['match'], 'alternate name')
        self.assertEqual(self.ok('place', 'Mapt', data=SMALL)['places'][0]['match'], 'partial')               # the start of a name
        out = self.ok('place', 'mapton harbour', '--nearby', 'hospital', data=SMALL)   # one word left out to find anything
        self.assertEqual((out['places'][0]['name'], out['places'][0]['match']), ('Mapton', 'partial'))
        self.assertEqual((out['nearby_of'], out['nearby']), (None, []))
        self.assertIn('does not match every word', out['nearby_note'])
        p = self.ok('place', '29 Palms', data=SMALL)['places'][0]                    # a name that starts with a number
        self.assertEqual((p['name'], p['match']), ('29 Palms', 'exact'))

    def test_a_point_given_by_its_coordinates(self):
        out = self.ok('place', '-8.5,115.25', '--nearby', 'hospital', data=SMALL)
        p = out['places'][0]
        self.assertEqual((p['kind'], p['lat'], p['lon'], p['match'], p['source'], p['onMap']), ('point', -8.5, 115.25, 'coordinates', 'coordinates', True))
        self.assertEqual(p['detail'], '0 km from Mapton, Somewhere')
        self.assertEqual((out['nearby_of'], out['covered'], out['nearby'][0]['name']), ('-8.5,115.25', True, 'RS Mapton'))
        self.assertEqual(self.ok('place', ' 12.5 , 34.25 ', data=SMALL)['places'][0]['detail'], '0 km from Testville, Nowhere')

    def test_the_nearest_is_the_nearest_on_the_ground(self):
        near = self.ok('place', '60,25', '--nearby', 'pharmacy', data=SMALL)['nearby']
        self.assertEqual([(p['name'], p['dir']) for p in near][:2], [('East', 'east'), ('North 0', 'north')])
        self.assertEqual(len(near), 6)
        limited = self.ok('place', '60,25', '--nearby', 'pharmacy', '--limit', '5', data=SMALL)['nearby']
        self.assertEqual(len(limited), 5)
        self.assertEqual([p['name'] for p in self.ok('place', '60,25', '--nearby', 'pharmacy', '--limit', '2', data=SMALL)['nearby']], ['East', 'North 0'])

    def test_place_nearby_reads_the_street_map(self):
        out = self.ok('place', 'mapton', '--nearby', 'hospital,pharmacy', data=SMALL)
        self.assertEqual((out['places'][0]['name'], out['places'][0]['onMap'], out['nearby_of'], out['covered']), ('Mapton', True, 'Mapton', True))
        self.assertNotIn('nearby_note', out)
        near = out['nearby']
        # Nearest first, from the street map alone (not the US file's `poi` table). RS Provinsi is 66 km away, where the
        # map is read at a zoom that shows hospitals and not pharmacies (Apotek Jauh, as far, is not found).
        self.assertEqual([(p['cls'], p['name']) for p in near],
                         [('pharmacy', 'Apotek Satu'), ('hospital', 'RS Mapton'), ('pharmacy', ''), ('hospital', 'Klinik Utara'),
                          ('hospital', 'RS Provinsi')])
        self.assertEqual([p['km'] for p in near], sorted(p['km'] for p in near))
        first = near[0]
        self.assertEqual(sorted(first), ['cls', 'dir', 'km', 'label', 'lat', 'lon', 'name'])
        self.assertEqual((first['label'], first['km'], first['dir']), ('Pharmacy', 0.22, 'east'))
        self.assertAlmostEqual(first['lat'], -8.5, places=4)
        self.assertAlmostEqual(first['lon'], 115.252, places=4)
        self.assertEqual((near[-1]['km'], near[-1]['dir']), (65.98, 'west'))
        self.assertEqual(self.ok('place', 'mapton', '--nearby', 'police', data=SMALL)['nearby'], [])   # none on the map near it

    def test_guides(self):
        listed = self.ok('guide')['guides']
        self.assertEqual(sorted(g['id'] for g in listed), sorted(p.stem for p in (ROOT / 'content' / 'topics').glob('*.json')))
        self.assertTrue(all(g['title'] and g['short'] for g in listed))
        g = self.ok('guide', 'hurt')
        self.assertEqual((g['id'], g['title']), ('hurt', 'Someone is hurt or sick'))
        for k in ('choices', 'limits', 'prepare', 'learn', 'related'):
            self.assertIsInstance(g[k], list)
        self.assertTrue(all(lim['text'] for lim in g['limits']))                    # a warning stands without its source
        self.assertFalse([i for c in g['choices'] for i in c['read'] if 'doc_id' not in i])

    def test_status(self):
        out = self.ok('status', data=SMALL)
        self.assertEqual(out['library'], str((SMALL / 'library-data').resolve()))
        self.assertEqual(out['counts'], {'documents': 3, 'pdfs': 1, 'pages': 2, 'web_pages': 1, 'videos': 1, 'encyclopedias': 0})
        self.assertEqual(out['version'], (ROOT / 'VERSION').read_text().strip())
        self.assertEqual(out['meaning_search']['ready'], False)
        self.assertEqual(out['meaning_search']['recall']['running'], False)
        size = (SMALL / 'derived/geo/regions-testland.mbtiles').stat().st_size
        self.assertEqual(out['maps'], {'world': False, 'places': True, 'regions': [{'id': 'testland', 'name': 'testland', 'bytes': size}]})

    def test_recall_installed_detects_user_local_bin_off_path(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory) / 'home'
            (home / '.local/bin').mkdir(parents=True)
            (home / '.local/bin/recall').write_text('#!/bin/sh\n')
            check = ('import sys; sys.path.insert(0, sys.argv[1]); import retrieval; '
                     'print(retrieval.recall_installed())')
            out = subprocess.check_output(
                [sys.executable, '-B', '-c', check, str(ROOT)],
                env={'PATH': '/usr/bin:/bin', 'HOME': str(home), 'XDG_CONFIG_HOME': str(home / '.config'),
                     'LASTBOOK_RECALL_SOCKET': str(Path(directory) / 'missing.sock')},
                text=True,
            ).strip()
            self.assertEqual(out, 'True')

    def test_open_only_says_where_with_dry_run(self):
        for args, route in ((['manual', '2'], 'read:manual:2'), (['manual'], 'read:manual:1'), (['video-a', '70'], 'watch:video-a:70'),
                            (['web'], 'read:web:1'), (['guide:hurt'], 'guide:hurt'), (['search:boil water'], 'search:boil water'),
                            (['map:12.5,34.25,Testville'], 'map:12.5,34.25,Testville'), (['read:manual', '2'], 'read:manual:2')):
            out = self.ok('open', *args, '--dry-run', data=SMALL)
            self.assertEqual((out['route'], out['opened']), (route, False), args)
            self.assertEqual(out['command'][1:], ['--data', str(SMALL.resolve())])


class Serving(unittest.TestCase):
    """`search --serve`: the library loaded once, a question a line in, a line of `search`'s JSON out for each."""

    def start(self, *args, data=DATA):
        p = subprocess.Popen([sys.executable, '-B', str(ROOT / 'app' / 'cli.py'), '--data', str(data), 'search', '--serve', *args],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=ENV)
        self.addCleanup(lambda: (p.kill(), p.wait(), [f.close() for f in (p.stdin, p.stdout, p.stderr) if f]))
        return p

    def ask(self, p, line):
        p.stdin.write(line if isinstance(line, bytes) else line.encode() + b'\n')
        p.stdin.flush()
        return json.loads(p.stdout.readline())

    def test_it_says_it_is_ready_then_answers_each_line_as_search_does(self):
        p = self.start('--limit', '3')
        hello = json.loads(p.stdout.readline())
        self.assertEqual((hello['serving'], hello['limit'], hello['kind'], hello['idle']), ('search', 3, 'any', 600))
        self.assertIsInstance(hello.get('counts'), dict)
        self.assertGreater(hello['counts'].get('documents', 0), 0)
        for query in ('boil water', 'zzzqqqxxx', 'boil water'):   # the same process answers them all, and the same question twice
            code, alone, err = run('search', query, '--limit', '3')
            self.assertEqual(code, 0, err)
            self.assertEqual(self.ask(p, query), alone)
        self.assertEqual(self.ask(p, 'boil water')['results'][0]['doc_id'], 'pdfsmall')
        p.stdin.close()   # the input closes: it ends, with nothing more said
        self.assertEqual((p.wait(timeout=20), p.stdout.read()), (0, b''))
        # On stderr at most the note that the semantic index could not be read just then (the one-off searches above
        # share the data folder with the server); never a failure.
        self.assertNotIn(b'Traceback', p.stderr.read())

    def test_the_options_hold_for_every_question(self):
        p = self.start('--read', '--kind', 'manual', data=SMALL)
        self.assertEqual(json.loads(p.stdout.readline())['kind'], 'manual')
        for _ in range(2):
            hit = self.ask(p, 'boil')['results'][0]
            self.assertEqual((hit['doc_id'], hit['page'], hit['text']), ('manual', 2, 'Page two: boil it for one minute.'))

    def test_serve_scores_keeps_relevance_fields(self):
        p = self.start('--scores', '--keyword-only', '--limit', '3', data=SMALL)
        hello = json.loads(p.stdout.readline())
        self.assertEqual((hello['serving'], hello['scores'], hello['keyword_only']), ('search', True, True))
        out = self.ask(p, 'boil')
        self.assertEqual(out['meaning'], False)
        hit = out['results'][0]
        self.assertEqual((hit['doc_id'], hit['word_coverage']), ('manual', 1.0))
        self.assertIn('score', hit)
        self.assertIn('found_by', hit)

    def test_a_line_is_a_question_whatever_it_holds(self):
        p = self.start(data=SMALL)
        p.stdout.readline()
        # Options, quotes, a command: words to look for, and nothing else. Nothing of the line is an argument.
        for line in ('--limit 1 --data /nowhere', '--serve', '"$(touch pwned)"; `touch pwned`', "'; DROP TABLE pages; --", '\\', '{"query": "boil"}'):
            out = self.ask(p, line)
            self.assertEqual((out['query'], out.get('error')), (line, None))
            self.assertIsInstance(out['results'], list)
        self.assertFalse(Path('pwned').exists() or (ROOT / 'pwned').exists())
        self.assertEqual(self.ask(p, ''), {'query': '', 'results': []})                     # an empty line: one line back, nothing found
        self.assertEqual(self.ask(p, b'boil\r\n')['query'], 'boil')                            # a line ending of the other kind
        self.assertEqual(self.ask(p, b'bo\xffil \x00\x1b[2J\n')['query'], 'bo\ufffdil \x00\x1b[2J')  # not UTF-8, control characters
        long = self.ask(p, 'boil ' * 30000)                                                  # 150,000 bytes: refused, not searched
        self.assertEqual((long['query'], 'results' in long), (('boil ' * 40), False))
        self.assertIn('at most 65536 bytes', long['error'])
        self.assertEqual(self.ask(p, 'boil')['results'][0]['doc_id'], 'manual')              # and the next is still answered
        # Many at once: an answer each, in order.
        p.stdin.write(b''.join(b'boil %d\n' % n for n in range(40)))
        p.stdin.flush()
        self.assertEqual([json.loads(p.stdout.readline())['query'] for _ in range(40)], [f'boil {n}' for n in range(40)])
        p.stdin.write(b'boil')   # the last line, without its newline, when the input closes
        p.stdin.close()
        self.assertEqual(json.loads(p.stdout.readline())['query'], 'boil')
        self.assertEqual((p.wait(timeout=20), p.stdout.read()), (0, b''))

    def test_it_ends_when_left_idle_or_when_nobody_reads(self):
        p = self.start('--idle', '1', data=SMALL)
        p.stdout.readline()
        self.assertEqual(self.ask(p, 'boil')['query'], 'boil')
        self.assertEqual(p.wait(timeout=20), 0)   # its input is still open: it was the second without a question
        self.assertEqual(p.stderr.read(), b'')
        p = self.start(data=SMALL)
        p.stdout.readline()
        p.stdout.close()                          # the reader has gone
        p.stdin.write(b'boil\n')
        p.stdin.flush()
        self.assertEqual((p.wait(timeout=20), p.stderr.read()), (0, b''))

    def test_what_it_refuses_before_it_starts(self):
        # A question given as an argument is not served, a bad option is a bad option, and with no library there is
        # nothing to serve: each is one line and exit 1 at once, as for any command, and nothing on standard output.
        for args, said in ((['search', '--serve', 'boil'], 'on standard input'), (['search', '--serve', '--idle', '0'], '--idle'),
                           (['search', '--serve', '--limit', '0'], '--limit')):
            code, out, err = run(*args, data=SMALL)
            self.assertEqual((code, out, len(err.strip().splitlines())), (1, None, 1), err)
            self.assertIn(said, err)
        code, out, err = run('search', '--serve', data=None)
        self.assertEqual((code, out), (1, None))
        self.assertIn('No library yet', err)

    def test_server_lazy_imports_assistant(self):
        proc = subprocess.run(
            [sys.executable, '-B', '-c',
             'import os, sys; sys.path[:0] = [os.environ["LB_ROOT"], os.environ["LB_ROOT"] + "/app"]; '
             'import server; server.init(no_index=True); '
             'before = "assistant" in sys.modules; '
             'mod = server.assistant; '
             'after = ("assistant" in sys.modules) and (mod.S is server); '
             'print(before, after)'],
            capture_output=True, text=True,
            env={**ENV, 'LASTBOOK_DATA': str(SMALL), 'LB_ROOT': str(ROOT)},
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.strip(), 'False True')


class ExitCodes(unittest.TestCase):
    def fails(self, code, *args, data=DATA, env=ENV):
        got, out, err = run(*args, data=data, env=env)
        self.assertEqual((got, out), (code, None), err)
        self.assertEqual(len(err.strip().splitlines()), 1, err)      # one line, no traceback
        self.assertTrue(err.startswith('lastbook: '), err)
        return err

    def test_bad_arguments_are_1(self):
        # Omarchy's commands exit 1 on any failure: a script tells a bad argument from a missing page by the line on
        # standard error, not by the code.
        for args in (['search'], ['search', 'x', '--limit', '0'], ['search', 'x', '--kind', 'book'],
                     ['read'], ['read', 'manual', '--pages', 'two'], ['read', 'manual', '--pages', '0'],
                     ['read', 'manual', '--offset', '-1'], ['read', 'manual', '--limit', '0'],
                     ['page', 'manual'], ['page', 'manual', 'x'], ['page', 'manual', '1', '--width', '4097'], ['page', 'manual', '1', '--width', '9000'],
                     ['transcript'], ['transcript', 'video-a', '--limit', '0'],
                     ['place', 'testville', '--limit', '0'],
                     ['place', 'testville', '--nearby', 'castle'], ['place', 'mapton', '--nearby', 'dam'], ['place', 'mapton', '--nearby', 'embassy'],
                     ['place', '91,10'], ['place', '-8.5,181', '--nearby', 'hospital'], ['place', '-8.5,115.25,3'], ['place', '12'], ['guides'], ['guide', 'hurt', 'extra'], ['frobnicate'], [], ['status', 'extra'], ['open', 'manual', 'two'], ['open', 'manual', '²']):
            self.fails(1, *args, data=SMALL)

    def test_runtime_errors_are_1(self):
        for args in (['read', 'nope'], ['read', 'manual', '--pages', '3'], ['read', 'video-a'], ['read', 'zim:none.zim/A'],
                     ['page', 'web', '1'], ['page', 'manual', '3'], ['transcript', 'manual'], ['guide', 'nope'], ['open', 'nope', '--dry-run']):
            self.fails(1, *args, data=SMALL)
        self.assertIn('3 does not exist: the document has 2 pages', self.fails(1, 'read', 'manual', '--pages', '3', data=SMALL))

    def test_no_library_is_1_and_says_what_to_do(self):
        self.assertIn('run `lastbook`', self.fails(1, 'status', data=None))
        self.assertIn('not a Lastbook library', self.fails(1, 'search', 'x', data=TMP / 'home'))
        self.assertFalse((TMP / 'home' / 'data').exists())         # nothing was made on the way

    def test_a_chosen_library_that_is_away_is_said_not_replaced(self):
        home = TMP / 'away'
        env = {**ENV, 'HOME': str(home), 'XDG_CONFIG_HOME': str(home / 'config'), 'XDG_DATA_HOME': str(home / 'data')}
        shutil.copytree(SMALL, home / 'data' / 'Lastbook' / 'LastbookData')      # the app's own library is there
        settings = home / 'config' / 'Lastbook' / 'settings.json'
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'library': str(home / 'disk' / 'LastbookData')}), encoding='utf-8')
        self.assertIn('disk disconnected', self.fails(1, 'status', data=None, env=env))
        settings.unlink()
        self.assertEqual(run('status', data=None, env=env)[0], 0)

    def test_a_place_with_no_street_map_is_said_to_the_agent(self):
        # Omarchy's weather location is Testville, which no installed street map covers, and the computer is taken to
        # be online: `place` and `status` carry the offer for the agent to pass on. Switched off, they do not.
        home = TMP / 'weather'
        weather = home / '.local/state/omarchy/settings/weather.json'
        weather.parent.mkdir(parents=True)
        weather.write_text(json.dumps({'name': 'Testville', 'latitude': 12.5, 'longitude': 34.25}))
        env = {**ENV, 'HOME': str(home), 'XDG_CONFIG_HOME': str(home / 'config'), 'LASTBOOK_MAP_OFFER': '1'}
        for args in (['place', 'Mapton'], ['status']):
            said = run(*args, data=SMALL, env=env)[1]['map_offer']
            self.assertIn('Testville', said)
            self.assertIn('Sudan', said)
            self.assertNotIn('map_offer', run(*args, data=SMALL)[1])
        (home / 'config' / 'Lastbook').mkdir(parents=True)
        (home / 'config' / 'Lastbook' / 'setup.json').write_text('{"map_offer": false}')
        self.assertNotIn('map_offer', run('status', data=SMALL, env={**env, 'LASTBOOK_MAP_OFFER': ''})[1])

    def test_the_persons_own_library_gets_its_short_path(self):
        # The skill names ~/.local/share/Lastbook/library: a command makes that link, not only the window. A library
        # named for one run (--data) is not the person's own, and gets none.
        home = TMP / 'linked'
        env = {**ENV, 'HOME': str(home), 'XDG_CONFIG_HOME': str(home / 'config'), 'XDG_DATA_HOME': str(home / 'data')}
        (home / 'config' / 'Lastbook').mkdir(parents=True)
        (home / 'config' / 'Lastbook' / 'settings.json').write_text(json.dumps({'library': str(SMALL)}))
        link = home / 'data' / 'Lastbook' / 'library'
        self.assertEqual(run('guide', data=SMALL, env=env)[0], 0)
        self.assertFalse(os.path.lexists(link))
        self.assertEqual(run('guide', data=None, env=env)[0], 0)
        self.assertEqual(os.readlink(link), str(SMALL / 'library-data'))


class Reading(unittest.TestCase):
    """read() with a stand-in engine: an article's section that is not there, and PDF pages without text."""

    def setUp(self):
        sys.path[:0] = [str(ROOT / 'app')]
        import cli
        self.cli = cli

        class Enc:
            def matched(self, doc_id, section):
                return [1] if 'treat' in section.lower() else []

            def headings(self, doc_id):
                return ['Signs', 'Treatment', 'History']

            def read(self, doc_id, section, limit):
                return None, f'text of {section or "the article"}'

        recs = {'zim:t.zim/Burn': {'id': 'zim:t.zim/Burn', 'kind': 'article'}, 'scan': {'id': 'scan', 'kind': 'pdf'}}

        class S:
            ENC = Enc()
            record = staticmethod(recs.get)
            public = staticmethod(lambda r: {'title': r['id'], 'publisher': 'Test', 'year': None, 'trust': None})
            page_texts = staticmethod(lambda r: ['Page one.', '  ', ''])
        self.S = S

    def read(self, doc_id, pages=None, section=None):
        import argparse
        return self.cli.read(self.S, argparse.Namespace(doc_id=doc_id, pages=pages, section=section))

    def test_a_section_that_is_not_there_is_an_error_naming_the_sections(self):
        self.assertEqual(self.read('zim:t.zim/Burn', section='treat')['texts'], [{'text': 'text of treat'}])
        with self.assertRaises(self.cli.Failed) as e:
            self.read('zim:t.zim/Burn', section='prevention')
        self.assertEqual(str(e.exception), "No section of zim:t.zim/Burn has a heading containing 'prevention'. Its sections: Signs; Treatment; History.")
        self.assertEqual(self.read('zim:t.zim/Burn')['texts'], [{'text': 'text of the article'}])

    def test_a_page_without_text_says_so(self):
        out = self.read('scan', pages=[1, 2])
        self.assertEqual(out['texts'][0], {'page': 1, 'text': 'Page one.'})
        self.assertEqual(out['texts'][1], {'page': 2, 'text': '', 'note': 'Page 2 has no text the engine can read: lastbook page scan 2 shows it as a picture.'})
        for pages in ([3], [2, 3]):
            with self.assertRaises(self.cli.Failed) as e:
                self.read('scan', pages=pages)
            self.assertIn('lastbook page scan', str(e.exception))

    def test_removed_arbitrary_limits_on_read_search_transcript_and_width(self):
        import argparse
        # 1. Reading >10 pages in a single call works and huge invalid ranges fail cleanly without OOM.
        many_pages = [f'Page {i} text.' for i in range(1, 16)]
        self.S.page_texts = staticmethod(lambda r: many_pages)
        out = self.cli.read(self.S, argparse.Namespace(doc_id='scan', pages=self.cli.page_list('1-15'), section=None))
        self.assertEqual(len(out['texts']), 15)
        self.assertEqual(out['texts'][-1], {'page': 15, 'text': 'Page 15 text.'})
        with self.assertRaises(self.cli.Failed) as e:
            self.cli.read(self.S, argparse.Namespace(doc_id='scan', pages=self.cli.page_list('1-999999999'), section=None))
        self.assertIn('Page 16 does not exist', str(e.exception))

        # 2. Article read returns full text by default and paginates with --offset / --limit.
        long_art = 'A' * 25000 + 'TAIL_MARKER'

        class SliceEnc:
            def matched(self, doc_id, section):
                return [0]

            def headings(self, doc_id):
                return ['Body']

            def read_slice(self, doc_id, section=None, offset=0, limit=None):
                chunk = long_art[offset:] if limit is None else long_art[offset:offset + limit]
                nxt = offset + len(chunk) if (limit is not None and offset + len(chunk) < len(long_art)) else None
                return None, chunk, len(long_art), nxt

        self.S.ENC = SliceEnc()
        full = self.cli.read(self.S, argparse.Namespace(doc_id='zim:t.zim/Burn', pages=None, section=None, offset=0, limit=None))
        self.assertEqual(full['texts'][0]['text'], long_art)
        self.assertEqual(full['total_chars'], len(long_art))
        self.assertNotIn('truncated', full)
        p1 = self.cli.read(self.S, argparse.Namespace(doc_id='zim:t.zim/Burn', pages=None, section=None, offset=0, limit=10000))
        self.assertEqual((p1['offset'], p1['truncated'], p1['next_offset']), (0, True, 10000))
        p2 = self.cli.read(self.S, argparse.Namespace(doc_id='zim:t.zim/Burn', pages=None, section=None, offset=10000, limit=20000))
        self.assertEqual((p2['offset'], 'truncated' in p2), (10000, False))
        self.assertEqual(p1['texts'][0]['text'] + p2['texts'][0]['text'], long_art)

        # 3. Full catalog notes (>300 chars) are preserved without truncation.
        long_note = 'Edition safety caveat: ' + ('N' * 400) + ' END_NOTE'
        rec = {'id': 'scan', 'kind': 'pdf', 'notes': long_note}
        self.assertEqual(self.cli.head(self.S, rec)['notes'], long_note)

        # 4. Parser accepts --limit > 20 on search and --width up to 4096 on page.
        ap = self.cli.parser()
        self.assertEqual(ap.parse_args(['search', 'water', '--limit', '35']).limit, 35)
        self.assertEqual(ap.parse_args(['page', 'manual', '1', '--width', '4096']).width, 4096)

        # 5. Transcript semantic search returns all matches above FLOOR and supports --limit + omitted reporting.
        cues = [{'t': i * 10, 'text': f'tinder step {i}'} for i in range(7)]
        sem_hits = [{'t': i * 10, 'text': f'tinder step {i}', 'sem': 0.85 - i * 0.02} for i in range(6)]

        class FakeIdx:
            def semantic(self, q, k=None, doc=None):
                return sem_hits if k is None else sem_hits[:k]

        class VidS:
            INDEX = FakeIdx()
            STOP = set()
            catalog = staticmethod(lambda: {'by_id': {'v1': {'id': 'v1', 'kind': 'video'}}})
            public = staticmethod(lambda r: {'title': 'V1', 'publisher': 'Test', 'year': None, 'trust': None, 'duration': 120})
            transcript = staticmethod(lambda vid: {'source': 'captions', 'cues': cues})

        all_sem = self.cli.transcript(VidS, argparse.Namespace(video_id='v1', query='tinder', limit=None))
        self.assertEqual((all_sem['matched_by'], len(all_sem['lines']), 'omitted' in all_sem), ('meaning', 6, False))
        lim_sem = self.cli.transcript(VidS, argparse.Namespace(video_id='v1', query='tinder', limit=2))
        self.assertEqual((lim_sem['matched_by'], len(lim_sem['lines']), lim_sem['omitted']), ('meaning', 2, 4))

    def test_search_read_returns_untruncated_page_and_accepts_long_query(self):
        long_page = 'Boiling water procedure. ' + ('Step detail. ' * 400) + 'FINAL_DOSAGE_TAIL'
        long_data = TMP / 'LongPageData'
        lib = long_data / 'library-data'
        for d in ('text', 'documents'):
            (lib / d).mkdir(parents=True, exist_ok=True)
        (lib / 'documents' / 'long.pdf').write_bytes(b'x')
        (lib / 'text' / 'longdoc.txt').write_text(long_page, encoding='utf-8')
        (lib / 'catalog.json').write_text(json.dumps([
            {'id': 'longdoc', 'kind': 'pdf', 'path': 'documents/long.pdf', 'title': 'Long Manual', 'publisher': 'WHO', 'pages': 1}
        ]))
        (lib / 'summary.json').write_text('{"resources": 1, "pdfs": 1, "pdf_pages": 1}')
        fixture.search_db(lib / 'search.sqlite', [
            ('longdoc', 'Long Manual', 'WHO', 'health', 'documents/long.pdf', 1, long_page + ' unique_tail_token_xyz')
        ])
        long_q = ('unrelated filler words ' * 15) + 'unique_tail_token_xyz'
        self.assertGreater(len(long_q), 250)
        code, out, err = run('search', long_q, '--read', '--limit', '25', data=long_data)
        self.assertEqual(code, 0, err)
        self.assertEqual(len(out['results']), 1)
        self.assertIn('FINAL_DOSAGE_TAIL', out['results'][0]['text'])
        self.assertGreater(len(out['results'][0]['text']), 4000)


class Sources(unittest.TestCase):
    """What a command showed, said where GHOST_SOURCES names a file: a line an item, for Ghost's cards."""

    @classmethod
    def setUpClass(cls):
        sys.path[:0] = [str(ROOT / 'app')]
        import cli
        cls.cli = cli

    def lines(self, file):
        return [json.loads(line) for line in file.read_text(encoding='utf-8').splitlines()]

    def test_each_item_is_a_line_added_to_the_file(self):
        cli, file = self.cli, TMP / 'said.jsonl'
        found = {'query': 'boil', 'results': [
            {'doc_id': 'manual', 'title': 'Water Manual 2019', 'publisher': 'CDC', 'kind': 'pdf', 'page': 2, 'excerpt': 'boil  it\nfor one minute ' + 'é' * 400},
            {'doc_id': 'zim:w.zim/Burn', 'title': 'Burn', 'publisher': 'Kiwix', 'kind': 'article', 'encyclopedia': 'MDWiki'},
            {'doc_id': 'video-a', 'title': 'Fire', 'publisher': '', 'kind': 'video', 't': 70.4, 'excerpt': 'Then strike the ferro rod'}]}
        cli.say_to(file, cli.shown('search', found))
        cli.say_to(file, cli.shown('read', {'doc_id': 'manual', 'title': 'Water Manual 2019', 'publisher': 'CDC', 'kind': 'pdf', 'pages': 2,
                                            'texts': [{'page': 2, 'text': 'Page two: boil it for one minute.'}]}))
        cli.say_to(file, cli.shown('search', {'query': 'zzz', 'results': []}))   # nothing shown: nothing said
        cli.say_to(file, cli.shown('status', {'version': '1'}))
        said = self.lines(file)
        self.assertEqual(len(said), 4)
        text = said[0].pop('text')
        self.assertEqual(said[0], {'app': 'lastbook', 'id': 'read:manual:2', 'how': 'listed', 'title': 'Water Manual 2019, p. 2', 'from': 'CDC'})
        self.assertTrue(text.startswith('boil it for one minute é') and len(text) == cli.SOURCES_TEXT, text)
        self.assertEqual(said[1], {'app': 'lastbook', 'id': 'zim:w.zim/Burn', 'how': 'listed', 'title': 'Burn', 'from': 'MDWiki'})   # no words: no `text`
        self.assertEqual(said[2], {'app': 'lastbook', 'id': 'watch:video-a:70', 'how': 'listed', 'title': 'Fire (1:10)', 'text': 'Then strike the ferro rod'})
        self.assertEqual(said[3], {'app': 'lastbook', 'id': 'read:manual:2', 'how': 'read', 'title': 'Water Manual 2019, p. 2', 'from': 'CDC',
                                   'text': 'Page two: boil it for one minute.'})
        many = {'results': [{'doc_id': f'd{i}', 'title': 'T', 'kind': 'html'} for i in range(60)]}
        self.assertEqual(len(cli.shown('search', many)), cli.SOURCES_MOST)
        cli.say_to(TMP / 'no-such-folder' / 'said.jsonl', cli.shown('search', found))   # cannot be written: no error

    def test_the_commands_say_what_they_show_only_where_asked(self):
        file = TMP / 'asked.jsonl'
        env = {**ENV, 'GHOST_SOURCES': str(file)}
        asked = [('search', 'boil'), ('read', 'manual', '--pages', '1-2'), ('read', 'web'), ('transcript', 'video-a'),
                 ('place', 'mapton', '--nearby', 'hospital'), ('guide',), ('guide', 'hurt'), ('status',), ('open', 'manual', '--dry-run')]
        for args in asked:
            code, out, err = run(*args, data=SMALL, env=env)
            self.assertEqual(code, 0, err)
            self.assertEqual(run(*args, data=SMALL)[1], out, args)   # the answer is the same, asked or not
        said = self.lines(file)
        self.assertTrue(all(s['app'] == 'lastbook' and s['id'] and s['title'] and 'at' not in s for s in said))
        guides = sum(1 for p in (ROOT / 'content' / 'topics').glob('*.json'))
        self.assertEqual([(s['how'], s['id']) for s in said if not s['id'].startswith('guide:') or s['how'] == 'read'],
                         [('listed', 'read:manual:2'), ('read', 'read:manual:1'), ('read', 'read:manual:2'), ('read', 'web'), ('read', 'video-a'),
                          ('listed', 'map:-8.5,115.25,Mapton'), ('listed', said[6]['id']), ('listed', said[7]['id']), ('listed', said[8]['id']),
                          ('read', 'guide:hurt')])
        self.assertEqual((said[6]['title'], said[6]['from'], said[6]['text']), ('RS Mapton', 'Map', 'Hospital · 0.44 km north of Mapton'))
        self.assertEqual(len([s for s in said if s['how'] == 'listed' and s['id'].startswith('guide:')]), guides)
        self.assertEqual((said[4]['title'], said[4]['from'], said[4]['text']), ('Fire', 'Test', 'Gather dry tinder first Then strike the ferro rod'))
        # An id is what `open` takes, as one argument.
        for s in said[:5]:
            self.assertEqual(run('open', s['id'], '--dry-run', data=SMALL)[0], 0, s['id'])
        self.assertFalse([p for p in TMP.rglob('*.jsonl') if p not in (file, TMP / 'said.jsonl')])   # not asked: nothing written


class Shipped(unittest.TestCase):
    def test_help_skill_and_package_name_every_command(self):
        sys.path[:0] = [str(ROOT / 'app')]
        import cli
        commands = set(cli.COMMANDS)
        rust = (ROOT / 'native' / 'src' / 'cli.rs').read_text(encoding='utf-8')
        listed = rust.split('const ENGINE: &[&str] = &[', 1)[1].split(']', 1)[0]
        self.assertEqual({c.strip(' "') for c in listed.split(',')}, commands)
        skill = (ROOT / 'skills' / 'lastbook' / 'SKILL.md').read_text(encoding='utf-8')
        for c in commands - {'index'}:   # the index builds itself: nothing an agent runs
            self.assertIn(f'lastbook {c} ', skill, c)
        pkgbuild = (ROOT / 'packaging' / 'arch' / 'PKGBUILD').read_text(encoding='utf-8')
        self.assertIn('app/cli.py', pkgbuild)


class Empathy(unittest.TestCase):
    """Ghost E2B empathy: self-healing `Try:` errors, explicit empty states, pagination hints, and ANSI-free output."""

    def test_wrong_commands_and_bad_args_always_emit_one_line_try_hints(self):
        cases = (
            (['find', 'burn'], 'Try: lastbook search'),
            (['query', 'burn'], 'Try: lastbook search'),
            (['ask', 'boil water'], 'Try: lastbook search "<question>" --read'),
            (['show', 'manual'], 'Try: lastbook read'),
            (['guides'], 'Try: lastbook guide'),
            (['list'], 'Try: lastbook guide'),
            (['map', 'Mapton'], 'Try: lastbook place'),
            (['doctor'], 'Try: lastbook status'),
            (['frobnicate'], 'Try: lastbook --help'),
            (['search'], 'Try: lastbook search'),
            (['search', 'x', '--kind', 'book'], 'Try: lastbook search'),
            (['read'], 'Try: lastbook read'),
            (['read', 'nope'], 'Try: lastbook search'),
            (['read', 'video-a'], 'Try: lastbook transcript video-a'),
            (['read', 'manual', '--pages', '3'], 'Try: lastbook read manual --pages 1-2'),
            (['page', 'web', '1'], 'Try: lastbook read web'),
            (['page', 'manual', '3'], 'Try: lastbook page manual 2'),
            (['transcript', 'manual'], 'Try: lastbook search'),
            (['guide', 'nope'], 'Try: lastbook guide'),
            (['guide', 'hurt', 'extra'], 'Try: lastbook guide'),
            (['place', 'mapton', '--nearby', 'castle'], 'Try: lastbook place'),
            (['place', '91,10'], 'Try: lastbook place'),
            (['open', 'manual', 'two'], 'Try: lastbook open manual 1 --dry-run'),
        )
        for args, needle in cases:
            code, out, err = run(*args, data=SMALL)
            self.assertEqual((code, out), (1, None), (args, err))
            self.assertEqual(len(err.strip().splitlines()), 1, (args, err))
            self.assertNotIn('\x1b', err, (args, err))
            self.assertIn(needle, err, (args, err))

    def test_empty_states_and_pagination_emit_explicit_hints_without_ansi(self):
        # Empty search and limit-reached search.
        code, empty_s, err = run('search', 'zzzqqqxxx', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(empty_s['results'], [])
        self.assertIn('No matches (0)', empty_s['hint'])

        code, capped_s, err = run('search', 'boil', '--limit', '1', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertIn('Showing 1 results', capped_s['hint'])

        # Partial PDF read suggests next page.
        code, p1, err = run('read', 'manual', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertIn('Showing 1 of 2 pages', p1['hint'])
        self.assertIn('lastbook read manual --pages 2', p1['hint'])

        # Empty place and covered empty nearby.
        code, no_place, err = run('place', 'zzzqqqxxx', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(no_place['places'], [])
        self.assertIn('No places found (0)', no_place['hint'])

        code, no_police, err = run('place', 'mapton', '--nearby', 'police', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(no_police['nearby'], [])
        self.assertIn('No police found', no_police['hint'])

        # Transcript empty query match and --limit omitted hint.
        code, no_tx, err = run('transcript', 'video-a', '--query', 'zzzqqqxxx', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(no_tx['lines'], [])
        self.assertIn('No transcript lines matched', no_tx['hint'])

        code, lim_tx, err = run('transcript', 'video-a', '--limit', '1', data=SMALL)
        self.assertEqual((code, err), (0, ''))
        self.assertEqual(lim_tx['omitted'], 1)
        self.assertIn('Showing 1 of 2 lines', lim_tx['hint'])

        # Non-TTY stdout has zero ANSI escapes.
        proc = subprocess.run([sys.executable, '-B', str(ROOT / 'app' / 'cli.py'), '--data', str(SMALL), 'status'],
                              capture_output=True, text=True, env=ENV, stdin=subprocess.DEVNULL)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertNotIn('\x1b', proc.stdout)
        self.assertTrue(json.loads(proc.stdout)['counts']['documents'] == 3)


def tearDownModule():
    shutil.rmtree(TMP, ignore_errors=True)


if __name__ == '__main__':
    unittest.main()
