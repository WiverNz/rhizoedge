#!/usr/bin/env python3
"""RIGOL DHO814 SCPI acquisition from WSL (pyvisa-py over USBTMC, or LAN).

Writes the same evidence layout as picoscope_cli.py (metadata.json with
captures[]/analysis, capture-NNNN.csv sample_index/offset_s/... columns) plus
lossless raw WORD samples and the instrument preamble. Analysis is a direct port
of PicoScopeWindows.cs MathUtil.Analyze so results are comparable.
"""
import argparse
import array
import csv
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from shared.rhizo_lock import try_lock  # noqa: E402  (shared by both scopes)

ROOT = Path(__file__).resolve().parents[2]
VIDPID = '1ab1:044d'
DEFAULT_USB_SERIAL = 'DHO8A283109007'
BACKEND = 'rigol-dho814-scpi'
H_DIVS, V_DIVS = 10, 8
MDEPTHS = ['AUTO', '1k', '10k', '100k', '1M', '10M', '25M', '50M']

# Exit codes shared with the PicoScope tooling where meanings coincide.
OK, NOT_CONNECTED, MULTIPLE, NOT_SHARED, FAIL, TIMEOUT, INVALID = 0, 11, 16, 18, 21, 22, 23


def utc():
    return datetime.now(timezone.utc).isoformat(timespec='milliseconds').replace('+00:00', 'Z')


def report(result, as_json):
    if as_json:
        print(json.dumps(result, indent=2))
    else:
        print(f"{result['status']} [{BACKEND}]: {result.get('message') or result.get('idn', '')}")
        for c in result.get('captures', []):
            for ch in c.get('channels', []):
                a = ch['analysis']
                print(f"CH{ch['channel']}: samples={ch['sample_count']} dt={ch['sample_interval_s']:.4g}s "
                      f"pre={ch['pretrigger_s']:.4g}s min/max={a['min_v']:.4g}/{a['max_v']:.4g} V "
                      f"pulses>{c['pulse_threshold_v']}V={a['pulse_count']} max_width={a['max_pulse_width_s']} s "
                      f"scale_check={ch.get('scale_check', {}).get('ok')}")
        if result.get('evidence_directory'):
            print(f"Evidence: {result['evidence_directory']}")
    return result['exit_code']


# ---------------------------------------------------------------- analysis
def analyze(volts, interval, threshold, clip_lo=None, clip_hi=None):
    """Port of MathUtil.Analyze: >threshold regions, censored at boundaries."""
    if not volts or interval <= 0:
        raise ValueError('Nonempty samples and positive interval required.')
    a = dict(min_v=None, max_v=None, peak_to_peak_v=None, max_pulse_width_s=None, pulse_count=0,
             pulses=[], clipped=False, lost_data=False, valid_sample_count=len(volts))
    n = len(volts)

    def add(start, end, right):
        p = dict(start_sample=start, end_sample=end, start_offset_s=start * interval, end_offset_s=end * interval,
                 observed_width_s=(end - start) * interval, width_s=None,
                 left_censored=start == 0, right_censored=right)
        if not p['left_censored'] and not right:
            p['width_s'] = p['observed_width_s']
            a['max_pulse_width_s'] = max(a['max_pulse_width_s'] or 0, p['width_s'])
        a['pulses'].append(p)

    start = -1
    for i, v in enumerate(volts):
        if v > threshold and start < 0:
            start = i
        elif v <= threshold and start >= 0:
            add(start, i, False)
            start = -1
    if start >= 0:
        add(start, n - 1, True)
    a['min_v'], a['max_v'] = min(volts), max(volts)
    a['peak_to_peak_v'] = a['max_v'] - a['min_v']
    if clip_lo is not None:
        a['clipped'] = a['min_v'] <= clip_lo or a['max_v'] >= clip_hi
    a['pulse_count'] = len(a['pulses'])
    return a


def write_csv(path, raw, volts, interval, pre_samples):
    with open(path, 'x', newline='\n') as f:
        f.write('sample_index,offset_s,nominal_trigger_offset_s,adc,probe_tip_v\n')
        for i, (r, v) in enumerate(zip(raw, volts)):
            f.write(f'{i},{i * interval!r},{(i - pre_samples) * interval!r},{r},{v!r}\n')


