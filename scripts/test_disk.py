#!/usr/bin/env python3
"""disk.py trims abandoned build output and keeps what the next build reuses."""
import json
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import disk  # noqa: E402

DAY = 86400


def unit(profile, package, digest, *, profile_hash, age, features='["std"]', path=1,
         deps_variant=0, size=1000, fingerprint=True):
    """One unit in Cargo's build/<package>/<hash>/ layout, `age` seconds old."""
    folder = profile / 'build' / package / digest
    (folder / 'out').mkdir(parents=True)
    (folder / 'out' / f'lib{package}-{digest}.rlib').write_bytes(b'x' * size)
    if fingerprint:
        (folder / 'fingerprint').mkdir()
        (folder / 'fingerprint' / f'lib-{package}.json').write_text(json.dumps({
            'rustc': 1, 'features': features, 'target': 7, 'profile': profile_hash, 'path': path,
            'deps': [[deps_variant]], 'rustflags': [], 'config': 3, 'compile_kind': 0}))
    stamp = time.time() - age
    for root, _, files in os.walk(folder):
        for name in files:
            os.utime(os.path.join(root, name), (stamp, stamp))
    return folder


class Trim(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.target = Path(self.tmp.name)
        self.debug = self.target / 'debug'

    def tearDown(self):
        self.tmp.cleanup()

    def current(self):
        return {p[0].relative_to(self.debug).as_posix() for ok, _, _, p in disk.pieces(self.debug) if ok}

    def test_an_abandoned_profile_goes_and_the_current_one_stays(self):
        unit(self.debug, 'serde', 'old', profile_hash=1, age=3 * DAY)
        unit(self.debug, 'tokio', 'old', profile_hash=1, age=3 * DAY)
        unit(self.debug, 'serde', 'new', profile_hash=2, age=DAY)
        unit(self.debug, 'tokio', 'new', profile_hash=2, age=60)
        self.assertEqual(self.current(), {'build/serde/new', 'build/tokio/new'})

    def test_after_switching_back_both_profiles_stay(self):
        # Fresh units are not rebuilt, so their times say nothing about use:
        # when the older profile is in use again, nothing tells the two apart,
        # and both stay rather than the one in use going.
        unit(self.debug, 'serde', 'in-use', profile_hash=2, age=10 * DAY)
        unit(self.debug, 'tokio', 'in-use', profile_hash=2, age=10 * DAY)
        unit(self.debug, 'serde', 'tried', profile_hash=1, age=3 * DAY)
        unit(self.debug, 'tokio', 'edited', profile_hash=2, age=60)
        self.assertEqual(self.current(), {'build/serde/in-use', 'build/tokio/in-use',
                                          'build/serde/tried', 'build/tokio/edited'})

    def test_proc_macro_profile_and_dependency_variants_both_stay(self):
        unit(self.debug, 'displaydoc', 'normal', profile_hash=2, age=100)
        unit(self.debug, 'displaydoc', 'host', profile_hash=9, age=200)  # build-override
        unit(self.debug, 'quote', 'host', profile_hash=9, age=300)        # 9 wins here
        unit(self.debug, 'either', 'a', profile_hash=2, age=100, deps_variant=1)
        unit(self.debug, 'either', 'b', profile_hash=2, age=400, deps_variant=2)
        unit(self.debug, 'syn', 'v1', profile_hash=2, age=500, path=1)
        unit(self.debug, 'syn', 'v2', profile_hash=2, age=50, path=2)
        self.assertEqual(self.current(), {'build/displaydoc/normal', 'build/displaydoc/host',
                                          'build/quote/host', 'build/either/a', 'build/either/b',
                                          'build/syn/v1', 'build/syn/v2'})

    def test_a_unit_without_fingerprint_is_not_current(self):
        unit(self.debug, 'hub', 'orphan', profile_hash=2, age=10, fingerprint=False)
        self.assertEqual(self.current(), set())

    def test_trim_never_removes_current_units_even_above_the_limit(self):
        keep = unit(self.debug, 'dep', 'cur', profile_hash=2, age=30 * DAY, size=4000)
        unit(self.debug, 'dep', 'old', profile_hash=1, age=40 * DAY, size=4000)
        unit(self.debug, 'other', 'cur', profile_hash=2, age=60, size=10)
        stale = self.debug / 'incremental' / 'hub-abc'
        stale.mkdir(parents=True)
        (stale / 's-1').write_bytes(b'x' * 4000)
        os.utime(stale / 's-1', (time.time() - 5 * DAY,) * 2)
        limit, disk.TARGET_GB, disk.GB = disk.TARGET_GB, 1, 1000  # a 1000-byte "GB"
        try:
            disk.trim_target(self.target)
        finally:
            disk.TARGET_GB, disk.GB = limit, 1 << 30
        self.assertTrue(keep.exists())
        self.assertFalse((self.debug / 'build/dep/old').exists())
        self.assertFalse(stale.exists())
        self.assertTrue((self.debug / 'build/other/cur').exists())


if __name__ == '__main__':
    unittest.main()
