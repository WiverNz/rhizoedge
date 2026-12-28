# Deep-sleep bench test

Checks that a real node wakes, reads its soil sensor, delivers the reading and
sleeps again, at each interval. No water, no pump power, no wiring change.
Decisions behind the mode are in
[ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md); commands to set it
over serial are in the [firmware README](../../firmware/README.md#periodic-deep-sleep).

**Status, 2026-12-22:** 30 s and 2 min pass on the real node. The 10, 30 and
60 min intervals and the outage check are still to do.

## Before the run

1. The Hub must be built from the same revision as the firmware. An older Hub
   refuses an interval below 60 s and drops the cycle report.
2. The pump supply stays disconnected. `sleep_cycles.py set` also sends the pump
   disabled.
3. Prefer a mains USB supply or a PC port for the first runs. Many power banks
   switch off when the load is small, which looks like a dead node.
4. Do not open a serial monitor during a counted run. Opening the port can reset
   the board, and a reset restarts the wake count.

## Run

```bash
./scripts/diagnostics/sleep_cycles.py --node <id> set 30
./scripts/diagnostics/sleep_cycles.py --node <id> watch --cycles 5 --json local/evidence/sleep-30s.json
./scripts/diagnostics/sleep_cycles.py --node <id> set continuous
```

`watch` prints each cycle as it ends and exits 0 only if every one passed. For
the long intervals leave the node alone and ask afterwards:

```bash
./scripts/diagnostics/sleep_cycles.py --node <id> report --minutes 720 --json local/evidence/sleep-60min.json
```

| Interval | `set` | Cycles | Takes about | Move on when |
| --- | --- | --- | --- | --- |
| 30 s | `30` | 5, then 20 | 4 min, 15 min | 20 of 20 pass |
| 2 min | `120` | 10 | 25 min | all pass |
| 10 min | `600` | 6 | 65 min | all pass |
| 30 min | `1800` | 6 | 3 h | all pass |
| 60 min | `3600` | 8 | 8 h, overnight | all pass |

After the 30 s run, add one recovery check: stop the broker or the access point
for three minutes and start it again. The node must return by itself, and the
report must show the wakes in between as missed with `wifi` or `mqtt` as the
last failure.

## Reading a result

A node counts its wakes in RTC memory, which survives deep sleep and nothing
else. That is what separates the causes:

| Seen | Meaning |
| --- | --- |
| wake number +1, `ok` | a good cycle |
| wake number jumps | the timer worked; those wakes did not reach the Hub. `last failure` says how far they got |
| `RESET ... cold_boot`, count back at 0 | power was lost or the board was reset. Check the power bank or cable, not the firmware |
| `RESET ... watchdog` | the firmware hung. A defect: keep the serial log |
| node overdue and silent | undecided until it returns; then one of the rows above |

The Hub shows the node as `sleeping` inside its window and `isolated` only after
the interval plus the larger of the interval and 5 minutes. A single missed 30 s
wake therefore raises no alarm, but the report still counts it.

## Results

| Date | Interval | Cycles | Passed | Missed | Resets | Wake to the Hub, median | Awake, median | Evidence |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-22 | 30 s | 5 | 5 | 0 | 0 | 5.1 s | 6.8 s | `local/evidence/deep-sleep-30s-02/` (untracked) |
| 2026-12-22 | 30 s | 20 | 20 | 0 | 0 | 5.1 s | 6.7 s | `local/evidence/deep-sleep-long-01/` (untracked) |
| 2026-12-22 | 2 min | 10 | 10 | 0 | 0 | 4.6 s | 6.8 s | same folder |

The node was also left at 30 s between these runs: 469 wakes in 5 hours, none
missed or failed (`overnight-30s.json`). In 54 of them (about 11%) joining Wi-Fi
took 6 to 30 s instead of 4 s, so the node stayed awake longer. Every reading
still arrived. A wake whose first Wi-Fi attempt fails can store two readings: one
taken while offline and one after connecting.

## What this saves, and what it does not

Deep sleep powers down the ESP32-C3 core and radio. On a DevKitM-1 with a DFR0845
and an SEN0601 these stay powered for the whole sleep:

- the DFR0845 and its isolated supply, and through it the SEN0601;
- the CP2102N USB-UART chip;
- the board's 3.3 V regulator and its power LED;
- anything else on the 3V3 or 5V pins, such as a display.

They set the sleep current of this bench, so the chip's datasheet figure says
nothing about battery life here. **No saving has been measured yet.**

Measurable now, without changing the wiring:

- time awake per cycle (`awake`), and so the duty cycle: awake / (awake + sleep);
- that the radio and CPU really stop, from the measured sleep and the wake count.

Measurable with one approved change, a current meter in series with the node's
5 V supply: complete-system current awake and asleep. A handheld meter is good
enough for the sleep current of this bench. It averages the short Wi-Fi peaks, so
energy per wake needs a shunt and an oscilloscope. An INA260 read by the node
itself cannot help, because nothing reads it while the node sleeps.

Needs different hardware before a battery makes sense:

- a load switch for the DFR0845 and sensor supply. Firmware has the rail outputs
  and `sensor_warmup_ms`, but this board has no switch fitted, and the sampling
  path does not drive the rails yet;
- a board without a permanently powered USB-UART chip and LED;
- a regulator with a low quiescent current.

M10-012 stays open until the complete system is measured.
