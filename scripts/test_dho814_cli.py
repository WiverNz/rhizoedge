"""DHO814 CLI argument and analysis tests. No USB access."""
import contextlib
import importlib.util
import io
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('dho', Path(__file__).with_name('dho814_cli.py'))
dho = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dho)


class CliTests(unittest.TestCase):
    def bad(self, args):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            dho.parse(args)

    def test_boot_profile_covers_one_second_with_pretrigger(self):
        a = dho.parse(['capture', '--profile', 'gpio5-boot'])
        self.assertEqual((a.channels, a.trigger, a.trigger_source, a.mdepth), ([1, 2], 'rising', '2', '10M'))
        self.assertAlmostEqual(10 * a.time_per_div, 1.0)
        self.assertAlmostEqual(a.pre_s, 0.1)
        self.assertGreaterEqual(a.timeout_s, 60)

    def test_glitch_profile_triggers_on_gpio_threshold(self):
        a = dho.parse(['capture', '--profile', 'gpio5-glitch', '--pulse-v', '0.5'])
        self.assertEqual((a.channels, a.trigger_source, a.trigger_v), ([1], '1', 0.5))

    def test_invalid_arguments(self):
        for args in (['capture', '--channels', '5'], ['capture', '--channels', '1,1'], ['capture', '--pre-s', '1'],
                     ['capture', '--time-per-div', '0.001', '--trigger', 'rising', '--pre-s', '0.02'],
                     ['capture', '--probe', '0'], ['capture', '--timeout-s', 'nan'], ['analyze'],
                     ['idn', 'somedir'], ['capture', '--mdepth', '2M']):
            with self.subTest(args=args):
                self.bad(args)

    def test_analysis_matches_picoscope_semantics(self):
        v = [0, 0, 1, 1, 0, 1, 0, 0, 1]
        a = dho.analyze(v, 1e-6, 0.5)
        self.assertEqual(a['pulse_count'], 3)
        self.assertEqual([p['observed_width_s'] for p in a['pulses']][:2], [2e-6, 1e-6])
        self.assertTrue(a['pulses'][-1]['right_censored'])
        self.assertIsNone(a['pulses'][-1]['width_s'])
        self.assertAlmostEqual(a['max_pulse_width_s'], 2e-6)
        first_high = dho.analyze([1, 0], 1, 0.5)['pulses'][0]
        self.assertTrue(first_high['left_censored'])

    def test_clip_flag(self):
        self.assertTrue(dho.analyze([0, 6], 1, 0.5, -2, 6)['clipped'])
        self.assertFalse(dho.analyze([0, 5.9], 1, 0.5, -2, 6)['clipped'])

    def test_transport_resolution_prefers_lan_with_usb_fallback(self):
        usb = 'USB0::0x1AB1::0x044D::SN1::INSTR'
        a = dho.parse(['idn', '--lan-host', '10.0.0.5', '--usb-serial', 'SN1', '--transport', 'auto'])
        self.assertEqual(dho.candidates(a), [('lan', 'TCPIP::10.0.0.5::INSTR'), ('usb', usb)])
        a = dho.parse(['idn', '--usb-serial', 'SN1', '--transport', 'auto'])
        a.lan_host = None
        self.assertEqual(dho.candidates(a), [('usb', usb)])
        a = dho.parse(['idn', '--lan-host', '10.0.0.5', '--usb-serial', 'SN1', '--transport', 'usb'])
        self.assertEqual(dho.candidates(a), [('usb', usb)])
        a = dho.parse(['idn', '--resource', 'TCPIP::h::INSTR'])
        self.assertEqual(dho.candidates(a), [('lan', 'TCPIP::h::INSTR')])
        a = dho.parse(['idn', '--transport', 'lan'])
        a.lan_host = None
        with self.assertRaises(RuntimeError):
            dho.candidates(a)
        a.transport = 'bogus'
        self.bad(['idn', '--transport', 'bogus'])

    def test_raw_download_uses_record_length_chunks_and_rejects_short_blocks(self):
        class Inst:
            def __init__(self, short=False, empty_first=0):
                self.short, self.empty, self.range = short, empty_first, None
            def query_binary_values(self, *a, **k):
                if k['datatype'] == 'B':  # the screen read that must come before RAW
                    return [0]
                if self.empty:
                    self.empty -= 1
                    return dho.array.array('H')
                lo, hi = self.range
                n = hi - lo + 1 - (1 if self.short and lo > 1 else 0)
                return k['container'](range(lo, lo + n))

        class Fake:
            def __init__(self, inst):
                self.inst, self.cmds = inst, []
            def w(self, c):
                self.cmds.append(c)
                if c.startswith(':WAVeform:STARt'):
                    self.inst.range = (int(c.split()[1]), None)
                if c.startswith(':WAVeform:STOP'):
                    self.inst.range = (self.inst.range[0], int(c.split()[1]))
            def q(self, c):
                # Preamble 'points' (100) deliberately differs from the record (2500), as on the real DHO814.
                return {':WAVeform:PREamble?': '1,2,100,1,1e-7,-1e-4,0,1e-3,-100,32768',
                        ':ACQuire:MDEPth?': '2.5000E+03'}[c]

        orig_sleep = dho.time.sleep
        dho.time.sleep = lambda s: None
        try:
            f = Fake(Inst(empty_first=2))
            pre, raw = dho.read_channel(f, 1, 1000)
            self.assertEqual((len(raw), raw[0], raw[-1], pre['record_points'], pre['empty_read_retries']), (2500, 1, 2500, 2500, 2))
            self.assertLess(f.cmds.index(':WAVeform:MODE NORMal'), f.cmds.index(':WAVeform:MODE RAW'))
            self.assertIn(':WAVeform:STOP 2500', f.cmds)
            with self.assertRaises(RuntimeError):
                dho.read_channel(Fake(Inst(short=True)), 1, 1000)
        finally:
            dho.time.sleep = orig_sleep

    def test_measure_only_queries_and_rejects_invalid_values(self):
        sent = []

        class Scope:
            def q(self, cmd):
                sent.append(cmd)
                if cmd.startswith(':MEASure:ITEM? VMAX,CHANnel1'):
                    return '3.29'
                if cmd.startswith(':MEASure:ITEM?'):
                    return '9.9E37'
                return '0'

            def w(self, cmd):
                raise AssertionError('measure must not write ' + cmd)

            def settings(self, channels=(1, 2, 3, 4)):
                return {f'ch{n}': {'display': '1' if n == 1 else '0', 'probe': '10'} for n in channels}

            def errors(self):
                return []

            def close(self):
                pass

        orig = dho.connect
        dho.connect = lambda a, res=None: (Scope(), 'RIGOL TECHNOLOGIES,DHO814,X,00.01.05', ['RIGOL TECHNOLOGIES', 'DHO814', 'X', '00.01.05'])
        try:
            r = dho.measure(dho.parse(['measure']))
        finally:
            dho.connect = orig
        self.assertEqual(r['status'], 'READY')
        self.assertEqual([c['channel'] for c in r['channels']], [1])
        self.assertEqual(r['channels'][0]['items']['VMAX'], 3.29)
        self.assertIsNone(r['channels'][0]['items']['VMIN'])
        self.assertTrue(all(c.split()[0].endswith('?') for c in sent), sent)

    def test_usbipd_parser_selects_only_rigol(self):
        out = ('Connected:\nBUSID  VID:PID    DEVICE    STATE\n'
               '3-2    10c4:ea60  Silicon Labs CP210x USB to UART Bridge (COM5)  Attached\n'
               '5-1    1ab1:044d  USB Test and Measurement Device (IVI)  Shared\n\nPersisted:\n')
        orig = dho.subprocess.run
        dho.subprocess.run = lambda *a, **k: type('R', (), dict(stdout=out))()
        try:
            rows, err = dho.usbipd_rows()
        finally:
            dho.subprocess.run = orig
        self.assertEqual(rows, [dict(busid='5-1', state='Shared', device='USB Test and Measurement Device (IVI)')])


if __name__ == '__main__':
    unittest.main()