# ---------------------------------------------------------------- usbipd
def usbipd_rows():
    try:
        out = subprocess.run(['usbipd.exe', 'list'], capture_output=True, text=True, timeout=20).stdout
    except (OSError, subprocess.TimeoutExpired) as e:
        return None, str(e)
    rows, connected = [], False
    for line in out.replace('\r', '').splitlines():
        if line.startswith('Connected:'):
            connected = True
        elif line.startswith('Persisted:'):
            connected = False
        elif connected and VIDPID in line.lower():
            parts = [p for p in line.split('  ') if p.strip()]
            rows.append(dict(busid=parts[0].strip(), state=parts[-1].strip(), device=' '.join(p.strip() for p in parts[2:-1])))
    return rows, None


def remove_usbipd_mount():
    """Unmount the leftover usbipd tools mount; see scripts/shared/usbipd-mount-cleanup.ps1.

    Returns a warning for the report, or None. Never fails the attach.
    """
    mount = '/run/usbipd-win'
    if not os.path.ismount(mount):
        return None
    distro = os.environ.get('WSL_DISTRO_NAME')
    cmd = ['wsl.exe'] + (['-d', distro] if distro else []) + ['-u', 'root', '--', 'umount', mount]
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired) as e:
        return f'could not unmount {mount}: {e}; run: sudo umount {mount}'
    if p.returncode:
        return f'could not unmount {mount}: {(p.stdout + p.stderr).strip()}; run: sudo umount {mount}'
    return None


def usb_action(action, as_json):
    rows, err = usbipd_rows()
    res = dict(backend=BACKEND, action=action, exit_code=FAIL, status='USBIPD FAILED', message=err)
    if rows is not None:
        res['devices'] = rows
        if not rows:
            res.update(status='NOT CONNECTED', exit_code=NOT_CONNECTED, message=f'No {VIDPID} device in usbipd list')
        elif len(rows) > 1:
            res.update(status='MULTIPLE DEVICES', exit_code=MULTIPLE, message='Refusing to guess; use usbipd with explicit --busid')
        else:
            d = rows[0]
            res['busid'] = d['busid']
            attached = d['state'].startswith('Attached')
            if action == 'attach' and attached:
                res.update(status='OK', exit_code=OK, message=f"Already {d['state']}")
            elif action == 'detach' and not attached:
                res.update(status='OK', exit_code=OK, message=f"Not attached ({d['state']}); Windows owns it")
            elif action == 'attach' and d['state'] == 'Not shared':
                res.update(status='NOT SHARED', exit_code=NOT_SHARED,
                           message=f"Run once in an Administrator PowerShell: usbipd bind --busid {d['busid']}")
            else:
                cmd = ['usbipd.exe', action, '--busid', d['busid']] + (['--wsl'] if action == 'attach' else [])
                p = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
                text = (p.stdout + p.stderr).replace('\r', '').strip()
                if p.returncode == 0:
                    res.update(status='OK', exit_code=OK, message=f"{action} busid {d['busid']} done")
                else:
                    # Never retry a busy/refused attach and never --force (see CLAUDE.local/ESP history).
                    res.update(status=f'{action.upper()} FAILED', exit_code=FAIL,
                               message=text + ' -- do not retry or force; close UltraSigma/VISA users, replug the scope.')
    if action == 'attach' and res['exit_code'] == OK:
        warning = remove_usbipd_mount()
        if warning:
            res['message'] += f' -- WARNING: {warning}'
    return report(res, as_json)


