#!/usr/bin/env python3
"""Read-only SEN0601 Modbus RTU reader for a PC RS485 adapter (FIT0737).

Sends only function 0x03 (read holding registers 0x0000-0x0002) to one address:
moisture (/10 %), temperature (signed, /10 degC), EC (uS/cm), per the DFRobot
SEN0601 register reference. Never writes registers (address/baud changes are out
of scope). Values are manufacturer-scaled and uncalibrated.

Exit codes: 0 all reads valid, 11 port missing, 21 no/invalid response, 23 invalid args.
"""
import argparse
import datetime as dt
import json
import os
import struct
import sys
import time

OK, NOT_CONNECTED, FAILED, INVALID = 0, 11, 21, 23


def crc16(data: bytes) -> int:
    crc = 0xFFFF
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = (crc >> 1) ^ 0xA001 if crc & 1 else crc >> 1
    return crc


def request(address: int) -> bytes:
    body = struct.pack('>BBHH', address, 0x03, 0x0000, 3)
    return body + struct.pack('<H', crc16(body))


def decode(address: int, frame: bytes) -> dict:
    """Validate a function-03 response for 3 registers and return scaled values."""
    if len(frame) != 11:
        raise ValueError(f'expected 11 bytes, got {len(frame)}')
    if struct.unpack('<H', frame[-2:])[0] != crc16(frame[:-2]):
        raise ValueError('CRC mismatch')
    if frame[0] != address or frame[1] != 0x03 or frame[2] != 6:
        raise ValueError(f'unexpected header {frame[:3].hex(" ")}')
    moisture, temperature, ec = struct.unpack('>HhH', frame[3:9])
    return dict(moisture_percent=moisture / 10, temperature_c=temperature / 10, ec_us_cm=ec)


def read_once(port, address: int, timeout_s: float) -> dict:
    req = request(address)
    port.reset_input_buffer()
    port.write(req)
    port.flush()
    deadline, frame = time.monotonic() + timeout_s, b''
    while len(frame) < 11 and time.monotonic() < deadline:
        frame += port.read(11 - len(frame))
    rec = dict(utc=dt.datetime.now(dt.timezone.utc).isoformat(timespec='milliseconds'),
               request=req.hex(' '), response=frame.hex(' '))
    try:
        rec.update(valid=True, **decode(address, frame))
    except ValueError as e:
        rec.update(valid=False, error=str(e) if frame else f'no response within {timeout_s:g} s')
    return rec


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--port', required=True, help='e.g. /dev/ttyUSB1 (WSL) or COM7 (Windows)')
    p.add_argument('--address', type=int, default=1, help='Modbus address 1-254 (factory default 1)')
    p.add_argument('--baud', type=int, default=9600, choices=[2400, 4800, 9600])
    p.add_argument('--count', type=int, default=3, help='Number of reads')
    p.add_argument('--interval-s', type=float, default=2.0)
    p.add_argument('--timeout-s', type=float, default=0.5)
    p.add_argument('--output', help='Write the JSON result to this file as well')
    a = p.parse_args(argv)
    if not 1 <= a.address <= 254 or not 1 <= a.count <= 1000 or a.interval_s < 0 or a.timeout_s <= 0:
        p.error('address 1-254, count 1-1000, interval >= 0, timeout > 0')
    try:
        import serial
    except ImportError:
        print('pyserial missing: sudo apt install python3-serial (or pip install pyserial)', file=sys.stderr)
        return NOT_CONNECTED
    if not a.port.upper().startswith('COM') and not os.path.exists(a.port):
        print(f'{a.port} does not exist (adapter not attached?)', file=sys.stderr)
        return NOT_CONNECTED
    result = dict(sensor='DFRobot SEN0601', adapter='RS485 serial', port=a.port, address=a.address,
                  serial=f'{a.baud} 8N1', registers='0x0000-0x0002 function 03', calibrated=False, reads=[])
    with serial.Serial(a.port, a.baud, bytesize=8, parity='N', stopbits=1, timeout=0.05) as port:
        for i in range(a.count):
            if i:
                time.sleep(a.interval_s)
            rec = read_once(port, a.address, a.timeout_s)
            result['reads'].append(rec)
            print(json.dumps(rec), file=sys.stderr, flush=True)
    result['valid_reads'] = sum(r['valid'] for r in result['reads'])
    code = OK if result['valid_reads'] == a.count else FAILED
    result['exit_code'] = code
    text = json.dumps(result, indent=2)
    print(text)
    if a.output:
        with open(a.output, 'w', encoding='utf-8', newline='\n') as f:
            f.write(text + '\n')
    return code


if __name__ == '__main__':
    sys.exit(main())
