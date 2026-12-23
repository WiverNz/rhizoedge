#!/usr/bin/env python3
"""Tests of scripts/cloud_token.py."""
import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cloud_token  # noqa: E402


class CloudToken(unittest.TestCase):
    def run_it(self, *args):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(cloud_token.main(list(args)), 0)
        return out.getvalue()

    def test_created_once_kept_and_never_printed(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'secrets' / 'cloud.env'
            said = self.run_it('--path', str(path))
            self.assertIn('created', said)
            text = path.read_text(encoding='utf-8')
            token = text.splitlines()[1].split('=', 1)[1]
            self.assertGreaterEqual(len(token), 40)
            self.assertNotIn(token, said)
            self.assertTrue(cloud_token.complete(path))
            self.assertIn('kept', self.run_it('--path', str(path)))
            self.assertEqual(path.read_text(encoding='utf-8'), text)
            self.run_it('--path', str(path), '--rotate')
            self.assertNotEqual(path.read_text(encoding='utf-8'), text)
            self.assertNotIn('\r', path.read_text(encoding='utf-8'))

    def test_the_database_password_is_made_once_and_matches_its_url(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'cloud.env'
            said = self.run_it('--path', str(path))
            db = path.with_name('postgres.env')
            lines = dict(l.split('=', 1) for l in db.read_text(encoding='utf-8').splitlines() if '=' in l)
            password = lines['POSTGRES_PASSWORD']
            self.assertGreaterEqual(len(password), 40)
            self.assertEqual(lines['RHIZO_CLOUD__DATABASE_URL'], f'postgres://rhizo:{password}@postgres:5432/rhizo')
            self.assertNotIn(password, said)
            before = db.read_text(encoding='utf-8')
            self.run_it('--path', str(path), '--rotate')
            self.assertEqual(db.read_text(encoding='utf-8'), before, 'rotation keeps the database password')

    def test_a_half_written_file_is_replaced(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / 'cloud.env'
            path.write_text('RHIZO_CLOUD__API_TOKEN=a\n', encoding='utf-8')
            self.assertFalse(cloud_token.complete(path))
            self.assertIn('created', self.run_it('--path', str(path)))


if __name__ == '__main__':
    unittest.main()