# ---------------------------------------------------------------- SCPI
class Scope:
    def __init__(self, resource, timeout_ms):
        import pyvisa  # deferred: argument tests need no VISA stack
        self.pyvisa = pyvisa
        self.rm = pyvisa.ResourceManager('@py')
        self.inst = self.rm.open_resource(resource, timeout=timeout_ms, open_timeout=5000)
        self.inst.read_termination = '\n'
        self.inst.write_termination = '\n'
        self.inst.chunk_size = 1024 * 1024

    def q(self, cmd):
        return self.inst.query(cmd).strip()

    def w(self, cmd):
        self.inst.write(cmd)

    def errors(self):
        errs = []
        for _ in range(20):
            e = self.q(':SYSTem:ERRor?')
            if e.split(',')[0].strip() in ('0', '+0'):
                break
            errs.append(e)
        return errs

    def settings(self, channels=(1, 2, 3, 4)):
        # :TIMebase:MODE? is not queried: on fw 00.01.05 it intermittently stops answering
        # (VISA timeout, -232 Format err) while writing :TIMebase:MODE MAIN still works.
        s = {k: self.q(c) for k, c in dict(
            acquire_type=':ACQuire:TYPE?', memory_depth=':ACQuire:MDEPth?', sample_rate=':ACQuire:SRATe?',
            roll=':TIMebase:ROLL?', timebase_scale=':TIMebase:MAIN:SCALe?', timebase_offset=':TIMebase:MAIN:OFFSet?',
            trigger_mode=':TRIGger:MODE?', trigger_sweep=':TRIGger:SWEep?', trigger_status=':TRIGger:STATus?',
            trigger_source=':TRIGger:EDGE:SOURce?', trigger_slope=':TRIGger:EDGE:SLOPe?',
            trigger_level=':TRIGger:EDGE:LEVel?').items()}
        for n in channels:
            s[f'ch{n}'] = {k: self.q(f':CHANnel{n}:{c}?') for k, c in dict(
                display='DISPlay', probe='PROBe', scale='SCALe', offset='OFFSet', coupling='COUPling', bwlimit='BWLimit').items()}
        return s

    def close(self):
        try:
            self.inst.close()
        finally:
            self.rm.close()


def candidates(a):
    """Ordered (transport, resource) list. LAN is preferred whenever a host is configured."""
    if a.resource:
        return [('lan' if a.resource.upper().startswith('TCPIP') else 'usb', a.resource)]
    lan = [('lan', f'TCPIP::{a.lan_host}::INSTR')] if a.lan_host else []
    usb = [('usb', f'USB0::0x1AB1::0x044D::{a.usb_serial}::INSTR')]
    if a.transport == 'lan':
        if not lan:
            raise RuntimeError('--transport lan needs --lan-host or RIGOL_LAN_HOST (e.g. in local/dho814.env)')
        return lan
    return usb if a.transport == 'usb' else lan + usb


def connect(a, res=None):
    """Open the first reachable transport; all measurement code is transport-independent."""
    tried = []
    for transport, resource in candidates(a):
        s = None
        try:
            s = Scope(resource, int(a.io_timeout_s * 1000))
            idn = s.q('*IDN?')
        except Exception as e:
            if s:
                s.close()
            tried.append(dict(transport=transport, resource=resource, error=f'{type(e).__name__}: {e}'))
            continue
        fields = idn.split(',')
        if len(fields) < 4 or fields[1].strip() != a.expect_model:
            s.close()
            raise RuntimeError(f'Unexpected instrument identity: {idn!r} (expected model {a.expect_model})')
        if res is not None:
            res.update(transport=transport, resource=resource, transport_failures=tried)
        return s, idn, fields
    if res is not None:
        res['transport_failures'] = tried
    raise ConnectionError('; '.join(f"{t['transport']} {t['resource']}: {t['error']}" for t in tried))


def read_channel(s, ch, chunk, ready_timeout_s=10):
    s.w(f':WAVeform:SOURce CHANnel{ch}')
    # One screen read first: a direct RAW read sometimes returned the memory of another channel.
    s.w(':WAVeform:MODE NORMal')
    s.w(':WAVeform:FORMat BYTE')
    s.q(':WAVeform:PREamble?')
    s.inst.query_binary_values(':WAVeform:DATA?', datatype='B', header_fmt='ieee', expect_termination=True)
    s.w(':WAVeform:MODE RAW')
    s.w(':WAVeform:FORMat WORD')
    pre = [float(x) for x in s.q(':WAVeform:PREamble?').split(',')]
    keys = ['format', 'type', 'points', 'count', 'xincrement', 'xorigin', 'xreference', 'yincrement', 'yorigin', 'yreference']
    pre = dict(zip(keys, pre))
    # The preamble 'points' field mirrors :WAVeform:POINts, not the record; the stopped record is MDEPth long.
    points = int(float(s.q(':ACQuire:MDEPth?')))
    pre['record_points'] = points
    raw = array.array('H')
    start, retries, deadline = 1, 0, time.monotonic() + ready_timeout_s
    while start <= points:
        stop = min(points, start + chunk - 1)
        s.w(f':WAVeform:STARt {start}')
        s.w(f':WAVeform:STOP {stop}')
        part = s.inst.query_binary_values(':WAVeform:DATA?', datatype='H', is_big_endian=False,
                                          container=lambda v: array.array('H', v), header_fmt='ieee', expect_termination=True)
        if not part and start == 1 and time.monotonic() < deadline:
            retries += 1  # record not yet readable just after STOP: bounded wait, nothing is synthesised
            time.sleep(0.2)
            continue
        if len(part) != stop - start + 1:
            raise RuntimeError(f'CH{ch}: requested {stop - start + 1} points at {start}, received {len(part)}')
        raw.extend(part)
        start = stop + 1
    pre['empty_read_retries'] = retries
    return pre, raw


