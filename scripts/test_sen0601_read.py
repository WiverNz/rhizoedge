#!/usr/bin/env python3
"""SEN0601 reader framing tests. No serial port access."""
import importlib.util
import struct
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('sen0601_read', Path(__file__).with_name('sen0601_read.py'))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)


def response(addr, moisture, temperature, ec):
    body = struct.pack('>BBBHhH', addr, 3, 6, moisture, temperature, ec)
    return body + struct.pack('<H', m.crc16(body))


class Sen0601Test(unittest.TestCase):
    def test_request_matches_dfrobot_example(self):
        self.assertEqual(m.request(1).hex(' '), '01 03 00 00 00 03 05 cb')

    def test_decode_scales_and_signs(self):
        self.assertEqual(m.decode(1, response(1, 356, -52, 812)),
                         dict(moisture_percent=35.6, temperature_c=-5.2, ec_us_cm=812))

    def test_rejects_bad_crc_address_and_length(self):
        good = response(1, 1, 2, 3)
        with self.assertRaisesRegex(ValueError, 'CRC'):
            m.decode(1, good[:-1] + bytes([good[-1] ^ 1]))
        with self.assertRaisesRegex(ValueError, 'header'):
            m.decode(2, good)
        with self.assertRaisesRegex(ValueError, '11 bytes'):
            m.decode(1, good[:-1])


if __name__ == '__main__':
    unittest.main()
