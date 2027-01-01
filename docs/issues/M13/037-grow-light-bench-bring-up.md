# Issue M13-037 - Grow light bring-up on the bench

> **Execution scope, 2027-01-01:** OPEN. One supervised bar on the ESP32-C3, independently of M11. No pump changes. [Roadmap](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 170](../../prd/170-grow-lights.md) · **Decisions:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md), [ADR-033](../../adr/033-hardware-setup-through-the-hub.md), [ADR-035](../../adr/035-power-profiles-and-autonomy.md) · **Depends on:** existing M13-034 and M13-057 paths, one compatible lamp, supply and harness

## Acceptance criteria

- [x] Check [manufacturer PWM support](https://www.secretjardin.com/faq/), board resources and current bench. Prepare the [walkthrough](http://localhost:8765/d01-bench01/grow-light-1-dfr0457) ([copy](../../wiring/grow-light-1-dfr0457.json)).
- [ ] Follow the [cold checks and wiring](../../hardware/bring-up.md#dfr0457-and-cop20fs-with-com20-dfr0457-cop20fs-com20). Reuse the original plug on one COM20R1 output cable. Keep the second kit intact. The lamp stays dark on power-up.
- [ ] Use **On**, then **Off** in Rhizo Edge. See the bar respond and the Node report 100 and 0 as telemetry arrives. Record only what the owner confirms.

## First channel in the existing UI

D01-N01 C3 Odin (`node-579814`, DevKitM-1) was online in `always_on` mode.
The Hub showed plan v3 with `soil-1` for Idunn, no light and remote hardware
setup available. A preview with `soil-1` and `light-1` on channel 1 returned
no placement notes. No flash planned. USB removal and restart pause readings.

1. With the lamp supply still unplugged from mains, restore ESP USB.
   Confirm that exact Node is online, awake, clock synced and has no competing
   assignment. In [Node configuration](http://127.0.0.1:18081/#/hardware/nodes/node-579814/config)
   add **DFR0457** once. Replace the generated ID with `light-1`. In advanced
   mode check **Light**, channel 1 (GPIO10). Keep `soil-1` and all other entries. **Apply**
   saves the edit and sends it. Check `applied` after restart.
2. Open [light-1](http://127.0.0.1:18081/#/hardware/nodes/node-579814/components/light-1).
   Select **Off**, check fresh 0%, then power COM20. Only if dark, use **On**
   at least 60 s after restart or last OFF, then **Off**. Refresh for the latest
   report. Unplug COM20 first on any mismatch. No equipment form, sensor,
   calibration, plant or schedule is needed.

After confirmed installation, record actual wiring separately. Only when
`SW1` exists in the recorded state, keep the `esp` and `soil-1` bindings and add
`light-1` to `SW1` in [nodes.json](../../wiring/links/nodes.json).
The drawing exporter rejects links to absent parts.

## Manual brightness and reuse

- [ ] After first ON/OFF, confirm 500 Hz on the actual channel before routine
  dimming (ADR-023). For a supervised PWM check disconnect COM20, use the
  [ESP console](../../../firmware/README.md#provisioning)
  in the first five seconds of boot. Send `provision unlock`,
  `provision light 1 on dim`, then `provision commit` on separate lines for
  this new default channel. Repeat any existing tighter limit arguments when
  reconfiguring a channel. Commit reboots the ESP. Confirm OFF before power-up.
  Use **On**, **Set level 50%**, **Off** on the same page. Confirm the Node
  reports 50 and the bar visibly dims. A duty percentage is not a PPFD value.
  Keep RIGOL ground clips on ESP GND only. Never connect them to the
  isolated 24 V circuit or RS485 return.
- [ ] For UI-only dimming setup, expose the Node's effective per-channel PWM
  capability in its actuator declaration. Until confirmed, offer only 0/100
  for manual and scheduled levels. Today `peripherals.lights` is a presence
  mask. A new channel defaults to binary and **any positive request becomes
  100%**. The lamp's `pwm_dimming` metadata alone changes no GPIO behaviour.
  If removing the USB step, extend the typed setup with a negotiated,
  default-off per-channel opt-in. Preserve local limits and existing firmware
  compatibility. Check one binary channel and one 50% request. Keep
  `light_output` labelled as reported output, separate from measured light.
- [ ] Before automating second-channel setup, fix `models::check` in
  `crates/board-resources`. On Pico on 2027-01-01 the Hub's non-persistent
  `components/plan/suggest` proposed channel 1 again with `light-1` already
  in the input. Reject duplicate light channel claims and skip occupied
  channels when suggesting. Keep shared buses and pump reservations intact.
  Explicit `light-1` / 1 and `light-2` / 2 returned no placement notes.

Keep `LightControl` in `ui/rhizo-ui/src/manage.rs`, Hub
`PUT /api/v1/nodes/{id}/lights/{actuator_id}`, `lighting::apply` and
[command.light](../../protocol/mqtt-v1.md#515-commandlight--commandslight-hub--node-never-retained).
The shared `LightBank` uses `LightGuard` and `LightOutput`. Keep expiry,
replay and clock checks, 180 s leases renewed every 60 s, OFF at boot and
before sleep. Preserve the always-on profile for this actuator Node.
The COM20 load is separate from the USB budget. `light_output` reports duty,
not a power or light measurement.

| Board | Light resources at 500 Hz | Reserved |
| --- | --- | --- |
| Pico 2 WH | GP16/17, PWM0 A/B, one frequency and independent duty | GP15 PWM7 B pump, GP4/5 I2C, GP0/1 UART |
| DevKitM-1 | GPIO10 LEDC timer 1 channel 1. GPIO4 channel 2 unavailable with M11 switch. SPI camera conflicts with both | GPIO5 timer 0 channel 0 pump, GPIO4 pump switch, GPIO18/19 RS485, GPIO3/2 I2C |

Use a separate Node/channel binding, DFR0457 and matched supply per compatible
bar in each greenhouse. Keep GPIO4 reserved for M11 on Odin. Use another
Node for a second lamp here, with a separate 24 V circuit and pull-down.
No manufacturer-specific driver, greenhouse service or dependency.

## Deferred beyond first light

Second lamp, reset and lease observations, extended limits and thermal checks,
INA260, PAR calibration, unplugged-lamp warnings, schedules and automatic
lighting remain open outside the first-light criteria.