def capture(a):
    base = ROOT / 'local/evidence/dho814'
    base.mkdir(parents=True, exist_ok=True)
    if a.output:
        directory = a.output.resolve()
        directory.mkdir(parents=True, exist_ok=False)
    else:
        directory = Path(tempfile.mkdtemp(prefix=datetime.now(timezone.utc).strftime('%Y%m%dT%H%M%SZ-'), dir=base))
    req = {k: (str(v) if isinstance(v, Path) else v) for k, v in vars(a).items()}
    (directory / 'request.json').write_text(json.dumps(req, indent=2) + '\n')
    res = dict(schema_version=1, backend=BACKEND, status='FAILED', ready=False, exit_code=FAIL, captured=False,
               evidence_directory=str(directory), requested=req, captures=[])
    s = None
    try:
        s, idn, f = connect(a, res)
        res.update(idn=idn, model=f[1].strip(), serial=f[2].strip(), firmware=f[3].strip(), ready=True)
        s.errors()  # clear stale queue
        s.w(':STOP')
        s.w(':TIMebase:MODE MAIN')
        s.w(':TIMebase:ROLL 0')  # roll mode (default at slow timebases) cannot single-trigger; 'OFF' is rejected (-120)
        s.w(f':ACQuire:TYPE {a.acquire_type}')
        trig_ch = int(a.trigger_source)
        # A channel left on from an earlier run shares the memory and slows the download.
        for n in {1, 2, 3, 4} - set(a.channels) - {trig_ch}:
            s.w(f':CHANnel{n}:DISPlay OFF')
        for n in sorted(set(a.channels) | {trig_ch}):
            s.w(f':CHANnel{n}:DISPlay ON')
            s.w(f':CHANnel{n}:COUPling DC')
            s.w(f':CHANnel{n}:PROBe {a.probe:g}')
            s.w(f':CHANnel{n}:BWLimit {a.bwlimit}')
            s.w(f':CHANnel{n}:SCALe {a.volts_per_div:g}')
            s.w(f':CHANnel{n}:OFFSet {a.offset_v:g}')
        s.w(f':TIMebase:MAIN:SCALe {a.time_per_div:g}')
        # Offset = time of screen centre relative to trigger; window is H_DIVS divisions.
        s.w(f':TIMebase:MAIN:OFFSet {H_DIVS / 2 * a.time_per_div - a.pre_s:g}')
        s.w(f':ACQuire:MDEPth {a.mdepth}')
        s.w(':TRIGger:MODE EDGE')
        s.w(f':TRIGger:EDGE:SOURce CHANnel{trig_ch}')
        s.w(f':TRIGger:EDGE:SLOPe {"POSitive" if a.trigger == "rising" else "NEGative"}')
        s.w(f':TRIGger:EDGE:LEVel {a.trigger_v:g}')
        s.w(':TRIGger:SWEep NORMal' if a.trigger != 'none' else ':TRIGger:SWEep AUTO')
        # Without this pause firmware 00.01.05 rejected settings or returned the record of another
        # channel (CH1 data as CH3) once four channels were on.
        s.q('*OPC?')
        time.sleep(1)
        errs = s.errors()
        res['settings_before'] = s.settings()
        if errs:
            raise RuntimeError(f'Instrument rejected configuration: {errs}')
        # Arm single shot and wait (bounded) for completion.
        s.w(':SINGle')
        t0 = time.monotonic()
        state = None
        # Must leave STOP before announcing ARMED, or a stale pre-arm record could be read as the capture.
        while time.monotonic() - t0 < 5:
            state = s.q(':TRIGger:STATus?')
            if state in ('WAIT', 'TD', 'RUN', 'AUTO'):
                break
            time.sleep(0.02)
        else:
            raise RuntimeError(f'Single acquisition did not arm (trigger status {state})')
        armed = utc()
        (directory / 'armed.txt').write_text(armed + '\n')
        print(f'ARMED {armed}: trigger CH{trig_ch} {a.trigger} {a.trigger_v} V; perform the event now '
              f'(timeout {a.timeout_s:g} s)', file=sys.stderr, flush=True)
        time.sleep(0.2)
        if a.trigger == 'none':
            s.w(':TFORce')  # untriggered: force one acquisition immediately
        forced_utc = None
        while True:
            state = s.q(':TRIGger:STATus?')
            if state == 'STOP':
                break
            if a.force_after_s and forced_utc is None and time.monotonic() - t0 >= a.force_after_s:
                # Event without a usable edge (e.g. EN reset): the trigger stays armed for a real
                # threshold crossing until now, then the record is taken around this instant.
                s.w(':TFORce')
                forced_utc = utc()
                print(f'FORCED {forced_utc}: no {a.trigger} edge before {a.force_after_s:g} s', file=sys.stderr, flush=True)
            if time.monotonic() - t0 > a.timeout_s:
                s.w(':STOP')
                res.update(status='CAPTURE TIMEOUT', exit_code=TIMEOUT,
                           message=f'No completed acquisition within {a.timeout_s:g} s (last state {state}); no waveform')
                return res
            time.sleep(0.1)
        s.q('*OPC?')
        completed = utc()
        time.sleep(1)  # same reason, before the first memory read
        res['settings_after'] = s.settings()
        cap = dict(acquisition=1, armed_utc=armed, completed_utc=completed,
                   triggered=a.trigger != 'none' and forced_utc is None, forced_utc=forced_utc,
                   trigger_direction=a.trigger, trigger_source=f'CH{trig_ch}', trigger_threshold_v=a.trigger_v,
                   pulse_threshold_v=a.pulse_v, probe_attenuation=a.probe,
                   memory_depth=res['settings_after']['memory_depth'],
                   sample_rate_hz=float(res['settings_after']['sample_rate']), channels=[])
        for n in a.channels:
            t1 = time.monotonic()
            pre, raw = read_channel(s, n, a.chunk)
            xinc, yinc = pre['xincrement'], pre['yincrement']
            yo, yr = pre['yorigin'], pre['yreference']
            volts = [(r - yo - yr) * yinc for r in raw]
            vscale = float(res['settings_after'][f'ch{n}']['scale'])
            centre = -float(res['settings_after'][f'ch{n}']['offset'])
            pre_samples = round(-pre['xorigin'] / xinc) if xinc else 0
            an = analyze(volts, xinc, a.pulse_v, centre - V_DIVS / 2 * vscale, centre + V_DIVS / 2 * vscale)
            ch = dict(channel=n, preamble=pre, sample_count=len(raw), sample_interval_s=xinc,
                      sample_rate_hz=1 / xinc if xinc else None, sample_span_s=len(raw) * xinc,
                      first_sample_time_s=pre['xorigin'], pretrigger_s=-pre['xorigin'],
                      nominal_pretrigger_samples=pre_samples, volts_per_div=vscale, screen_centre_v=centre,
                      read_s=round(time.monotonic() - t1, 3), analysis=an,
                      raw_file=f'capture-0001-CH{n}.u16le',
                      scaling='volts = (raw - yorigin - yreference) * yincrement; t = xorigin + i * xincrement')
            (directory / ch['raw_file']).write_bytes(raw.tobytes())
            # Independent check of decode/scaling against the instrument's own measurement.
            # :MEASure works on the on-screen span only; RAW memory extends beyond it, so compare that span.
            try:
                vmax = float(s.q(f':MEASure:ITEM? VMAX,CHANnel{n}'))
                vmin = float(s.q(f':MEASure:ITEM? VMIN,CHANnel{n}'))
                tb_scale = float(res['settings_after']['timebase_scale'])
                tb_off = float(res['settings_after']['timebase_offset'])
                i0 = max(0, math.ceil((tb_off - H_DIVS / 2 * tb_scale - pre['xorigin']) / xinc))
                i1 = min(len(volts), math.floor((tb_off + H_DIVS / 2 * tb_scale - pre['xorigin']) / xinc) + 1)
                screen = volts[i0:i1] or volts
                smax, smin = max(screen), min(screen)
                tol = max(0.02 * V_DIVS * vscale, 3 * yinc)
                invalid_meas = abs(vmax) > 1e30 or abs(vmin) > 1e30
                ch['scale_check'] = dict(scope_vmax=vmax, scope_vmin=vmin, decoded_screen_max=smax,
                                         decoded_screen_min=smin, screen_samples=[i0, i1], tolerance_v=tol,
                                         ok=None if invalid_meas else abs(vmax - smax) <= tol and abs(vmin - smin) <= tol)
            except Exception as e:  # measurement unavailable is recorded, not ignored
                ch['scale_check'] = dict(ok=None, error=str(e))
            if a.csv == 'always' or (a.csv == 'auto' and len(raw) <= 2_000_000):
                ch['raw_csv'] = f'capture-0001-CH{n}.csv'
                write_csv(directory / ch['raw_csv'], raw, volts, xinc, pre_samples)
            cap['channels'].append(ch)
        errs = s.errors()
        first = cap['channels'][0]
        # PicoScope-compatible top-level fields (first listed channel = measured signal).
        cap.update(sample_count=first['sample_count'], sample_interval_s=first['sample_interval_s'],
                   duration_s=first['sample_span_s'], nominal_pretrigger_samples=first['nominal_pretrigger_samples'],
                   raw_csv=first.get('raw_csv'), analysis=first['analysis'])
        invalid = [f"CH{c['channel']} at/over screen range (possible clipping)" for c in cap['channels'] if c['analysis']['clipped']]
        invalid += [f"CH{c['channel']} scaling disagrees with :MEASure" for c in cap['channels'] if c['scale_check'].get('ok') is False]
        invalid += [f'SCPI errors: {errs}'] if errs else []
        cap.update(invalid_reasons=invalid, valid=not invalid, status='CAPTURED' if not invalid else 'INVALID CAPTURE')
        res['captures'].append(cap)
        res.update(captured=True, completed_count=1, status=cap['status'], exit_code=OK if not invalid else INVALID,
                   safety_evidence_policy='Single bounded record; coverage is only the saved window; never implies HIL PASS')
        return res
    except Exception as e:
        res['message'] = f'{type(e).__name__}: {e}'
        return res
    finally:
        if s:
            s.close()
        (directory / 'metadata.json').write_text(json.dumps(res, indent=2) + '\n')


