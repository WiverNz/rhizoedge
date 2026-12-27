#!/usr/bin/env python3
"""scripts/broker-accounts.py builds the account list as gen-mosquitto-passwd.sh does.

The docker steps were run against throwaway brokers (docs/operations/local-bench.md);
these tests cover the rules that decide what goes into the file.
"""
import importlib.util
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location('broker_accounts', Path(__file__).with_name('broker-accounts.py'))
ba = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ba)


def env(text: str) -> dict:
    with tempfile.TemporaryDirectory() as d:
        p = Path(d) / '.env'
        p.write_text(text, encoding='utf-8')
        return ba.read_env(p)


class Accounts(unittest.TestCase):
    def test_hub_nodes_and_home_assistant_in_the_order_of_the_generator(self):
        e = env('MQTT_USERNAME=rhizo-hub\nMQTT_PASSWORD="h"\nNODE_IDS=node-01, node-86d3d4\n'
                'RHIZO_NODE_01_PASSWORD=a\nRHIZO_NODE_86D3D4_PASSWORD=\'b\'\nHOMEASSISTANT_MQTT_PASSWORD=c\n')
        self.assertEqual(ba.accounts(e), [('rhizo-hub', 'h'), ('node-01', 'a'), ('node-86d3d4', 'b'), ('homeassistant', 'c')])

    def test_the_last_line_wins_and_comments_are_ignored(self):
        e = env('# MQTT_USERNAME=x\nMQTT_USERNAME=a\nMQTT_USERNAME=b\n')
        self.assertEqual(e['MQTT_USERNAME'], 'b')

    def test_a_missing_or_placeholder_password_is_refused(self):
        for text in ('MQTT_USERNAME=h\nMQTT_PASSWORD=change-me\n',
                     'MQTT_USERNAME=h\nMQTT_PASSWORD=p\nNODE_IDS=node-01\n'):
            with self.assertRaises(ba.Failure):
                ba.accounts(env(text))

    def test_bad_or_repeated_node_ids_are_refused(self):
        for ids in ('Node-01', 'node-01,node-01', 'h', 'node_01', '-node'):
            with self.assertRaises(ba.Failure, msg=ids):
                ba.accounts(env(f'MQTT_USERNAME=h\nMQTT_PASSWORD=p\nNODE_IDS={ids}\n'
                                'RHIZO_NODE_01_PASSWORD=x\nRHIZO_H_PASSWORD=x\n'))

    def test_password_variable_matches_node_accounts_sh(self):
        self.assertEqual(ba.password_var('battery-node-01'), 'RHIZO_BATTERY_NODE_01_PASSWORD')

    def test_every_probe_topic_is_allowed_by_the_acl(self):
        self.assertEqual(ba.probe_topic('rhizo-hub', 'rhizo-hub'), 'rhizo/v1/health/broker')
        self.assertEqual(ba.probe_topic('homeassistant', 'rhizo-hub'), 'homeassistant/status')
        self.assertEqual(ba.probe_topic('node-01', 'rhizo-hub'), 'rhizo/v1/nodes/node-01/accounts-check')


class InPlace(unittest.TestCase):
    def test_the_inode_stays(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / 'passwd'
            p.write_bytes(b'old contents that are longer\n')
            before = p.stat().st_ino
            ba.write_in_place(p, b'new\n')
            self.assertEqual(p.read_bytes(), b'new\n')
            self.assertEqual(p.stat().st_ino, before)


if __name__ == '__main__':
    unittest.main()
