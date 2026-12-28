#!/usr/bin/env python3
"""The change-impact summary classifies paths as the audit does (section 2)."""
import importlib.util
import pathlib
import unittest

spec = importlib.util.spec_from_file_location(
    'change_impact', pathlib.Path(__file__).resolve().parent / 'change-impact.py')
ci = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci)


class Categories(unittest.TestCase):
    def test_first_rule_wins(self):
        for path, code in [
            ('ui/rhizo-ui/src/locales/en.json', 'L'),
            ('ui/rhizo-ui/src/locales/features/scales.json', 'L'),
            ('ui/rhizo-ui/src/features/energy/messages.json', 'L'),
            ('Cargo.lock', 'G'),
            ('.sqlx/query-1.json', 'G'),
            ('docs/wiring/current-bench-state.json', 'W'),
            ('docs/hardware/catalog.json', 'D'),
            ('crates/hub/README.md', 'D'),
            ('crates/hub/src/api/scales_tests.rs', 'T'),
            ('firmware/node-app/tests/board_resources.rs', 'T'),
            ('test/fixtures/protocol/valid/x.json', 'T'),
            ('scripts/test_release.py', 'T'),
            ('crates/hub/src/notify/isolation.rs', 'T'),
            ('crates/hub/src/api/testsupport.rs', 'T'),
            ('firmware/node-app/src/fakes.rs', 'T'),
            ('firmware/node-app/src/isolation.rs', 'I'),
            ('crates/hub/src/api/server.rs', 'I'),
            ('ui/rhizo-ui/style.css', 'I'),
            ('migrations/hub/0001_initial.sql', 'I'),
            ('scripts/check.py', 'O'),
            ('ui/rhizo-ui/Caddyfile', 'O'),
            ('crates/hub/Cargo.toml', 'O'),
        ]:
            self.assertEqual(ci.category(path), code, path)

    def test_packages_and_summary(self):
        self.assertEqual(ci.package('crates/hub/src/main.rs'), 'crates/hub')
        self.assertEqual(ci.package('ui/rhizo-ui/src-tauri/src/main.rs'), 'ui/rhizo-ui/src-tauri')
        self.assertIsNone(ci.package('docs/x.md'))
        text = ci.summary(['crates/hub/src/api/server.rs', 'migrations/hub/0001_initial.sql',
                           'docs/protocol/mqtt-v1.md'])
        self.assertIn('Central hotspots touched', text)
        self.assertIn('crates/hub/src/api/server.rs', text)
        self.assertRegex(text, r'Schema changed\s+yes')
        self.assertRegex(text, r'Protocol reference changed\s+yes')


if __name__ == '__main__':
    unittest.main()