def analyze_dir(a):
    """Re-run analysis on saved evidence (DHO814 raw or PicoScope CSV)."""
    d = a.directory
    meta = json.loads((d / 'metadata.json').read_text())
    out = []
    for cap in meta.get('captures', []):
        if 'channels' in cap:
            for ch in cap['channels']:
                p = ch['preamble']
                raw = array.array('H')
                raw.frombytes((d / ch['raw_file']).read_bytes())
                volts = [(r - p['yorigin'] - p['yreference']) * p['yincrement'] for r in raw]
                an = analyze(volts, p['xincrement'], a.pulse_v)
                out.append(dict(acquisition=cap['acquisition'], channel=ch['channel'], **{k: an[k] for k in
                           ('min_v', 'max_v', 'pulse_count', 'max_pulse_width_s')}, pulses=an['pulses'][:50]))
        else:
            with open(d / cap['raw_csv']) as f:
                volts = [float(r['probe_tip_v']) for r in csv.DictReader(f)]
            an = analyze(volts, cap['sample_interval_s'], a.pulse_v)
            out.append(dict(acquisition=cap['acquisition'], channel='A', **{k: an[k] for k in
                       ('min_v', 'max_v', 'pulse_count', 'max_pulse_width_s')}, pulses=an['pulses'][:50],
                       stored=cap.get('analysis')))
    print(json.dumps(dict(directory=str(d), backend=meta.get('backend'), pulse_threshold_v=a.pulse_v, results=out), indent=2))
    return OK


def status(a):
    res = dict(backend=BACKEND, status='FAILED', ready=False, exit_code=FAIL)
    s = None
    try:
        s, idn, f = connect(a, res)
        res.update(idn=idn, model=f[1].strip(), serial=f[2].strip(), firmware=f[3].strip(), ready=True,
                   status='READY', exit_code=OK)
        if a.action == 'status':
            res['settings'] = s.settings()
            res['errors'] = s.errors()
    except Exception as e:
        msg = f'{type(e).__name__}: {e}'
        res['message'] = msg
        if isinstance(e, ConnectionError):
            res.update(status='NOT CONNECTED', exit_code=NOT_CONNECTED,
                       message=msg + ' (attached to WSL? udev rule installed? see docs/hardware/rigol-dho814.md)')
    finally:
        if s:
            s.close()
    return res


MEASURE_ITEMS = ('VMAX', 'VMIN', 'VAVG', 'VPP', 'FREQuency')
INVALID_MEASURE = 9.0e37  # the scope answers 9.9E37 when an item has no valid value


def measure(a):
    """Read-only snapshot: identity, current settings and :MEASure:ITEM? values of
    the displayed channels. It sends queries only; nothing is configured, armed
    or stopped. A 9.9E37 answer is recorded as None, never as a value."""
    res = dict(backend=BACKEND, status='FAILED', ready=False, exit_code=FAIL, at=utc(), read_only=True)
    s = None
    try:
        s, idn, f = connect(a, res)
        res.update(idn=idn, model=f[1].strip(), ready=True)
        settings = s.settings()
        channels = []
        for n in (1, 2, 3, 4):
            if settings[f'ch{n}']['display'].strip() not in ('1', 'ON'):
                continue
            items = {}
            for item in MEASURE_ITEMS:
                try:
                    v = float(s.q(f':MEASure:ITEM? {item},CHANnel{n}'))
                except ValueError:
                    v = None
                items[item.upper()] = None if v is None or not math.isfinite(v) or abs(v) >= INVALID_MEASURE else v
            channels.append(dict(channel=n, probe=settings[f'ch{n}']['probe'], items=items))
        res.update(settings=settings, channels=channels, errors=s.errors(), status='READY', exit_code=OK)
    except Exception as e:
        res['message'] = f'{type(e).__name__}: {e}'
        if isinstance(e, ConnectionError):
            res.update(status='NOT CONNECTED', exit_code=NOT_CONNECTED)
    finally:
        if s:
            s.close()
    return res


def parse(argv=None):
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('action', choices=['idn', 'status', 'measure', 'capture', 'analyze', 'attach', 'detach'])
    p.add_argument('directory', nargs='?', type=Path, help='analyze: evidence directory')
    p.add_argument('--json', action='store_true')
    p.add_argument('--resource', default=os.environ.get('RIGOL_RESOURCE'), help='Explicit VISA resource (overrides transport)')
    p.add_argument('--transport', choices=['auto', 'lan', 'usb'], default=os.environ.get('RIGOL_TRANSPORT', 'auto'),
                   help='auto: LAN if a host is configured, else/fallback USB')
    p.add_argument('--lan-host', default=os.environ.get('RIGOL_LAN_HOST'), help='Scope IP/hostname (RIGOL_LAN_HOST)')
    p.add_argument('--usb-serial', default=os.environ.get('RIGOL_USB_SERIAL', DEFAULT_USB_SERIAL))
    p.add_argument('--expect-model', default='DHO814')
    p.add_argument('--io-timeout-s', type=float, default=20)
    p.add_argument('--profile', choices=['gpio5-boot', 'gpio5-glitch'],
                   help='gpio5-boot: CH1 GPIO5 + CH2 3V3, trigger CH2 rising 1.5 V, 1 s window, 100 ms pre, 10M pts; '
                        'gpio5-glitch: CH1 only, trigger CH1 rising at --pulse-v, waits for any HIGH excursion')
    p.add_argument('--channels', default='1', help='Comma list of channels to download, first is the analysed signal')
    p.add_argument('--probe', type=float, default=10, help='Probe attenuation set on the scope (match the probe switch)')
    p.add_argument('--volts-per-div', type=float, default=1)
    p.add_argument('--offset-v', type=float, default=-2, help='Channel offset; screen centre is -offset (default 2 V)')
    p.add_argument('--bwlimit', choices=['OFF', '20M'], default='OFF')
    p.add_argument('--time-per-div', type=float, default=0.001, help='Window is 10 divisions')
    p.add_argument('--pre-s', type=float, default=0, help='Pre-trigger time inside the window')
    p.add_argument('--mdepth', choices=MDEPTHS, default='1M')
    p.add_argument('--acquire-type', choices=['NORMal', 'PEAK'], default='NORMal')
    p.add_argument('--trigger', choices=['none', 'rising', 'falling'], default='none')
    p.add_argument('--trigger-source', choices=['1', '2', '3', '4'], default='1')
    p.add_argument('--trigger-v', type=float, default=0.8)
    p.add_argument('--pulse-v', type=float, default=0.8, help='Analysis threshold (same meaning as picoscope_cli)')
    p.add_argument('--force-after-s', type=float, default=0,
                   help='Force the trigger this long after ARMED if no edge occurred (0: never)')
    p.add_argument('--timeout-s', type=float, default=10, help='Bounded wait for single-shot completion')
    p.add_argument('--chunk', type=int, default=1_000_000, help='Points per :WAVeform:DATA? read')
    p.add_argument('--csv', choices=['auto', 'always', 'never'], default='auto', help='auto: CSV if <= 2M points')
    p.add_argument('--output', type=Path, help='New evidence directory; default local/evidence/dho814/<run>')
    a = p.parse_args(argv)
    if a.transport not in ('auto', 'lan', 'usb'):
        p.error('RIGOL_TRANSPORT/--transport must be auto, lan or usb')
    if a.profile == 'gpio5-boot':
        a.channels, a.trigger, a.trigger_source, a.trigger_v = '1,2', 'rising', '2', 1.5
        a.time_per_div, a.pre_s, a.mdepth, a.timeout_s = 0.1, 0.1, '10M', max(a.timeout_s, 60)
    elif a.profile == 'gpio5-glitch':
        a.channels, a.trigger, a.trigger_source, a.trigger_v = '1', 'rising', '1', a.pulse_v
        a.time_per_div, a.pre_s, a.mdepth, a.timeout_s = 0.0001, 0.0002, '1M', max(a.timeout_s, 60)
    try:
        a.channels = [int(c) for c in a.channels.split(',')]
    except ValueError:
        p.error('--channels must be a comma list of 1..4')
    if not a.channels or any(c not in (1, 2, 3, 4) for c in a.channels) or len(set(a.channels)) != len(a.channels):
        p.error('--channels must be distinct values 1..4')
    nums = [a.probe, a.volts_per_div, a.offset_v, a.time_per_div, a.pre_s, a.trigger_v, a.pulse_v, a.timeout_s, a.io_timeout_s]
    if not all(math.isfinite(x) for x in nums):
        p.error('Numeric options must be finite')
    if a.probe <= 0 or a.volts_per_div <= 0 or a.time_per_div <= 0 or a.timeout_s <= 0 or a.io_timeout_s <= 0:
        p.error('Probe, scales and timeouts must be positive')
    if not 0 <= a.pre_s <= H_DIVS * a.time_per_div:
        p.error('--pre-s must lie within the 10-division window')
    if not math.isfinite(a.force_after_s) or a.force_after_s < 0 or (a.force_after_s and a.trigger == 'none'):
        p.error('--force-after-s must be >= 0 and needs a rising/falling trigger')
    if a.trigger == 'none' and a.pre_s:
        p.error('Pre-trigger requires a rising/falling trigger')
    if not 1000 <= a.chunk <= 25_000_000:
        p.error('--chunk must be 1000..25000000')
    if (a.action == 'analyze') != (a.directory is not None):
        p.error('A directory is required for, and only for, analyze')
    return a


def main(argv=None):
    a = parse(argv)
    if a.action in ('attach', 'detach'):
        return usb_action(a.action, a.json)
    if a.action == 'analyze':
        return analyze_dir(a)
    lockpath = Path.home() / '.cache/rhizoedge/dho814.lock'
    lockpath.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    with lockpath.open('a') as lock:
        if not try_lock(lock):
            return report(dict(backend=BACKEND, status='BUSY', exit_code=FAIL, message=f'{lockpath} held by another run'), a.json)
        run = {'capture': capture, 'measure': measure}.get(a.action, status)
        return report(run(a), a.json)


if __name__ == '__main__':
    sys.exit(main())
