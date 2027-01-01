# Rhizo MQTT Protocol - v1

**Status:** normative specification. This document is the contract. It is
specific enough that the Node Simulator and the ESP32 firmware can be written
independently and interoperate.

**Conformance language:** MUST / MUST NOT / SHOULD / MAY as in RFC 2119.

> **Revised 2026-08-26, before implementation.** At the time this revision was
> accepted, M1 had not started, so v1 was still unwritten and no compatibility
> was owed. Three changes:
> the four `telemetry/*` topics became one batched `telemetry` topic carrying
> typed measurement samples plus a separate `actuator` state topic
> ([ADR-017](../adr/017-extensible-measurement-model.md)); a retained `policy`
> topic and a Node→Hub `events` topic were added for offline autonomy
> ([ADR-015](../adr/015-node-offline-autonomy.md)); and `node.status` now
> declares Node capabilities
> ([ADR-016](../adr/016-plant-binding-and-policy-model.md)); and a live
> `time` topic carries **Hub time synchronisation over MQTT**, replacing the
> briefly-considered Hub-hosted NTP service
> ([ADR-013](../adr/013-clock-and-time-semantics.md)). See
> [versioning-policy.md](versioning-policy.md) §pre-implementation for why this
> is not a v2.

Related: [ADR-002](../adr/002-mqtt-topic-versioning-and-qos.md) (rationale),
[versioning-policy.md](versioning-policy.md) (evolution rules),
[ADR-013](../adr/013-clock-and-time-semantics.md) (time semantics).

---

## 1. Transport

| Property | Value |
| --- | --- |
| Protocol | MQTT 3.1.1 |
| Broker | Eclipse Mosquitto 2.x |
| Default port | 1883 (plaintext; TLS deferred to M13) |
| Clean session | `true` - MUST |
| Keepalive | 60 s (Node), 30 s (Hub) |
| Authentication | username/password, anonymous access disabled |

**Clean session MUST be `true`** on both Nodes and the Hub. A persistent
session would cause the broker to queue water commands for an offline Node and
deliver the backlog on reconnect, which directly contradicts SAFETY-002.
Retained messages are unaffected by session cleanliness.

Client id MUST equal the `node_id` for Nodes. The Hub uses
`rhizo-hub-{hub_id}`.

---

## 2. Node ID grammar

```text
node_id  =  ALPHANUM  1*30(ALPHANUM / "-")  ALPHANUM
ALPHANUM   =  %x61-7A / %x30-39            ; a-z 0-9
```

- Length 3-32 characters inclusive.
- Lowercase only. Implementations MUST NOT case-fold; an id with an uppercase
  character is invalid, not normalised.
- MUST NOT contain `+`, `#`, `/`, or whitespace. This is a security requirement,
  not a style rule: such characters permit topic injection.

A receiver MUST reject any message whose topic contains an invalid `node_id`.

---

## 3. Topic hierarchy

Base namespace: `rhizo/v1/`

| Topic | Publisher | Subscriber | QoS | Retained |
| --- | --- | --- | --- | --- |
| `rhizo/v1/nodes/{id}/telemetry` | Node | Hub | 1 | no |
| `rhizo/v1/nodes/{id}/actuator` | Node | Hub | 1 | no |
| `rhizo/v1/nodes/{id}/events` | Node | Hub | 1 | no |
| `rhizo/v1/nodes/{id}/status` | Node | Hub | 1 | **yes** |
| `rhizo/v1/nodes/{id}/config` | Hub | Node | 1 | **yes** |
| `rhizo/v1/nodes/{id}/policy` | Hub | Node | 1 | **yes** |
| `rhizo/v1/nodes/{id}/time` | Hub | Node | 1 | **no - never** |
| `rhizo/v1/nodes/{id}/commands/water` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/commands/tare` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/commands/calibrate` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/commands/light` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/commands/result` | Node | Hub | 1 | no |
| `rhizo/v1/nodes/{id}/commands/result/ack` | Hub | Node | 1 | **no - never** |
| `rhizo/v1/nodes/{id}/events/ack` | Hub | Node | 1 | **no - never** |
| `rhizo/v1/nodes/{id}/camera/config` | Hub | Node | 1 | **yes** |
| `rhizo/v1/nodes/{id}/commands/camera` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/camera/captured` | Node | Hub | 1 | no |
| `rhizo/v1/nodes/{id}/camera/grant` | Hub | Node | 1 | **no - never** |
| `rhizo/v1/nodes/{id}/commands/manage` | Hub | Node | 1 | no |
| `rhizo/v1/nodes/{id}/diagnostics` | Node | Hub | 1 | no |

**`telemetry` carries a batch**, not one measurement kind. One message per
sampling cycle, so the sample set shares one envelope and one deduplication key
and cannot be split by a redelivery. Adding a measurement kind costs an enum
variant, not a topic.

**`policy` is separate from `config`** deliberately. Both are retained and
versioned, but `config` tunes a Node while `policy` authorises it to act
alone; they have different validation, different rollback semantics, and very
different safety weight ([ADR-015](../adr/015-node-offline-autonomy.md) §7).

**`events` is Node→Hub replay** of history buffered while isolated. It is not
a second telemetry channel: it carries events that already happened, with
Node-generated ids, deduplicated identically to everything else.

**`events/ack` closes the replay loop** (§5.13). Without it a Node has no way
to learn that its buffered history is safely on the Hub, so it must either keep
replaying it for ever or discard it on a guess. Both are wrong; an explicit
acknowledgement is the only mechanism that lets a bounded buffer be emptied
without losing history.

**`commands/result/ack` closes the result loop** (§5.14), for exactly the same
reason and by exactly the same mechanism. A `command.result` is ledger data: the
Hub's rolling 24-hour budget is derived from the rows results produce
(SAFETY-006), so a result the Hub never commits under-counts delivered volume -
the direction that waters again too soon. QoS 1 does not close this loop, because
QoS 1 acknowledges **hop by hop**: the PUBACK a Node receives for its result is
written by the broker on receipt, and says nothing about whether any Hub read
it, committed it, or survived. An earlier revision of §5.10 stopped the Node's
retry on that PUBACK, which meant a result could be lost by a Hub that crashed
between receipt and commit and never be sent again.

It is a separate exact topic from `commands/result`, so a Node subscribing to
its acknowledgements still never receives its own output.

**`time` MUST NOT be retained.** A retained timestamp is stale the instant it is
stored, and a Node applying one after a reconnect would set its clock to
whenever the message was published. This is the one topic where retention would
be actively harmful in a way that is easy to introduce by accident, so it is
stated twice: here, and in the retention rules below.

### Retention rules - normative

- `status`, `config`, and `policy` MUST be published with the retain flag set.
- **All other topics MUST NOT be published with the retain flag set.**
  Publishing a retained message on any `commands/*` topic is a protocol
  violation: the broker would redeliver it on every reconnect indefinitely,
  causing repeated watering. Publishing retained telemetry is also a violation:
  it would be served to new subscribers as though current.
- **`time` in particular MUST NOT be retained.** A retained timestamp would be
  delivered to a reconnecting Node as though current, moving its clock
  backwards to the moment of publication and making expired commands appear
  valid - a direct route to violating SAFETY-002.
- **`events/ack` and `commands/result/ack` MUST NOT be retained**, for the same
  shape of reason. An acknowledgement is a statement about one moment: "as of
  now, this is committed here." Retained, the broker would repeat that statement
  to a Node reconnecting hours later, and the Node would delete buffered
  history - or a pending result - on the strength of a claim about a database
  that may since have been restored from an older backup. Acknowledgements are
  live messages or they are nothing.

### Subscriptions

- The Hub subscribes to `rhizo/v1/nodes/+/#`.
- A Node MUST subscribe to exactly these **thirteen exact topics**, and to no
  wildcard (a Node without a camera ignores the three camera topics; a Node
  without an update client refuses `commands/manage` as `unsupported`):

  | | |
  | --- | --- |
  | `rhizo/v1/nodes/{own_id}/config` | `rhizo/v1/nodes/{own_id}/commands/water` |
  | `rhizo/v1/nodes/{own_id}/policy` | `rhizo/v1/nodes/{own_id}/commands/tare` |
  | `rhizo/v1/nodes/{own_id}/time` | `rhizo/v1/nodes/{own_id}/commands/calibrate` |
  | `rhizo/v1/nodes/{own_id}/events/ack` | `rhizo/v1/nodes/{own_id}/commands/result/ack` |
  | `rhizo/v1/nodes/{own_id}/camera/config` | `rhizo/v1/nodes/{own_id}/commands/light` |
  | `rhizo/v1/nodes/{own_id}/camera/grant` | `rhizo/v1/nodes/{own_id}/commands/camera` |
  | | `rhizo/v1/nodes/{own_id}/commands/manage` |

- A Node MUST NOT subscribe to `telemetry`, `actuator`, `events`, `status`,
  `camera/captured`, `diagnostics` or `commands/result`, all of which it publishes.

  `commands/result/ack` and `commands/result` are distinct exact topics, so
  subscribing to the first does not deliver the second. This is precisely the
  property the exact form exists to guarantee, and it is why the acknowledgement
  is a child of the result topic rather than a `commands/+` sibling.

**Exact topics, not `commands/+`.** An earlier revision specified a
`commands/+` filter. That filter also matches `commands/result`, which is the
Node's own output, and MQTT 3.1.1 offers no way to subtract a child from a
wildcard and no "no local" subscription option. A Node holding it was
therefore delivered every result it published, and the rule had to be softened
to "receive it but never act on it" - a property of the dispatch code rather
than of the wire, one refactor away from being untrue, and paid for in
round-trips in the meantime.

Exact topics make it a property of the subscription set instead: the broker
cannot deliver the Node its own output, so no code has to remember not to act
on it. The cost is that adding a command kind adds a subscription; that is a
one-line change to a list this specification already enumerates, made at the
same time as the new topic itself, and it is checked by conformance (§11).

**Adding a command kind is therefore a protocol change, by design.** A Node
built against v1 will not receive a topic v1 does not define, which is the
correct behaviour: an unreceived command produces no result and the Hub marks
it failed, whereas a wildcard would deliver a payload the Node cannot parse
and must discard anyway. The wildcard bought nothing but the delivery of the
Node's own results.

### QoS

QoS 1 for everything. QoS 0 and QoS 2 MUST NOT be used. Consumers MUST be
idempotent (§6).

---

## 4. Message envelope

Every payload on every topic is a JSON object with this envelope:

```json
{
  "v": 1,
  "kind": "telemetry.batch",
  "message_id": "018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6a20",
  "node_id": "node-01",
  "boot_id": "018fd6b0-1122-4000-8000-aabbccddeeff",
  "sequence": 81273,
  "node_time_ms": 1756121400000,
  "clock_synced": true,
  "data": { }
}
```

### Envelope fields

| Field | Type | Required | Rules |
| --- | --- | --- | --- |
| `v` | integer | yes | MUST be `1`. A receiver MUST reject any other value. |
| `kind` | string | yes | see §5; MUST match the topic |
| `message_id` | UUID string | yes | **UUIDv7**; globally unique transport identity |
| `node_id` | string | yes | MUST equal the `node_id` in the topic |
| `boot_id` | UUID string | yes for Node→Hub | regenerated at every Node boot |
| `sequence` | integer ≥ 0 | yes for Node→Hub | monotonically increasing within a `boot_id` |
| `node_time_ms` | integer | no | Unix epoch ms UTC; advisory only |
| `clock_synced` | boolean | yes for Node→Hub | `false` means `node_time_ms` is meaningless |
| `data` | object | yes | kind-specific payload |

Notes:

- **`message_id` MUST be UUIDv7.** Time-ordered ids sort usefully as a primary
  key and give a cheap consistency check on Node clocks. A Node without a
  synced clock MAY emit UUIDv4 and MUST set `clock_synced: false`.
- **`node_id` is duplicated** in the payload deliberately. A receiver MUST
  reject a message where the payload `node_id` differs from the topic
  `node_id` - the mismatch indicates misrouting or spoofing, and guessing is
  worse than refusing.
- **`sequence` is not the dedup key.** It is used only for gap and regression
  detection. A Node that reboots may legitimately reuse a sequence value.
- Unknown fields MUST be ignored by receivers (forward compatibility, §9).

### Numeric conventions

- All floats are JSON numbers. `NaN` and `Infinity` MUST NOT be emitted; a
  sensor producing a non-finite value MUST publish `null` for that field.
- **Measurement units come from the `kind`** (§5.1), never from the sender's
  choice. The `unit` field is a consistency check and a mismatch is a rejection.
- For non-measurement fields, units remain encoded in the field name (`_ml`,
  `_ms`, `_seconds`, `_percent`), so changing one requires a rename and is
  therefore a breaking change (§9).
- Absent optional fields MAY be omitted or sent as `null`; the two are
  equivalent.

---

## 5. Message kinds and payloads

### 5.1 Measurement kinds - normative

Every measurement is a typed `kind` with **exactly one canonical unit** and a
physical plausibility range, defined once in `rhizo-mqtt-contract` as compile-time
data the firmware can use ([ADR-017](../adr/017-extensible-measurement-model.md)).

| `kind` | Unit | Class | Valid range |
| --- | --- | --- | --- |
| `soil_moisture` | `vwc_percent` | scalar | 0.0 - 100.0 |
| `soil_temperature` | `celsius` | scalar | −20.0 - 80.0 |
| `soil_ec` | `us_cm` | scalar | 0 - 20000 |
| `soil_ph` | `ph` | scalar | 0.0 - 14.0 |
| `ambient_temperature` | `celsius` | scalar | −40.0 - 85.0 |
| `ambient_humidity` | `percent_rh` | scalar | 0.0 - 100.0 |
| `illuminance` | `lux` | scalar | 0.0 - 200000.0 |
| `pot_weight` | `gram` | scalar | 0.0 - 100000.0 |
| `tank_level` | `percent` | scalar | 0.0 - 100.0 |
| `leak_state` | `boolean` | boolean | - |
| `nitrate_concentration` | `mg_l` | scalar | 0.0 - 5000.0 |
| `battery_voltage` | `volt` | scalar | 0.0 - 30.0 |
| `battery_percent` | `percent` | scalar | 0.0 - 100.0 |
| `ppfd` | `umol_m2_s` | scalar | 0.0 - 3000.0 |
| `load_voltage` | `volt` | scalar | 0.0 - 36.0 |
| `load_current` | `ampere` | scalar | −15.0 - 15.0 |
| `load_power` | `watt` | scalar | 0.0 - 540.0 |
| `tank_high` | `boolean` | boolean | - |
| `light_output` | `percent` | scalar | 0.0 - 100.0 |
| `rainfall_total` | `millimetre` | scalar | 0.0 - 429497.0 |
| `rain_tips` | `count` | scalar | 0 - 4294967295 |
| `rain_gauge_uptime` | `minute` | scalar | 0 - 65535 |
| `pd_voltage` | `volt` | scalar | 0.0 - 20.0 |
| `pd_current` | `ampere` | scalar | 0.0 - 5.0 |
| `battery_current` | `ampere` | scalar | −32.768 - 32.767 |
| `battery_power` | `watt` | scalar | −32.768 - 32.767 |
| `battery_remaining_capacity` | `milliampere_hour` | scalar | 0 - 65535 |
| `battery_full_capacity` | `milliampere_hour` | scalar | 0 - 65535 |
| `battery_temperature` | `celsius` | scalar | −40.0 - 125.0 |
| `battery_health` | `percent` | scalar | 0.0 - 100.0 |
| `battery_gauge_event` | `count` | scalar | 0 - 255 |
| `scale_raw` | `count` | scalar | −8388608 - 8388607 |
| `scale_spread` | `count` | scalar | 0 - 16777215 |
| `scale_event` | `count` | scalar | 0 - 255 |

Rules:

- A receiver MUST decode an unrecognised `unit` to `unknown` rather than
  rejecting the batch. A recognised kind with that unit fails sample
  validation, so only that sample is lost (added 2026-12-22; receivers built
  before then reject the whole batch, so update the Hub with the Nodes).
- `ppfd`, `illuminance` and `light_output` are never a policy's control
  measurement. `load_voltage`, `load_current` and `load_power` are advisory
  power telemetry like `battery_voltage`. `pd_voltage` and `pd_current` are
  the contract a USB Power Delivery sink reports (HUSB238): what the source
  agreed to, not a measurement, and like all power telemetry never a policy
  input. Without a PD contract the sample is `suspect`. `tank_high` is reported only; the
  pump's reservoir veto remains `tank_level` against `tank.min_percent`.
- The rain kinds are counters of a tipping-bucket gauge (§5.16): never a
  policy's control measurement.
- `scale_raw` is a load cell's raw ADC mean of one burst, `scale_spread` the
  spread of that burst and `scale_event` what a scale module did on its own (0
  nothing, 1 its tare button, 2 its own calibration). They are diagnostics: the
  Hub converts raw counts with the calibration of that physical scale, and only
  the resulting `pot_weight` may be a control measurement (ADR-020 amendments).
- `ppfd` and `illuminance` are different quantities: PPFD counts photons in
  400-700 nm, lux is weighted for the human eye. Neither is converted into the
  other anywhere in the system.
- A sender MUST use the canonical unit for the kind. The `unit` field is a
  **check, not a choice**: a sample whose `unit` disagrees with its `kind` MUST be
  rejected.
- A receiver MUST decode an unrecognised `kind` to `Unknown`, MUST store the
  sample, and MUST treat it as **advisory only** - it never gates actuation
  (SAFETY-012).
- `battery_voltage` and `battery_percent` are **advisory telemetry and nothing
  more**. They are chartable and alertable like any other kind, and no watering
  or safety decision may read them
  ([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) §7). A Node that
  cannot measure them omits them entirely - **absent, never zero, never a
  guess** - and `battery_percent` is published only from a configured chemistry
  curve, for the same reason an uncalibrated probe publishes `null`.
- The `battery_*` kinds of a fuel gauge (ADR-036) are power telemetry like
  `battery_voltage`: never a policy input. `battery_current` and
  `battery_power` are positive into the battery. `battery_percent`,
  `battery_remaining_capacity` and `battery_full_capacity` from a gauge are the
  gauge's own estimates, not measured energy. `battery_temperature` is the
  temperature the gauge works with (its die unless a cell thermistor is set).
  A gauge publishes only the kinds its family measures (a MAX17043 or DFR0528:
  voltage and charge), so a receiver shows the rest as unavailable.
  `battery_gauge_event`: 0 nothing, 1 configuration restored after the gauge lost
  it, 2 configuration written, 3 sealed with an unknown key, 4 another chemistry
  variant than configured, 5 configuration update given up, 6 low-charge alert
  flag cleared, 7 initialising; 1, 2 and 6 once, 3, 4, 5 and 7 at every reading
  while they last. A reading not settled (initialising, just powered, no battery
  detected, wrong variant) is `suspect`.
- `nitrate_concentration` is publishable **only** by a genuinely calibrated ion
  sensor, and SHOULD carry `calibration_ref`. There is deliberately **no kind for
  nitrogen, phosphorus, or potassium**: cheap "NPK" probes derive those from EC by
  an undisclosed formula, and publishing them would be a false claim about a real
  plant. EC is EC.

### 5.2 `telemetry.batch` → `telemetry`

One message per sampling cycle, carrying every sample taken in that cycle.

```json
{
  "v": 1, "kind": "telemetry.batch",
  "message_id": "018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6a20",
  "node_id": "node-01",
  "boot_id": "018fd6b0-1122-4000-8000-aabbccddeeff",
  "sequence": 81273,
  "node_time_ms": 1756121400000,
  "clock_synced": true,
  "data": {
    "batch_id": "018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6a21",
    "samples": [
      { "point": "default", "kind": "soil_moisture",
        "value": 31.7, "unit": "vwc_percent", "quality": "ok",
        "sensor_id": "soil-0" },
      { "point": "default", "kind": "soil_temperature",
        "value": 21.4, "unit": "celsius", "quality": "ok",
        "sensor_id": "soil-0" },
      { "point": "default", "kind": "soil_ec",
        "value": 840, "unit": "us_cm", "quality": "uncalibrated",
        "sensor_id": "soil-0" },
      { "point": "reservoir", "kind": "tank_level",
        "value": 72.0, "unit": "percent", "quality": "ok",
        "sensor_id": "tank-0" },
      { "point": "tray", "kind": "leak_state",
        "value": false, "unit": "boolean", "quality": "ok",
        "sensor_id": "leak-0" }
    ]
  }
}
```

| Field | Type | Required | Rules |
| --- | --- | --- | --- |
| `batch_id` | UUID | yes | groups the cycle; stored so charts can align samples |
| `samples` | array | yes | 1-64 entries; an empty batch MUST NOT be published |
| `samples[].point` | string | no, default `"default"` | node_id grammar; e.g. `depth_30cm`, `ambient` |
| `samples[].kind` | string | yes | §5.1 |
| `samples[].value` | number \| boolean \| null | yes | `null` means "read failed"; see below |
| `samples[].unit` | string | yes | MUST match the kind's canonical unit |
| `samples[].quality` | string | yes | `ok` \| `uncalibrated` \| `suspect` \| `fault` |
| `samples[].sensor_id` | string | no | MUST match a declared capability when present |
| `samples[].calibration_ref` | string | no | opaque reference to a calibration record |
| `age_ms` | integer | no | milliseconds from acquisition to publication, monotonic within one boot, estimated across a restart as described below, `0` for a live cycle |

Normative behaviour:

- A read failure MUST publish the sample with `"value": null` and
  `"quality": "fault"`. It MUST NOT publish the last good value, and MUST NOT
  omit the sample silently - a repeated stale value would defeat both staleness
  and stuck-sensor detection.
- An uncalibrated sensor MUST publish `"quality": "uncalibrated"`. The Hub stores
  it and MUST NOT use it for control (SAFETY-005, SAFETY-017).
- One sample out of range does **not** invalidate the batch. The receiver stores
  that sample with a null value and raises `sensor_invalid`, keeping the rest
  (§10).
- A Node MUST publish all samples of one cycle in one batch. Splitting a cycle
  across messages breaks batch atomicity and is a conformance failure.
- **A batch buffered while disconnected SHOULD carry `age_ms`.** It is exact
  within one boot whether or not the clock was ever synchronised, so a reading
  taken offline before the first `hub.time` keeps its place. The Hub stores
  the reading at `node_time_ms - age_ms` when the envelope says
  `clock_synced: true`, otherwise at its own arrival time minus `age_ms`, which
  is late by the transit time only. Never later than arrival. It records which
  in `time_basis` (`node_clock`, `arrival_offset`, or `arrival` for a batch
  without `age_ms`), so a reconstructed time is never presented as measured.
  For a checkpoint from an earlier boot, the Node MUST have recorded a UTC
  estimate from that boot's last accepted Hub time plus monotonic elapsed
  time. It MUST wait for a fresh sync later than that estimate, subtract the
  saved time from the current Hub-based time for `age_ms`, and preserve the
  original `batch_id` for deduplication. The envelope belongs to the sending
  boot. The estimate includes oscillator drift and MUST NOT restore clock
  validity or credit elapsed time to a watering budget.

### 5.3 `actuator.state` → `actuator`

Published when actuator state changes, not periodically. Actuator state is state,
not a measurement, which is why it is not in the batch.

```json
"data": {
  "actuator_id": "pump-0",
  "kind": "irrigation_pump",
  "active": false,
  "last_run_ms": 6120,
  "delivered_today_ml": 90.0,
  "faulted": false
}
```

### 5.4 `node.events` → `events` (Node → Hub)

Replay of history buffered while the Node was isolated
([ADR-015](../adr/015-node-offline-autonomy.md) §6, §8). Sent in batches after
reconnection, oldest first.

```json
"data": {
  "replay": true,
  "complete": false,
  "events": [
    { "event_id": "018fd7c0-…", "node_seq": 4411, "tier": "audit",
      "kind": "watering.offline_autonomous",
      "monotonic_ms": 8814000, "node_time_ms": null,
      "detail": { "plant_id": "monstera-01", "policy_version": 7,
                  "delivered_ml": 35.0,
                  "trigger_value": 26.4, "duration_ms": 4270 } },
    { "event_id": "018fd7c1-…", "node_seq": 4412, "tier": "audit",
      "kind": "offline.refused",
      "monotonic_ms": 32400000,
      "detail": { "reason": "tank_unknown" } },
    { "event_id": "018fd7c2-…", "node_seq": 4413, "tier": "audit",
      "kind": "history.gap",
      "detail": { "from_seq": 4100, "to_seq": 4380,
                  "lost_count": 281, "lost_tier": "telemetry" } }
  ]
}
```

| Field | Type | Rules |
| --- | --- | --- |
| `replay` | boolean | `true` for buffered history, `false` for live events |
| `complete` | boolean | `true` on the final batch of this replay attempt; sender framing only, not proof of a contiguous committed prefix or safe reconciliation |
| `events[].event_id` | UUID | generated **once** at buffering time; MUST be stable across every replay |
| `events[].node_seq` | integer | strictly increasing for the lifetime of the Node, across reboots; used to detect gaps and to acknowledge (§5.13) |
| `prefix` | object \| absent | where this batch starts in the Node buffer (§5.13); optional, absent from Nodes built before it |
| `prefix.acked_through_node_seq` | integer \| null | every event at or below it was acknowledged and is no longer held; `null` if none was |
| `prefix.after_node_seq` | integer \| null | every event at or below it is acknowledged or in an earlier batch of this replay; `null` if the batch starts the Node's history |
| `events[].tier` | string | `audit` \| `telemetry` |
| `events[].monotonic_ms` | integer | elapsed since boot - always meaningful |
| `events[].node_time_ms` | integer \| null | wall time if the clock was synced; `null` otherwise |

**When a replayed dose counts (Hub, M11-018).** The Hub dates a `watering.offline_autonomous`
event for the pause and the rolling 24-hour total as: its own arrival time when the event has
no `node_time_ms`; otherwise `node_time_ms`, moved later by how far the batch envelope's
`node_time_ms` is behind the Hub's arrival time when the envelope says `clock_synced: true`,
and never later than arrival. A Node clock behind the Hub's therefore cannot make a dose look
older, and one ahead cannot date it in the future.

Normative behaviour:

- A Node MUST NOT regenerate `event_id` on replay. A regenerated id defeats
  deduplication and would create duplicate history (SAFETY-016).
- **A `watering.offline_autonomous` event SHOULD carry `detail.plant_id`**: the
  `plant_id` of the `OfflinePolicy` the Node evaluated when it delivered the
  dose. A replayed dose has to name its own subject.

  The Hub otherwise has to infer ownership from the actuator bindings that
  exist *at replay time*, which is a different fact from the one that was true
  when the water went into the pot. Bindings are editable, and an isolated
  Node is exactly the situation in which an operator has time to edit them:
  move the pump from plant A to plant B while A is alone, and A's autonomous
  dose lands in B's budget. That is wrong in both directions at once - A, which
  really was watered, keeps a clean budget and may be watered again immediately,
  while B is charged for water it never received.

  The field is optional so that a v1 Node built before it existed remains
  conformant. A Hub receiving a dose with no `plant_id`, or one naming a plant
  it does not know, MUST fall back to binding-based attribution and SHOULD
  record that it did so. It MUST NOT fail the replay over an unrecognised name:
  a rejected replay wedges reconciliation, which is far worse than an
  approximate charge.
- A Node MUST retain replayed events until the Hub acknowledges them with an
  `event.ack` (§5.13), so a Hub crash mid-reconciliation loses nothing.
  QoS 1 is not sufficient and MUST NOT be treated as sufficient: it gives the
  Node the *broker's* acknowledgement, not the Hub's, and the broker acks a
  message the Hub may never have committed. An unacknowledged replay is
  repeated on the next reconnection; the Hub deduplicates on `event_id`, so
  repeating costs bandwidth and nothing else, while discarding on a guess loses
  history permanently.
- A `history.gap` event MUST be emitted whenever eviction loses events, carrying
  the lost `node_seq` range and count (SAFETY-020).
- **A `history.gap` marker takes its `node_seq` when it is first sent, not
  when the loss occurs.** A run of losses is accumulated locally - range widened
  and count raised - for as long as it has not been transmitted; the moment it
  enters a replay batch it is fixed and never changes again, and any later loss
  opens a new marker with its own `event_id`.

  Both halves are load-bearing. A marker that could still change after being
  sent would be dropped by the Hub's own deduplication as a duplicate of the
  smaller earlier version, permanently under-reporting the loss. And a marker
  that took its sequence at the moment of the first loss would sit *below*
  events buffered afterwards, so a cumulative acknowledgement covering those
  events would also cover a marker the Hub had never received - and, because
  acknowledgement only moves forward, no later acknowledgement could ever cover
  it again. Allocating the sequence at send time makes a marker's sequence
  always higher than anything the Hub could have acknowledged, because it did
  not exist when the Hub spoke. The position of the loss is carried by
  `from_seq`/`to_seq`, which is where it belongs.
- **An acknowledgement never applies to an unsent gap**, which follows from the
  rule above rather than needing a special case: a Node MUST NOT discard a
  gap marker that has not yet appeared in a replay batch, however high the
  acknowledged sequence.
- The Hub MUST NOT issue a water command to a plant whose replay has not
  reported `"complete": true` (SAFETY-016). This is necessary but not
  sufficient: `complete` says only that the sender reached its final batch. A
  non-empty suffix-only replay can report `complete: true` while the Hub holds
  no provable contiguous prefix; that state remains unacknowledgeable and MUST
  NOT be considered safely reconciled merely because `complete` is true.

### 5.5 `node.status` → `status` (retained)

Published retained on connect, on config change, and at least every
`5 × telemetry_interval` as a heartbeat.

```json
{
  "v": 1, "kind": "node.status",
  "message_id": "018fd6c4-…", "node_id": "node-01",
  "boot_id": "018fd6b0-…", "sequence": 1,
  "node_time_ms": 1756121400000, "clock_synced": true,
  "data": {
    "boot_generation": 42,
    "status": "online",
    "firmware_version": "0.1.0",
    "protocol_version": 1,
    "applied_config_version": 7,
    "uptime_ms": 912344,
    "free_heap_bytes": 143216,
    "rssi_dbm": -58,
    "applied_policy_versions": { "monstera-01": 7 },
    "connectivity": { "mode": "connected", "isolated_ms": 0 },
    "power": {
      "mode": "battery",
      "wake_interval_seconds": 900,
      "wake_reason": "timer",
      "battery_mv": 3280,
      "awake_ms": 4120
    },

    "capabilities": {
      "sensors": [
        { "sensor_id": "soil-0", "point": "default",
          "kinds": ["soil_moisture", "soil_temperature", "soil_ec"],
          "present": true, "healthy": true, "errors": 0,
          "calibrated": true },
        { "sensor_id": "tank-0", "point": "reservoir",
          "kinds": ["tank_level"],
          "present": true, "healthy": true, "errors": 0 },
        { "sensor_id": "leak-0", "point": "tray",
          "kinds": ["leak_state"],
          "present": true, "healthy": true, "errors": 0 }
      ],
      "actuators": [
        { "actuator_id": "pump-0", "kind": "irrigation_pump",
          "present": true, "healthy": true }
      ]
    },

    "limits": {
      "max_run_seconds": 20,
      "max_ml_per_run": 80.0,
      "max_daily_ml": 500.0
    }
  }
}
```

`limits` reports the compile-time hard limits for observability. **Reporting is
one-way.** No message can change them (SAFETY-007).

`boot_generation` is a positive monotonic counter persisted by the Node and
incremented before each boot is announced. It orders status effects across
random `boot_id` values; it is not a replacement for `boot_id`, and it MUST NOT
be derived from the Node wall clock. Losing or rolling this counter back is a
persistent-state fault, not permission to make an old boot current again.

Within one `boot_generation`, normal status publications are ordered by the
envelope `sequence`. The fixed `sequence: 0` LWT is one terminal logical status
identified by its `message_id`. The Hub stores only the current generation,
normal-status high-water sequence, and current boot's LWT identity. An LWT of the
current boot is a loss if the Hub holds the Node as online, or if it has not seen this
LWT yet. Otherwise it is a repeat. Neither an old retained status nor an LWT
refreshes `last_seen_at`.

`status` MUST be one of `"online"` or `"offline"`.

#### Capabilities - normative

`capabilities` is how a Node **declares** what it can do. The Hub MUST NOT
assume any capability that was not declared: `node == pump controller` is not
an assumption this protocol permits
([ADR-016](../adr/016-plant-binding-and-policy-model.md)).

| Field | Rules |
| --- | --- |
| `sensors[].sensor_id` | node_id grammar; stable across reboots; unique per Node |
| `sensors[].kinds` | the measurement kinds this sensor can produce (§5.1) |
| `sensors[].point` | default measurement point for its samples |
| `sensors[].calibrated` | absent means "not applicable"; `false` means samples will carry `quality: "uncalibrated"` |
| `actuators[].actuator_id` | stable, unique per Node |
| `actuators[].kind` | `irrigation_pump` in V1. `valve`, `grow_light`, `fan`, `heater`, `humidifier`, `fertiliser_dosing_pump` are **reserved** - representable, with no implementation and no automation semantics |

A Node with **no actuators** is a normal, fully supported Node. A Hub MUST
reject a binding or a policy naming a capability the Node did not declare.

#### Manifest - normative

All fields are optional. A Node without them is described by its `capabilities`
alone. Example: `test/fixtures/protocol/valid/status-with-manifest.json`.

| Field | Meaning |
| --- | --- |
| `hardware` | `manifest_version` (1), compiled `board`, `chip`, and if known `board_revision`, `chip_revision`, `power_modes`, `flash_bytes`, `heap_bytes` and `sleep_limits`. `simulated: true` only from the simulator: nothing it reports was measured, and the Hub keeps its calibrations apart |
| `firmware` | `update`: `two_slot` or `none`, and `active_slot`. Two slots do not mean that an update client exists. `slots[]` lists each with `size_bytes` and `has_image` |
| `commands` | Commands the Node accepts, by the last topic part. The Hub MUST refuse any other. Absent means only the commands that existed before this field |
| `water_usage` | `delivered_24h_ml`, `remaining_ml` and the locally set `pump_rate_ml_per_min` range. Calculated from run time. The Hub MUST NOT use it to allow a dose |
| `pump_blocks` | Why the Node would refuse a dose now, as codes. Empty means no reason; absent means not reported. Informative: the Hub MUST NOT read an empty list as a permission |
| `memory` | `min_free_heap_bytes` and `min_free_stack_bytes`, the least since the start |
| `config_rejected` | `config_version` and `reason` of the newest `node.config` this Node refused (§5.7), until one is applied. Not persisted. Reasons: `invalid`, `peripherals`, `resources`, `version_jump`, `too_often`, `watering`, `pump_limit`; an unknown one is shown as text. A report: the Node runs `applied_config_version` either way |
| `sensors[]`, `actuators[]`, `displays[]` | May add `model` (key in `docs/hardware/catalog.json`), `bus`, `evidence` and `firmware` (the part's own firmware version as it reports it, for a module with an MCU such as the DFR0528: `0x11`) |
| `actuators[].supply_switch` | Catalog key of a switch in the actuator's supply line that the Node turns on only while it runs, for example `dfr0457` (M11-019). Absent: the supply is always on. A claim of the operator, never a permission; driven by the same MCU, so not an independent stop |

`evidence` is `detected` (the part gave its own identity), `responding`,
`configured` (does not answer now) or `not_verifiable` (no return signal). A
receiver MUST read an unknown value as "not known to be there".

`sleep_limits` (`max_sleep_seconds`, `min_awake_seconds_per_day`,
`awake_seconds_after_reset`) says how the Node bounds a sleep that the Hub asks for
([threat model](../architecture/threat-model.md#keeping-a-node-switched-off)). The Hub
MUST NOT set `battery` mode on a Node that does not report it. Codes of `pump_blocks`:
`clock_unsynced`, `leak_detected`, `leak_unknown`, `tank_unknown`, `tank_low`, `pump_fault`,
`pump_disabled`, `pump_rate_unset`, `pump_rate_outside`, `node_daily_limit`, `pump_pause`.
Example with these fields: `test/fixtures/protocol/valid/status-with-limits.json`.

A manifest is a claim. It MUST NOT grant a permission, a binding or a limit
([ADR-025](../adr/025-hardware-manifest.md)). A Last Will carries none of it, and
the Hub keeps the last one the Node sent.

`applied_policy_versions` maps `plant_id` to the offline policy version currently
active on this Node, so the Hub can detect policy drift the same way it
detects config drift (§5.11).

`connectivity.mode` is the Node's own view: `connected`, or `isolated` with
`isolated_ms` giving the elapsed duration. It is advisory - the Hub determines
liveness from message arrival - but it is what lets the UI say "this Node ran
alone for six hours" after a reconnection.

#### Power - normative

The `power` block is optional and reports the Node's own view of its power
mode, all of it **advisory** in the same sense as `connectivity`
([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) §2).

| Field | Meaning |
| --- | --- |
| `mode` | `always_on` or `battery`, as actually applied |
| `wake_interval_seconds` | the interval the Node is actually using |
| `expected_wake_ms` | **diagnostic only** - see below |
| `wake_reason` | `timer`, `cold_boot`, `external`, `watchdog`, or an unrecognised value |
| `battery_mv` | supply voltage, omitted where the hardware cannot measure it |
| `awake_ms` | how long this wake has lasted so far |
| `cycle` | optional evidence about this wake, in `battery` mode only - see below |

`power.cycle` exists for reliability analysis. Nothing may use it for liveness,
safety or watering. Times are milliseconds since the firmware started.

| `cycle` field | Meaning |
| --- | --- |
| `wake_count` | timer wakes since the last cold boot; a gap is wakes the Hub never heard from |
| `failed_wakes`, `failed_streak` | earlier wakes that delivered no telemetry: all, and directly before this one |
| `last_failure` | `wifi`, `mqtt` or `publish`: how far the last failed wake got |
| `slept_ms` | measured sleep before this wake, by the RTC counter, start-up included |
| `wifi_ms`, `mqtt_ms` | when Wi-Fi had an address and the broker accepted the session |
| `sensor_errors` | failed soil reads in the last sample |
| `telemetry_acked` | the broker acknowledged this wake's telemetry |

The Hub stores the whole `power` block in the detail of its `node_slept` and
`node_woke` events. A new `boot_id` with `wake_reason: "timer"` is a wake and
not a `node_restart`.

**`expected_wake_ms` MUST NOT be applied to any clock, by anything.** It appears
on a *retained* message, and a retained timestamp applied to a clock is precisely
the failure the `time` topic's retention prohibition exists to prevent (§3). Only
`hub.time`, which is never retained, sets a clock. The Hub derives the
authoritative wake window from its own `received_at` plus the interval it
configured, so a Node with a wrong clock cannot make itself look punctual -
the same reasoning that makes staleness use `received_at` (SAFETY-005).

`wake_reason` is what lets the Node distinguish a deep-sleep timer wake, where
its RTC counter measured the elapsed time, from a reset, where it did not
(SAFETY-015).

A `power` block that is absent declares nothing, and an unrecognised `mode`
declares `always_on`. The two are **not** the same: absence is what a v1 status
written before [ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md)
carries, and it leaves whatever the Hub already knew about the Node alone; an
unrecognised mode is an explicit declaration and retires any battery state the
Node had. Both resolve towards *stays reachable*, which is the SAFETY-012
direction.

Neither `wake_interval_seconds` nor any other field of this block is a safety
input. `wake_interval_seconds` describes the Node's *liveness* cadence and is
bounded where it is consumed; the freshness threshold that decides whether a
measurement may be acted upon derives from the configured telemetry interval and
never from a power field (SAFETY-005, [PRD 040](../prd/040-node-registry-and-health.md)
F-040-26).

### 5.6 Last Will and Testament

Every Node MUST configure an LWT at connect time:

```text
topic  : rhizo/v1/nodes/{node_id}/status
qos    : 1
retain : true
payload:
```

```json
{
  "v": 1, "kind": "node.status",
  "message_id": "<UUID generated at connect time>",
  "node_id": "node-01",
  "boot_id": "018fd6b0-…", "sequence": 0,
  "clock_synced": false,
  "data": { "boot_generation": 42, "status": "offline", "reason": "connection_lost" }
}
```

The LWT payload is fixed at connect time, so its `message_id` is generated then.
A Node that reconnects without a restart and is lost again therefore sends the same
`message_id` twice. The Hub MUST count the second one as a new loss when a newer status
of the same boot came between them. If a late copy of an old will is
mistaken for a loss, the next status of the Node corrects it.

On a clean disconnect a Node SHOULD publish `status: offline` with
`reason: "shutdown"` before disconnecting.

#### Announced sleep - normative

A Node entering deep sleep MUST publish a retained `node.status` with
`status: "offline"`, `reason: "sleeping"`, and its `power` block **before**
disconnecting, and MUST observe the QoS 1 acknowledgement first. This replaces
the retained online status, so a fresh subscriber sees a sleeping Node rather
than a stale online one.

`reason` is therefore one of `connection_lost`, `shutdown`, or `sleeping`. A
receiver MUST decode an unrecognised `reason` to `connection_lost`: uncertainty
resolves to *unexpectedly absent*, never to *peacefully asleep* (SAFETY-012,
SAFETY-021).

An announcement is valid only if it carries a `power` block declaring
`mode: "battery"` and a `wake_interval_seconds` within `30 - 86400`. A receiver
MUST **reject** an announcement that does not - never clamp it, and never open a
window on a default. The three ways to fail are an out-of-range interval, a
non-battery declaration, and a missing block, and each has a fixture under
`test/fixtures/protocol/invalid/status_sleep_wake_interval/`; the accepted form
is `test/fixtures/protocol/valid/status-sleeping.json`. A rejected announcement
is an ordinary unexplained absence, so the Node derives `isolated`.

**The Last Will stays armed regardless.** A Node that drops its session without
announcing still fires `connection_lost`, which is what keeps an announced sleep
distinguishable from a crash, a flat battery, or an unplugged node. Only an
announcement opens a wake window, and the window is bounded by the Hub's own
clock - so a sleeping Node that stops waking surfaces as absent rather than
hiding in the sleep state indefinitely.

### 5.7 `node.config` → `config` (retained, Hub → Node)

```json
{
  "v": 1, "kind": "node.config",
  "message_id": "018fd7a0-…",
  "node_id": "node-01",
  "data": {
    "config_version": 7,
    "telemetry_interval_seconds": 300,
    "pump": { "ml_per_second": 8.2, "enabled": true },
    "tank": { "min_percent": 15.0 },
    "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
    "power": {
      "mode": "battery",
      "wake_interval_seconds": 900,
      "sensor_warmup_ms": 3000,
      "awake_budget_seconds": 30
    }
  }
}
```

| Field | Type | Range |
| --- | --- | --- |
| `config_version` | integer | monotonically increasing, Hub-owned |
| `telemetry_interval_seconds` | integer | 10 - 3600 |
| `pump.ml_per_second` | float | 0.1 - 100.0; firmware treats a rate outside the range set over USB as no pump |
| `pump.enabled` | boolean | `false` stops a running dose on receipt; `true` arms only from a configuration newer than one the Node had stored (after every boot, and never from the first one a Node with no stored configuration applies) |
| `pump.run_limit_seconds` | integer, optional | 1 - 20; can only shorten a run |
| `pump.cooldown_seconds` | integer, optional | 0 - 86400; can only lengthen the compiled 60 s |
| `tank.min_percent` | float | 0.0 - 100.0 |
| `power.mode` | enum | `always_on` \| `battery` |
| `power.wake_interval_seconds` | integer | 30 - 86400 |
| `power.sensor_warmup_ms` | integer | 0 - 60000 |
| `power.awake_budget_seconds` | integer | 5 - 300 |
| `peripherals.sht45`, `peripherals.veml7700` | boolean, optional | fitted or not |
| `peripherals.par` | integer, optional | SEN0641 Modbus address 1 - 247, 0 for none |
| `peripherals.oled` | integer, optional | SH1106 address 0x3C or 0x3D, 0 for none |
| `peripherals.soil` | 3 integers, optional | SEN0601 addresses 1 - 247 the Node polls, 0 for an unused place; all 0: none (`config.hardware`) |
| `peripherals.soil_cal` | 3 objects, optional | `address` (0 unused), `raw_low`, `vwc_low`, `raw_high`, `vwc_high` in tenths of a percent (`config.hardware`) |
| `peripherals.tank`, `.leak`, `.tank_high` | boolean, optional | contact fitted; never its inversion (`config.hardware`) |
| `peripherals.pump_switch` | boolean, optional | a DFR0457 switches the pump driver's supply (`config.hardware`) |
| `peripherals.lights` | integer 0 - 15, optional | light channels fitted, bit 0 for channel 1 (`config.hardware`) |
| `peripherals.ina260` | 4 objects, optional | `address` 0x40 - 0x4F (0 unused) and `point` (`pump`, `light-1` to `light-4`, `supply`) (`config.hardware`) |
| `peripherals.husb238`, `.rain` | boolean, optional | fitted (`config.hardware`) |
| `peripherals.pump_rate` | 2 integers, optional | a narrower ml/min range inside the Node's own, or `[0, 0]` to remove the pump (`config.hardware`) |
| `peripherals.battery_gauge` | object, optional | a battery fuel gauge: `driver` (`max17043`, `bq27441`, `dfr0528`, or `none` to remove it), `address` (0: the driver's), and for a BQ27441 only `chem_id` (0x0128 G1A, 0x0312 G1B, 0 any), `design_capacity_mah` (at most 8000), `design_energy_mwh` (at most 32767), `terminate_mv` (2500 - 3700), `taper_rate` (0.1 h, at most 2000), each 0 to keep the gauge's own; `low_power` sleeps a MAX17043 between readings (`config.gauge`) |

#### Peripherals - normative

The `peripherals` block is **optional** and an absent block or field changes
nothing: the Node keeps what was provisioned over USB. It names only
monitoring-only parts that cannot move water or light. A Node applies it only
if it lists `config.peripherals` in `commands` (§5.5); any other Node ignores it
(§9). It checks the result as USB provisioning does, for example a PAR address
used by a soil probe, and rejects the whole configuration on a conflict.
Since 2026-12-27 a Node that also lists `config.gauge` applies
`battery_gauge` (ADR-036); the Hub sends it to no other Node, and an older one
would ignore it. A gauge is monitoring only: the Node writes no power or charge
command to it, only a BQ27441's battery parameters (State subclass 82, with the
CONFIG UPDATE procedure, unsealing with the default key and sealing again) and a
MAX17043's sleep and alert bits. A gauge of another chemistry variant than
`chem_id` is never configured.
Since 2026-12-26 a Node that also lists `config.hardware` applies the other
fields: soil probes and their calibrations, contacts, the pump supply switch,
light channels, power monitors, the PD sink and the rain gauge (M13-057). It
checks the whole result as `provision` does and against its board's resource
table, and refuses with a reason (§5.5 `config_rejected`): `peripherals` for a
value `provision` refuses, `resources` for no free pins or units, `watering`
while a dose is in flight, `pump_limit` for a pump range it does not have or a
wider one. A refused block changes nothing. An applied one that changes the
hardware is stored with the version in one write, the pump and lights are
switched off and the Node restarts to build its buses; the status after the
restart carries the version. A fitted part is a fact about wiring, never a
permission: a new pump, light or switch stays off until a configuration or
command enables it, and a pump still needs `pump.enabled`. What stays USB:
Wi-Fi, broker and identity, the inversion of contacts (an inverted input reads
a broken wire as safe), a pump range the Node does not have, and the sensors'
own Modbus addresses ([PRD 132](../prd/132-owner-added-plants-and-hardware.md)).

#### Config power - normative

The whole `power` block is **optional**, and its absence means `always_on` -
today's behaviour, and the behaviour of every Node built before the block
existed ([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) §5).

An **unrecognised `mode` MUST decode to `always_on`**, not to an error and not to
`battery`. Sleeping is the branch that makes a Node unreachable, so uncertainty
must never choose it (SAFETY-012).

`wake_interval_seconds` is validated against its range and **rejected, never
clamped** - a silently clamped interval would put the Hub's computed wake window
and the Node's timer permanently out of agreement, which is exactly the
disagreement SAFETY-021 depends on not existing.

`sensor_warmup_ms` carries **no compiled-in default for any specific sensor
part**. The correct value is a measured property of the hardware (M10-011), and a
guess baked into firmware is how a Node reads a probe that has not settled.

A Node in `battery` mode changes nothing about the protocol: it subscribes to
the same thirteen exact topics (§3), publishes the same messages, and validates
command TTL by the same rules. It is simply connected less often.

Node behaviour:

1. On receipt, validate. An invalid config MUST be rejected and the previously
   applied config retained; the Node reports the old
   `applied_config_version` and publishes a `node.status` that names the
   refusal in `config_rejected` (§5.5; fixture `status-config-rejected.json`).
   A Node from before that field says nothing.
2. A valid config is persisted to NVS and applied.
3. `applied_config_version` in the next `node.status` MUST reflect it.
   A Node MUST refuse a version more than 10,000 above the applied one, and settings that
   come faster than a burst of 10 and then one in 15 minutes. It keeps what it has. A
   configuration that switches the pump off and sleep off is applied whatever the rate.
4. A config with `config_version` less than or equal to the applied version MUST
   be ignored (protects against retained-message replay after a rollback).

**There is no time-server field.** The Node's wall clock comes from the Hub
over the MQTT connection it already has (§5.12), so there is nothing to
configure: the Hub is reachable by definition or the Node is isolated, in
which case no configuration would help.

**`config` MUST NOT contain safety limits.** The Node ignores any field it
does not recognise, so an attempt to smuggle `max_ml_per_run` has no effect.

### 5.8 `command.water` → `commands/water` (Hub → Node)

```json
{
  "v": 1, "kind": "command.water",
  "message_id": "018fd7b1-…",
  "node_id": "node-01",
  "data": {
    "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304050",
    "requested_ml": 40.0,
    "issued_at_ms": 1756121500000,
    "expires_at_ms": 1756121620000
  }
}
```

| Field | Type | Rules |
| --- | --- | --- |
| `command_id` | UUIDv7 | idempotency key; the Node dedups on this |
| `requested_ml` | float | > 0.0 |
| `issued_at_ms` | integer | Hub clock, Unix epoch ms UTC |
| `expires_at_ms` | integer | MUST be > `issued_at_ms` |

#### Node validation - normative order

The Node MUST evaluate these checks in this order and MUST publish a
`command.result` for every outcome:

```text
1. command_id already in the dedup ring
        → AlreadyExecuted: re-publish the STORED result. MUST NOT actuate.
2. clock_synced == false
        → reject(clock_unsynced)        [SAFETY-002, SAFETY-012]
3. now_ms > expires_at_ms + MAX_CLOCK_SKEW_MS
        → reject(expired)               [SAFETY-002]
4. requested_ml <= 0 or not finite
        → reject(malformed_command)
5. leak_detected == true
        → reject(leak_detected)         [SAFETY-003]
6. leak_detected == null (unknown)
        → reject(leak_unknown)          [SAFETY-012]
7. tank_level_percent == null, not finite, or tank.min_percent not finite
        → reject(tank_unknown)          [SAFETY-012]
8. tank_level_percent <= tank.min_percent
        → reject(tank_low)              [SAFETY-004]
9. pump faulted, pump.enabled == false,
   or pump.ml_per_second not finite or <= 0
        → reject(pump_unavailable)
10. requested_ml > FIRMWARE_MAX_ML_PER_RUN
        → CLAMP to FIRMWARE_MAX_ML_PER_RUN, set clamped = true   [SAFETY-007]
11. delivered_today_ml not finite,
    or delivered_today_ml + effective_ml > FIRMWARE_MAX_DAILY_ML
        → reject(over_daily_max)        [SAFETY-007]
12. run_ms = effective_ml / pump.ml_per_second * 1000
    if run_ms > FIRMWARE_MAX_RUN_SECONDS * 1000
        → CLAMP run_ms, recompute effective_ml, set clamped = true [SAFETY-007]
12a. pump run time in the last 24 hours + run_ms
    > FIRMWARE_MAX_DAILY_RUN_SECONDS * 1000
        → reject(over_daily_max)        [SAFETY-007]
13a. the node's durable pending-result ledger is saturated
        → reject(result_ledger_full)     [SAFETY-006, ADR-014]
13b. less than max(pump.cooldown_seconds, FIRMWARE_MIN_PAUSE_SECONDS)
    of observed time since the last pump run,
    or a buffered watering.offline_autonomous event not yet covered
    by an event.ack (§5.13)
        → reject(cooldown_active)       [SAFETY-007, SAFETY-016]
13c. a firmware update runs, from its acceptance to the confirmation
    of the new image (§5.18)
        → reject(updating)              [ADR-026 §5]
13. persist (command_id, started_at, requested_ml) and the full
    charge to the daily limit in one NVS write              [SAFETY-011]
14. actuate
```

Step 9 in the firmware also covers a rate outside the range that was set over USB for
the fitted pump, or no such range. The simulator has no USB console and no timed pause,
so it skips that part of step 9 and the first half of step 13b; it applies the second.

The second half of step 13b exists because the Hub cannot see the moment between a
reconnecting Node's `status` and the first replay batch it commits. The Hub sends the
`event.ack` only after that commit, so a command decided before the Hub held the dose
reaches a Node that still holds it, and is refused (M11-018).

Steps 10 and 12 clamp; every other failure rejects. Step 13 **MUST** complete
before step 14, so an interrupted dose is detectable on the next boot.

**Step 13a is a Node-local precondition on persistence, not a step of the
shared gate.** `validate_water_command` implements steps 1-12 and knows nothing
about it; a Node applies 13a *after* the gate has already accepted, so it can
only ever turn an acceptance into a refusal and never the reverse. It is written
here so the reason a Node may emit is documented in one place, not because the
gate grew a step.

A Node retains every `command.result` until the Hub acknowledges it (§5.14),
so one that waters while the Hub is down accumulates unacknowledged results in
a bounded durable ledger. When that ledger is full the Node cannot record what
a further dose delivered, and an unrecorded dose under-counts the Hub's rolling
24-hour budget (SAFETY-006) - the direction that waters again too soon. Refusing
is the fail-closed reading, and it clears itself: every acknowledgement frees a
slot. See
[ADR-014](../adr/014-failure-and-retry-policy.md) §Node-side pending-result
ledger for the capacity and the reasoning.

**Non-finite guard inputs are `Unknown`, never permission.** §4 forbids emitting
`NaN` or `Infinity`, so a non-finite value reaching the gate means the reading or
the configuration is unusable, not that the condition is satisfied. Every
comparison against `NaN` is false, so a gate written only as `value <= limit`
would *pass* a `NaN` and water on unusable evidence - the exact SAFETY-012
failure. Steps 7, 9 and 11 therefore name their non-finite inputs explicitly and
map each to the refusal its usable counterpart would produce: an unreadable tank
level or an unusable tank minimum is `tank_unknown` (not `tank_low`, which is a
*measured* condition), an unusable pump calibration is `pump_unavailable`, and an
unreadable rolling total is `over_daily_max` because a Node that cannot prove
it is under budget MUST assume it is not.

Step 9 covers `pump.ml_per_second` for a second reason: step 12 divides by it. A
Node whose calibration is absent or non-positive cannot compute a bounded run
duration, so the pump is genuinely unavailable and MUST be refused before the
division is reached.

The reference implementation of steps 1-12 is
`rhizo_mqtt_contract::validate_water_command`, which both the simulator and the
firmware call. There MUST NOT be a second implementation
([ADR-008](../adr/008-shared-code-simulator-and-firmware.md)).

### 5.9 `command.tare` and `command.calibrate`

```json
"data": { "command_id": "018fd7c2-…", "issued_at_ms": …, "expires_at_ms": … }
```

`command.calibrate`:

```json
"data": {
  "command_id": "018fd7c3-…",
  "run_seconds": 10.0,
  "issued_at_ms": …, "expires_at_ms": …
}
```

`command.calibrate` runs the pump for a fixed duration so the operator can
measure the delivered volume, and its delivered volume counts toward
`FIRMWARE_MAX_DAILY_ML`.

#### Calibration goes through the full §5.8 gate - normative

A calibration run is a real dose into a real pot from a real reservoir. It can
overflow, it can run a pump dry, and it can be issued while a leak is detected.
Nothing about the operator's intent changes what the water does, so **every step
of §5.8 applies, in order, with no exemption**.

A Node MUST convert the request to the volume it implies and put that through
`validate_water_command` unchanged:

```text
synthetic_ml := run_seconds × config.pump.ml_per_second
```

where `pump.ml_per_second` is the value from the currently applied
`node.config` (§5.6) - the same figure the Node uses to time an ordinary
dose. The synthetic volume is what the gate sees as `requested_ml`; the
`command_id`, `issued_at_ms`, and `expires_at_ms` are the calibration's own.

Consequences, which follow rather than being separate rules:

- Steps 10 and 11 apply. A calibration whose implied volume exceeds
  `FIRMWARE_MAX_ML_PER_RUN` is **clamped**, and the result reports
  `clamped: true` together with the duration that actually ran - which is the
  number a calibration needs, and is why clamping is more useful here than
  refusing. One that would exceed the daily total is refused with
  `over_daily_max`.
- A Node with no leak sensor refuses a calibration for `leak_unknown`, like
  any other actuation (step 6, SAFETY-012).
- The delivered volume is recorded against the rolling 24-hour total. A
  calibration is not free water.

An operator wanting a longer run reduces `run_seconds` until the implied volume
is inside the limit, or performs several runs and sums the measurements.

**A Node MUST NOT implement a second validator for calibration**, nor a subset
copy of the §5.8 checks. The synthetic-volume mapping exists precisely so that
one gate serves both paths: a subset would be a second implementation of the
rules, which ADR-008 forbids because it makes every simulator-based safety test
prove something about only one of them.

### 5.10 `command.result` → `commands/result` (Node → Hub)

```json
{
  "v": 1, "kind": "command.result",
  "message_id": "018fd7b5-…",
  "node_id": "node-01",
  "boot_id": "018fd6b0-…", "sequence": 81275,
  "node_time_ms": 1756121506120, "clock_synced": true,
  "data": {
    "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304050",
    "status": "completed",
    "requested_ml": 40.0,
    "delivered_ml": 40.0,
    "duration_ms": 4878,
    "clamped": false,
    "reason": null,
    "delivered_today_ml": 130.0,
    "origin": "hub_command"
  }
}
```

| `status` | Meaning | Credits volume? |
| --- | --- | --- |
| `completed` | pump ran to completion | yes, `delivered_ml` |
| `rejected` | refused by a validation step; pump never ran | no |
| `interrupted` | Node restarted mid-dose; volume unknown | **conservatively, the full `requested_ml`** |
| `failed` | pump reported a hardware error mid-run | conservatively, `requested_ml` |

`reason` is required when `status` is `rejected` and MUST be one of:

```text
clock_unsynced   expired          malformed_command   leak_detected
leak_unknown     tank_unknown     tank_low            pump_unavailable
over_daily_max   result_ledger_full  cooldown_active  updating
```

`result_ledger_full`, `cooldown_active` and `updating` were **added within v1** and are the
only ones that are not steps of the shared gate - see §5.8 step 13a and §9's change log. A Hub that
predates it decodes it to `unknown`, which is the conservative reading: a
refusal is still a refusal.

#### Durability - normative

A result is **ledger data, not a sample.** The Hub's rolling 24-hour budget is
derived from the rows results produce (SAFETY-006), so a result that is lost
under-counts delivered volume - the direction that waters again too soon. It is
therefore retried until it is *known* to be durable, and only an
acknowledgement from the Hub establishes that.

- A Node MUST retain a published result until it receives a
  `command.result.ack` naming that `command_id` (§5.14), and MUST republish it
  periodically until then. A Node SHOULD wait at least 10 s between attempts
  for one result.
- **A Node MUST NOT treat the QoS 1 PUBACK as delivery, and MUST NOT stop
  retrying on it.** QoS 1 acknowledges hop by hop: that PUBACK is written by the
  *broker*, on receipt. It says nothing about whether a Hub read the message,
  committed it, or was even running. A Hub that crashes between receipt and
  commit loses the result, and a Node that stopped on the PUBACK would never
  send it again.
- A result that cannot be published MUST be persisted to NVS and published after
  the next boot. So must one that was published and not acknowledged: the
  retained copy is what makes a reboot mid-flight harmless.
- A retained unacknowledged terminal result remains authoritative duplicate
  evidence even after its ID ages out of a bounded command-history ring. Boot
  must not interpret a prior boot's monotonic retry timestamp in the new clock
  domain; pending results are due after reconnect.
- A Node MAY bound how many unacknowledged results it holds. It MUST NOT
  bound how long it retries one.
- **A Node MUST NOT silently discard an unacknowledged result in a way that
  can under-count delivered water.** An earlier revision of this bullet said a
  Node "MAY … evict oldest first", which was written before the ledger was
  analysed and is not safe as stated: an evicted result removes a quantity the
  Hub's rolling budget is derived from, and the Hub learns nothing at all.
  That is unlike a `history.gap`, which tells the Hub it is *missing a record*
  and can be reasoned about. The requirement is now stated in
  [ADR-014](../adr/014-failure-and-retry-policy.md) §Node-side pending-result
  ledger, which is normative for firmware; a Node whose ledger is full refuses
  further actuation with `result_ledger_full` (§5.8 step 13a) rather than
  forgetting what it has already delivered.

> **This rule changed within v1.** It previously read "retried until the broker
> acknowledges the QoS 1 publish, for up to 60 s", which made a Node's retry
> depend on a hop that does not reach the Hub. Nothing on the wire was removed;
> `command.result` is byte-identical, and a Node implementing the old rule
> still interoperates - it simply loses a result the Hub fails to commit, which
> is the defect. See §9 Change log.

---

### 5.11 `node.policy` → `policy` (retained, Hub → Node)

The offline policy a Node may act on when isolated
([ADR-015](../adr/015-node-offline-autonomy.md)). One message carries the
policies for every plant this Node serves.

```json
{
  "v": 1, "kind": "node.policy",
  "message_id": "018fd7a1-…", "node_id": "node-01",
  "data": {
    "policies": [
      {
        "plant_id": "monstera-01",
        "policy_version": 7,
        "enabled": true,

        "actuator": {
          "actuator_id": "pump-0",
          "dose_ml": 35.0,
          "max_doses_per_cycle": 3,
          "absorption_wait_ms": 900000
        },

        "control_measurement": {
          "kind": "soil_moisture",
          "point": "default",
          "trigger_below": 28.0,
          "resume_above": 34.0,
          "confirm_duration_ms": 1800000,
          "max_age_ms": 900000
        },

        "required_measurements": [
          { "kind": "tank_level",  "point": "reservoir", "max_age_ms": 1800000 },
          { "kind": "leak_state",  "point": "tray",      "max_age_ms": 1800000 }
        ],
        "advisory_measurements": [
          { "kind": "soil_temperature", "point": "default" }
        ],

        "limits": {
          "cooldown_ms": 21600000,
          "max_volume_per_window_ml": 300.0,
          "window_ms": 86400000
        },

        "safety": {
          "require_leak_clear": true,
          "require_tank_above_percent": 15.0,
          "require_pump_healthy": true
        }
      }
    ]
  }
}
```

| Field | Rules |
| --- | --- |
| `policy_version` | `u32`, Hub-owned, strictly monotonic per plant |
| `enabled` | **default `false`**; offline autonomy is opted into per plant |
| `actuator.dose_ml` | a **value**, never a formula; the only dose the Node may deliver |
| `control_measurement.kind` | MUST be a **recognised scalar** kind (§5.1) whose contract role is control: not power, light, rain or scale diagnostics (`scale_raw`, `scale_spread`, `scale_event`). `trigger_below` / `resume_above` / `confirm_duration_ms` are numeric-threshold semantics with no meaning for a boolean kind such as `leak_state`, and an unrecognised kind is advisory and can never gate actuation (SAFETY-012). A boolean safety input is a **veto**, declared under `safety` or `required_measurements`, never the control measurement. |
| `control_measurement.resume_above` | MUST be > `trigger_below` - hysteresis |
| `required_measurements` | absent or stale ⇒ refuse to actuate (SAFETY-017) |
| `advisory_measurements` | recorded; MUST NOT gate actuation |
| all durations | milliseconds, measured on the Node's **monotonic** clock |

#### Node behaviour - normative

A Node MUST apply **validate → stage → verify → activate → acknowledge**, and
MUST NOT begin using a policy before activation completes (SAFETY-019):

```text
1. parse                      failure ⇒ keep active policy, report, STOP
2. validate:
     - actuator_id is a declared capability
     - every referenced kind/point is producible by a declared sensor
     - dose_ml     <= FIRMWARE_MAX_ML_PER_RUN
     - dose_ml * max_doses_per_cycle <= max_volume_per_window_ml
     - max_volume_per_window_ml <= FIRMWARE_MAX_DAILY_ML
     - resume_above > trigger_below
     - every duration > 0
                              failure ⇒ keep active policy, report, STOP
3. write to staging with CRC
4. read back and verify CRC   failure ⇒ keep active policy, report, STOP
5. atomically activate
6. persist and report applied_policy_versions in node.status
```

Further requirements:

- A policy whose `policy_version` is **less than or equal to** the applied
  version MUST be ignored. This defends against a retained-message replay after a
  rollback silently regressing the Node.
- Power loss at any step MUST leave exactly one valid policy active - the
  previous one before step 5, the new one after (SAFETY-019).
- A policy MUST NOT contain any field that could raise a firmware hard limit.
  Unrecognised fields are ignored, so an attempt to smuggle `max_ml_per_run` has
  no effect (SAFETY-007).
- Removing a plant's policy is expressed by publishing it with
  `"enabled": false` and a higher `policy_version`, **not** by omitting it. An
  omitted plant retains its last policy, because a dropped MQTT message must not
  be able to silently disable - or silently enable - autonomy.

### 5.12 `hub.time` → `time` (Hub → Node, **never retained**)

The Node's wall clock is synchronised from the Hub over the MQTT connection it
already has. There is no NTP client on the Node and no NTP daemon on the Hub
([ADR-013](../adr/013-clock-and-time-semantics.md)).

```json
{
  "v": 1, "kind": "hub.time",
  "message_id": "018fd8b2-…",
  "node_id": "node-01",
  "data": { "hub_time_ms": 1756121400123 }
}
```

| Field | Type | Required | Rules |
| --- | --- | --- | --- |
| `hub_time_ms` | integer | yes | the Hub's wall clock, Unix epoch ms UTC, sampled at publish time |

#### Triggering - normative

No request topic exists. The Node's retained `node.status` already announces
it, and that is the Hub's trigger:

1. On receiving **any** `node.status` from a Node, the Hub MUST publish
   `hub.time` to that Node.
2. While a Node is online, the Hub MUST publish `hub.time` to it at least
   every `TIME_SYNC_INTERVAL_SECONDS`.
3. A Node holding no valid synchronisation SHOULD republish its retained
   `node.status` (carrying `clock_synced: false`) at most once every 60 s until
   it is synchronised. The existing status message is the request; adding a
   dedicated request topic would be a second way to say the same thing.

#### Applying a synchronisation - normative

```text
on receipt of hub.time:
  if hub_time_ms <= last_applied_hub_time_ms
      → stale or duplicate
      → IGNORE: do not set the wall clock,
                do not update last_applied_hub_time_ms,
                and MUST NOT update synced_at_monotonic
  else:                                       -- strictly newer
      set wall clock from hub_time_ms
      last_applied_hub_time_ms := hub_time_ms
      synced_at_monotonic       := monotonic_now
```

The rule is **strictly increasing**, not merely non-decreasing, and the
difference matters. MQTT QoS 1 permits redelivery, so the same `hub_time_ms`
can arrive any number of times. If an equal value refreshed
`synced_at_monotonic`, a single captured or redelivered message replayed
indefinitely would hold `clock_synced` true forever while the Node learned
nothing new about the Hub's clock - the validity window would measure *message
arrival*, not *synchronisation freshness*. **Only a strictly newer Hub timestamp
may extend the validity window.**

Refusing to go backwards fails in the safe direction for the other half of the
rule: an older `hub.time` arriving after a newer one - MQTT gives no ordering
guarantee across a reconnect - would move the Node clock backwards and make
expired commands look valid again. A Node clock slightly *ahead* of the Hub
expires commands sooner, which is conservative.

Because the Hub samples its wall clock at publish time and publishes at most
every `TIME_SYNC_INTERVAL_SECONDS`, two genuinely distinct synchronisations
practically never carry an equal millisecond value, so the strict rule costs
nothing in normal operation.

The Node treats `hub_time_ms` as the time at **receipt**. The resulting error
is one-way broker latency - milliseconds on a LAN, three orders of magnitude
inside `MAX_CLOCK_SKEW_SECONDS`. **No round-trip estimation, offset filtering, or
NTP-style discipline is required or permitted**; this mechanism only has to be
comfortably inside the skew allowance, and a real clock algorithm here would be
unjustified complexity in firmware.

#### Validity - normative

```text
clock_synced  ==  (monotonic_now − synced_at_monotonic) < TIME_SYNC_MAX_AGE_SECONDS
```

`clock_synced` therefore means **"sufficiently synchronised to the Hub clock"**,
not "an SNTP transaction succeeded".

| Constant | Value | Reason |
| --- | --- | --- |
| `TIME_SYNC_INTERVAL_SECONDS` | 300 | Hub push cadence while a Node is online |
| `TIME_SYNC_MAX_AGE_SECONDS` | 1800 | tolerates five consecutive missed syncs before commands are refused |

Both are compile-time constants in `rhizo-mqtt-contract`, **not configurable**.
Drift over the full 1800 s is about 180 ms even for a poor ±100 ppm oscillator,
so the max age is not bounded by drift - it bounds how long a Node may keep
accepting commands without confirming that the Hub is still there and still
agrees about the time.

#### Reconnection and rejection - normative

- After connecting or reconnecting, a Node MUST NOT accept a water command
  until synchronisation is established. Until then every water command is refused
  with `reason: "clock_unsynced"` (§5.8 step 2).
- **Telemetry, sampling, and status publication continue regardless.** A Node
  with no valid synchronisation is still a fully functioning sensor node; it is
  only actuation on Hub authority that is withheld.
- Losing MQTT means losing synchronisation refresh. Offline autonomy is
  unaffected because it runs on the monotonic clock
  ([ADR-015](../adr/015-node-offline-autonomy.md)) - but on reconnect, Hub
  commands stay refused until a fresh `hub.time` is applied.
- The Hub MUST NOT assume a reconnecting Node is synchronised. It learns the
  Node's own view from `clock_synced` in `node.status`.

---

### 5.13 `event.ack` → `events/ack` (Hub → Node, **never retained**)

The other half of §5.4. A Node buffers history while isolated and replays it on
reconnection; this is how it learns that the replay is safely on the Hub and the
buffer can be emptied.

```json
{
  "v": 1, "kind": "event.ack",
  "message_id": "018fd8c0-…",
  "node_id": "node-01",
  "data": { "boot_id": "018fd6b0-…", "through_node_seq": 4413 }
}
```

| Field | Type | Required | Rules |
| --- | --- | --- | --- |
| `boot_id` | UUID | yes | the Node boot this acknowledgement is addressed to |
| `through_node_seq` | integer | yes | every event at or below this `node_seq` is durably committed on the Hub |

#### Cumulative, not a list - normative

`through_node_seq` is a **prefix**: it says "everything up to and including
this sequence is committed", not "these particular events are committed". A list
of `event_id`s would be the obvious alternative and is the wrong shape here.

A Node buffer is bounded and a replay is built as `node_seq`-ordered slices
of the whole buffer, so every batch the Hub can commit *is* a prefix - the
information a list would carry beyond a prefix does not exist. Against that, a
list grows with the backlog, so the acknowledgement for the worst outage is the
largest message, arriving exactly when the link is least able to carry it; and
it forces the Node to hold a set and compute a difference, on the part with
the least RAM. A prefix is a single integer, is idempotent by construction, and
degrades to a no-op rather than to partial deletion.

#### Publishing - normative

- The Hub MUST NOT publish an `event.ack` before the transaction that persists
  those events has **committed**. Acknowledging on receipt, or from a buffer, or
  optimistically before a commit that may still fail, tells the Node to delete
  history the Hub does not have. The order is: receive → persist → commit →
  acknowledge.
- `through_node_seq` MUST be the highest sequence such that every event at or
  below it has been committed. If a batch is committed out of order - which QoS
  1 permits - the Hub acknowledges only up to the last contiguous sequence, and
  the Node keeps replaying the rest. A prefix that skips a hole is a lie about
  what the Hub holds.
- The Hub MUST set `boot_id` to the `boot_id` of the replay being acknowledged.
- `event.ack` MUST NOT be retained (§3).
- The Hub MAY acknowledge once per replay or once per batch. Neither is more
  correct; batching costs a round-trip, per-batch costs a message.
- **With a `prefix`, the prefix is counted from where the batch says it
  starts.** The Hub takes the higher of its own progress for this boot and
  `acked_through_node_seq`. If `after_node_seq` is at or below that, or
  `null`, every event of the batch extends the prefix through its highest
  `node_seq`. Otherwise the batch adds nothing, and the Node replays it
  again. Sequences missing inside a buffer were evicted on the Node and are
  reported by a `history.gap` marker, so they are no hole. A `prefix` that
  contradicts its own events is ignored. A Hub that never acknowledged up to
  `acked_through_node_seq` itself records `history_unavailable` once: an
  earlier database acknowledged those events, and the Node no longer has
  them.

  Without this a Node whose buffer starts above 0, which is the normal case
  after its first acknowledgement, or holds events from an earlier boot, can
  never be acknowledged by a Hub that lost or never had the events below it.
  The M10 bench node replayed four events about three times a second for hours
  for exactly this reason. A batch without `prefix` keeps the rule below.
- **When the Hub holds no contiguous prefix, it publishes no `event.ack` at
  all.** `node_seq` is zero-based, so 0 is a real sequence and cannot double
  as "nothing committed"; a Node receiving `through_node_seq: 0` discards
  sequence 0. This is reachable whenever a Node's remaining buffer starts
  above everything the Hub holds - after the Hub lost its replay progress, or
  where the events below the buffer were acknowledged to an earlier Hub. The
  Node simply replays again. Silence is the only truthful message here, and
  is a clarification of the prefix rule above rather than a change to it: no
  field is added, removed, or retyped.
- An acknowledgement is advisory in one direction only: losing one costs a
  repeated replay, so the Hub is not required to retry it. It MUST NOT retry it
  by *raising* the sequence to cover events committed since - that is a new
  acknowledgement and is fine - but MUST NOT lower it.

#### Applying - normative

On receiving an `event.ack`, a Node:

1. **MUST ignore it if `boot_id` is not the Node's current `boot_id`.** A
   delayed acknowledgement from an earlier boot says nothing about the history
   this boot holds, and `node_seq` continues across reboots, so honouring one
   would delete events buffered since it was sent.
2. **MUST ignore it if `through_node_seq` exceeds the highest `node_seq` the
   Node has ever allocated**, and MUST NOT clamp it to that highest value. A
   sequence the Node never issued cannot have been committed by anyone; the
   acknowledgement is corrupt or misaddressed, and clamping would turn that into
   "delete everything". Nothing is deleted and nothing is recorded.
3. **MUST ignore it if `through_node_seq` is at or below one already applied.**
   Acknowledgement only moves forward. A duplicate is a no-op; a lower one is
   not a rewind.
4. Otherwise, discards every buffered event with `node_seq <= through_node_seq`
   and records `through_node_seq` as the highest applied.

- The discard and the record MUST be one durable step. A Node that recorded
  the acknowledgement without discarding would replay events it has already
  been told about - harmless. One that discarded without recording, then
  restarted, would be unable to tell what it had already discarded. If only one
  can happen, it must be the first.
- A Node MUST NOT publish anything in response to an `event.ack`. There is no
  acknowledgement of the acknowledgement; the next replay carries the same
  information, and a Node that has nothing left to replay says so with the
  empty `"complete": true` batch of §8.
- A Node MUST NOT discard a `history.gap` marker that has not yet been sent,
  whatever the acknowledged sequence (§5.4).

**Replaying - normative.** A Node sends its buffer on connection and again only
when no acknowledgement has emptied it: after 10 seconds, doubling to 5 minutes,
and without giving up. An acknowledgement that leaves events sends the rest at
once. It never replays on every loop pass. Each batch carries `prefix`.

#### What is not here

This section defines the **wire mechanism** and the Node's obligations. The
Hub-side reconciliation that decides *when* a plant leaves `Uncertain`, and
what a gap marker means for a watering decision, is safety policy and belongs to
M6 (SAFETY-016, SAFETY-020). M3 owns durable ingest and the acknowledgement
itself: persist, commit, acknowledge. Neither milestone may implement the other's
half - a Hub that acknowledged without persisting would satisfy M3's shape and
destroy M6's guarantee.

---

### 5.14 `command.result.ack` → `commands/result/ack` (Hub → Node, **never retained**)

The durable acknowledgement of one `command.result` (§5.10). It is to results
what §5.13 is to replayed events, and exists for the same reason: **QoS 1 gives
a Node the broker's acknowledgement, not the Hub's.**

```json
{
  "v": 1, "kind": "command.result.ack",
  "message_id": "018fd8c0-…",
  "node_id": "node-01",
  "data": { "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304050" }
}
```

| Field | Type | Required | Rules |
| --- | --- | --- | --- |
| `command_id` | UUID | yes | the result the Hub has durably committed |

#### Per `command_id`, not cumulative - normative

§5.13 can acknowledge a **prefix** because replayed events carry a total order,
`node_seq`. Results have no such order: a `command_id` is a UUID minted by
whoever issued the command, and two results may be committed in either order.
The acknowledgement therefore names exactly the result it covers.

This costs one message per result, which is the right price: results are as rare
as doses, whereas a replay is a backlog.

#### Result-ack publishing - normative

- The Hub MUST NOT publish a `command.result.ack` before the transaction that
  persists the result has **committed**. The order is: receive → settle →
  persist → commit → acknowledge. Acknowledging on receipt tells a Node to
  discard a result the Hub does not have, which is exactly the failure this
  topic exists to prevent.
- The Hub MUST publish an acknowledgement for a **duplicate** result as readily
  as for a new one. A duplicate is a Node retrying because the first
  acknowledgement was lost; answering it with silence leaves that Node
  retrying for ever. The result itself is deduplicated on `message_id` and the
  effect on `command_id`, so re-acknowledging changes nothing but the Node's
  state.
- `command.result.ack` MUST NOT be retained (§3).
- Losing an acknowledgement is not an error: the Node retries the result and
  the Hub acknowledges again. The Hub is not required to retry the
  acknowledgement itself.
- The Hub MUST NOT make any watering decision conditional on having
  acknowledged. The acknowledgement is an obligation to the Node, not an input
  to the gate.

#### Result-ack applying - normative

On receiving a `command.result.ack`, a Node:

1. Discards its retained copy of the result with that `command_id`, in one
   durable step.
2. **MUST treat an acknowledgement for a `command_id` it is not holding as a
   no-op.** That is the ordinary outcome of a duplicate delivery, and it MUST
   NOT be an error and MUST NOT clear any other result.
3. MUST NOT publish anything in response. There is no acknowledgement of the
   acknowledgement.
4. MUST NOT let an acknowledgement affect its command deduplication ring. The
   ring is what makes a repeated `command.water` re-publish a stored result
   instead of actuating (§6); an acknowledged result is still a command the
   Node has executed.

#### Why not `clean_session=false` on the Hub

A persistent Hub session would make the *broker* redeliver a message the Hub
accepted but did not acknowledge, which sounds like the same guarantee and is
not. It moves durability into the broker - the one participant in this protocol
that holds no application state and is explicitly replaceable - where a broker
restarted without persistence, a queue limit, or a session expiry loses it
again. It also says nothing about whether the Hub *process* committed, which is
the question. The Hub's session is clean on purpose, and durability between a
Node and the Hub is carried end to end by §5.13 and this section.

---

### 5.15 `command.light` → `commands/light` (Hub → Node, **never retained**)

Drives one declared `grow_light` actuator at a level for a bounded lease.
Lights are **not** part of irrigation: a light command never reaches the water
gate, the pump, a policy or the dose budget, and grants no watering authority.

```json
{
  "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304060",
  "actuator_id": "light-1",
  "output_percent": 60,
  "lease_seconds": 900,
  "issued_at_ms": 1756121500000,
  "expires_at_ms": 1756121620000
}
```

| Field | Rule |
| --- | --- |
| `actuator_id` | A declared actuator of kind `grow_light`. Anything else is ignored. |
| `output_percent` | 0 (off) to 100. A channel without dimming treats any value above 0 as 100. |
| `lease_seconds` | 1 to 86400. The Node turns the channel off when the lease ends unless a newer command renews it. |
| `expires_at_ms` | After `issued_at_ms`. A Node with an unsynchronised clock, or receiving it at or after expiry, ignores it. |

Node behaviour:

- Every light channel is **off at boot** and after any reset.
- The applied level is reported as `light_output` telemetry at the light's
  point; there is no `command.result` for a light command.
- A newer command replaces the level and lease. A command whose
  `issued_at_ms` is not later than the last one applied to its channel is
  ignored, so a replayed or reordered command cannot switch a light back.
- The Node keeps **its own limits** per channel (ADR-029), from compiled
  ceilings and USB provisioning only, never from a message: continuous and
  24-hour on-time (compiled ceiling 18 h each), a minimum dark time, and a
  minimum time between switches (at least 60 s; a boot counts as a switch).
  A command that would cross one is ignored and the channel is off; the Hub
  sees it as `light_output` 0 against its desired level.
- A Node that sleeps turns every light off first.

The Hub renews a lit channel's lease well before it ends (Rhizo Edge sends a
180 s lease every 60 s), so a lost Hub, broker or network turns lights off
within one lease. A Node that does not subscribe to this topic never lights
anything, which is safe; the topic is therefore additive.

### 5.16 Rain gauge telemetry (`rainfall_total`, `rain_tips`)

A tipping-bucket gauge (PRD 190) publishes two **counters** in ordinary
telemetry batches, normally as sensor `rain-0` at point `rain`:

| Kind | Unit | Range | Meaning |
| --- | --- | --- | --- |
| `rainfall_total` | `millimetre` | 0-429497 | Rainfall since the gauge's counter started |
| `rain_tips` | `count` | 0-4294967295 | Bucket tips since the counter started |
| `rain_gauge_uptime` | `minute` | 0-65535 | The gauge's own working time, wrapping at 65536; it restarts with the gauge |

- They are not rates. Rain is the positive difference between two readings of
  the same sensor. A smaller value means the counter restarted; the Node then
  marks the samples `suspect`. The working time going back (other than its
  wrap) is a restart too, even when the tips grew: the Hub then counts the
  tips since the restart only when the working time places it after the
  previous reading, and nothing otherwise.
- A failed read is `value: null, quality: "fault"` for both kinds.
- Neither kind is control-eligible (§5.11). Rain may postpone an automatic
  dose on the Hub (ADR-030), never request one, and never reaches the water
  gate or the Node's hard limits.
- Additive: a Hub that does not know these kinds stores them as unknown.

### 5.17 Node cameras: `camera/config`, `commands/camera`, `camera/captured`, `camera/grant`

Normative since 2026-12-23 (PRD 200, ADR-031 §6). Field tables, examples and
the ingest answers are in [Node camera messages and photo ingest](node-camera-proposal.md);
fixtures in `test/fixtures/protocol/valid/camera-*.json` and `command-camera.json`.

- **Pictures never travel over MQTT.** A Node announces a picture on
  `camera/captured` (Capture ID, size, optional SHA-256, frame size, lamps
  on, light readings with their own times). The Hub answers on
  `camera/grant` with a single-use token or a refusal, and the JPEG goes in
  one HTTP PUT to the Hub's separate ingest listener.
- **`camera/config` is retained and separate from `node.config`**, with its own
  `config_version`, so a camera setting never travels with anything that
  concerns the pump. Picture times are UTC minutes; the Hub converts local
  times and republishes at a daylight-saving change. The Node reports the
  version it applied, or the refusal, in the `cameras` block of its status.
  `enabled: false` is the owner's master switch and also reaches a Node that
  was offline, because it is retained.
- **`commands/camera`** (`capture`, `check`) lives at most two minutes, is
  refused without a synchronised clock, after expiry, from the future,
  repeated, during a dose or within the camera's compiled limits; no
  `command.result` is published for it.
- **Grants are idempotent.** The same notice repeated gets the same token
  while the grant lasts. A notice for a stored picture gets `duplicate`.
- The manifest declares a camera in `capabilities.cameras`; a Node with no
  camera publishes none of these and ignores the three it subscribes to.

### 5.18 Node management: `commands/manage` and `diagnostics`

Normative since 2026-12-24 (ADR-026, M13-025, M13-027; proposal:
[Node management](node-management-proposals.md#management-command)). Fixtures:
`command-manage-*.json`, `diagnostics.json`, `status-updating.json`. Reference
implementation: `crates/firmware` (`rhizo_firmware::update`), shared by the ESP32
image and the simulator. Operation: [firmware updates](../operations/firmware-updates.md).

**`command.manage` → `commands/manage`** (Hub → Node, never retained):

| Field | Type | Meaning |
| --- | --- | --- |
| `command_id` | UUID | Idempotency key. The Node keeps the last 8 across restarts and does nothing for a repeat |
| `action` | `update`, `cancel_update`, `rollback`, `diagnostics`, `log_level` | An unknown action is refused as `unsupported` |
| `update` | object | For `update`: `release_id`, `version`, `release`, `size`, `manifest_sha256`, `port`, `manifest_path`, `image_path`, `token` |
| `log_level` | object | For `log_level`: `level` (`error` to `trace`) and `minutes` (1-120) |
| `issued_at_ms`, `expires_at_ms` | UTC ms | 120 s. Refused after expiry and while the clock is unsynchronised |

- **Images never travel over MQTT.** The Node fetches the signed manifest and
  then the image with HTTP GET from `http://<host of its broker>:<port><path>`
  with `Authorization: Bearer <token>`. The token is bound to the command, the
  Node, the release and a 15-minute window; the Hub answers `401` otherwise.
- The SHA-256 of the downloaded signed manifest MUST equal `manifest_sha256`.
  Then the Node MUST verify every required signature (Ed25519 and
  SLH-DSA-SHA2-128s with the context `rhizo-edge/firmware-manifest/v1`) against
  its **own** trust store, and check board, chip, layout, size, a strictly higher
  `release`, a security epoch not lower than it confirmed, and the state format,
  **before** it writes anything.
- A Node MUST refuse an update while its pump runs, a dose is open or another
  update runs. From acceptance to confirmation it MUST keep the pump disabled,
  refuse watering with `updating` (§5.10), skip offline watering and not sleep.
- The new image confirms itself only when its stored state was readable, the
  broker is connected and a `hub.time` arrived. Without that within 5 minutes,
  or on any restart before it, the previous image starts again.
- `rollback` selects the image the Node confirmed before, once. Any other
  downgrade needs a USB cable (the signed permit of ADR-026 §6 is not built).
- `diagnostics` is answered at most once a minute; `cancel_update` works until
  the new slot is selected.

**Progress and results** travel in the retained `node.status` as `update`, so a
Hub that restarts reads the newest state from the broker:

| Field | Meaning |
| --- | --- |
| `command_id` | The command; absent for a trial the Node found without a record |
| `action` | `update` or `rollback` |
| `state` | `accepted`, `downloading`, `verified`, `restarting`, `trial`; final: `confirmed`, `rolled_back`, `refused`, `failed`, `cancelled` |
| `target_version`, `target_release`, `from_version` | Versions |
| `bytes_done`, `bytes_total` | Progress; a status at most every tenth |
| `reason` | Code of a refusal, failure or rollback, for example `signature_invalid`, `wrong_board`, `pump_running`, `trial_timeout`, `new_image_did_not_start`, `requested` |

`firmware` in the status adds `release`, `security_epoch`, `git_commit`,
`built_at`, `update_client` (`signed_v1` or `no_trust_store`) and `pending_verify`.
A Node that accepts `commands/manage` lists `manage` in `commands`.

**`node.diagnostics` → `diagnostics`** (Node → Hub, never retained), only in
answer to `diagnostics`: version, release, commit, build time, slot, uptime,
reset reason, free and lowest heap, RSSI, broker connections, clock state, log
level, Components with errors, the newest `update`, and at most 40 log lines of
at most 160 bytes. A line that may name a credential MUST be replaced before it
is stored; the Hub replaces such lines again and keeps only the newest answer.
Since 2026-12-26 a Component on a Modbus bus carries `bus` (`ok`, `no_answer`,
`crc`, `frame`: how its exchanges ended since the start, counted by the Node),
and `i2c_found` lists the I2C addresses of catalog parts that acknowledged a
write of no bytes. The Node probes only those addresses, never all of them, and
not while a dose is in flight; an acknowledgement is no proof of a model.

## 6. Deduplication - normative

Receivers MUST use `message_id` as the transport deduplication key. Because
transport markers are retained for a bounded period, every durable effect MUST
also have a stable logical identity or order key that survives marker pruning.

The Hub:

1. attempts `INSERT INTO processed_messages(message_id) … ON CONFLICT DO NOTHING`
2. if 0 rows affected, the transport message is a duplicate: the transaction is rolled
   back and **no effect of any kind is applied**
3. otherwise processing continues in the same transaction

The dedup marker and the message's effects MUST share one transaction, so a
crash cannot make one durable without the other (SAFETY-001, SAFETY-010).

An LWT is judged before this marker, by the rules in §5.6.

For `node.status`, the independent logical order is
`(boot_generation, sequence)` for normal publications plus the fixed LWT
`message_id` for the current boot. A logically old status is a no-op and MUST
NOT refresh `last_seen_at`. Its receipt still triggers the live `hub.time`
response required by §5.10; response ownership is independent of projection
acceptance.

The Node deduplicates water commands on `command_id`, keeping the last 16 in
NVS with their outcomes. A repeat MUST re-publish the stored result and MUST NOT
actuate.

`(node_id, boot_id, sequence)` MUST NOT be used as a dedup key. It is used
only to detect gaps and regressions, which are recorded as diagnostic events.

**Replayed offline events** (§5.4) deduplicate durably on their Node-generated
`event_id` inside the same transaction as the bounded transport marker. The Node MUST
generate each `event_id` once, at buffering time, and MUST NOT regenerate it on
replay - a regenerated id would defeat deduplication and create duplicate
watering history (SAFETY-016).

Deduplication is also why a `history.gap` marker is immutable once sent (§5.4):
a marker republished with a widened range carries the `event_id` the Hub has
already seen, so it is discarded as a duplicate and the extra loss it now
describes is never recorded.

---

## 7. Ordering

Receivers MUST NOT assume ordered delivery. Specifically:

- "Latest sample" means the greatest `received_at`, not the most recently
  processed message.
- A `sequence` that decreases within one `boot_id` is recorded as a
  `sequence_regression` Node event but MUST NOT cause rejection.
- A `boot_id` change means the Node restarted; `sequence` restarting from a
  low value is expected and MUST NOT be treated as a regression.

---

## 8. Reconnection behaviour

**Node:**

1. Configure LWT before connecting.
2. Connect with `clean_session = true`.
3. Subscribe to the thirteen exact topics of §3 - `config`, `policy`, `time`,
   `events/ack`, `commands/result/ack`, the camera topics and the `commands/*`
   topics. No
   wildcard: a Node MUST NOT subscribe to a filter that matches a topic it
   publishes, and `commands/result/ack` is a distinct exact topic from
   `commands/result`.
4. Publish retained `status: online`. This is what triggers the Hub to publish
   `hub.time` (§5.12); until one is applied, the Node MUST refuse water
   commands with `clock_unsynced`.
5. Resume telemetry on schedule. A Node MUST NOT flush a backlog of buffered
   telemetry beyond its bounded ring.
6. Republish every `command.result` still held in NVS - that is, every result
   no `command.result.ack` has retired (§5.14), not merely those that failed to
   publish.
7. **Replay buffered offline events** (§5.4) in `node_seq` order, in batches,
   setting `"complete": true` on the final batch. Any accumulated `history.gap`
   is sealed and takes its `node_seq` at this point (§5.4). Events MUST be
   retained until an `event.ack` (§5.13) covers them - not merely until the
   broker has acked the publish. The same rule governs results: **the broker's
   publish ack retires neither.**

**Hub:**

1. Re-establish **all** subscriptions on every reconnect. Subscriptions MUST NOT
   be assumed to survive a reconnect.
2. Republish retained `config` for every known Node if the broker may have
   lost retained state (detected by an absent retained status on resubscribe).
3. Do not re-issue in-flight commands; reconcile them per SAFETY-010.
4. **Hold every plant on a reconnecting Node in `Uncertain`** until its event
   replay reports `"complete": true`, has been committed, and the Hub has the
   contiguous coverage required for safe reconciliation. `complete` alone is
   only the sender's final-batch marker. Issuing a dose on top of an autonomous
   dose delivered moments ago is exactly the failure SAFETY-016 prevents.
5. **Publish `event.ack` (§5.13) only after the transaction persisting the
   replayed events has committed**, covering the highest contiguous
   `node_seq`. Acknowledging earlier tells a Node with a bounded buffer to
   delete history the Hub does not have.
6. Republish the retained `policy` if the broker may have lost retained state,
   detected the same way as for `config`.

---

## 9. Compatibility and versioning

Within `v1`:

- **Additive changes only.** New optional fields MAY be added at any time.
  Receivers MUST ignore unknown fields - `#[serde(default)]` and no
  `deny_unknown_fields` on inbound types.
- Making an optional field required, removing a field, renaming a field,
  changing a type, or changing a unit is **breaking** and requires `v2`.
- Adding an enum variant (a new `reason`, a new `kind`) is breaking for a
  receiver that matches exhaustively. Receivers MUST therefore treat unknown
  enum values as an explicit "unknown" variant and handle it conservatively -
  for safety-relevant enums, "unknown" means the safe branch (SAFETY-012).

A `v2` uses the `rhizo/v2/` namespace, allowing v1 and v2 Nodes to coexist on
one broker indefinitely. Full process in
[versioning-policy.md](versioning-policy.md).

### Change log within v1

**2026-12-26 - hardware through the Hub (M13-057, ADR-033 §10).** Additive; no version bump.

*Added:* the `peripherals` fields `soil`, `soil_cal`, `tank`, `leak`, `tank_high`,
`pump_switch`, `lights`, `ina260`, `husb238`, `rain` and `pump_rate` (§5.7), the
`commands` entry `config.hardware`, the rejection reasons `watering` and
`pump_limit`, and in `node.diagnostics` (§5.18) `i2c_found` and per Component
`bus` counters. The ESP32 and RP2350 images check a block against their board's
resource table and report `resources`. *Compatibility:* the Hub sends the new
fields only to a Node listing `config.hardware`; an older Node would ignore them,
and the Hub shows its changes as needing newer firmware.

**2026-12-26 - hardware setup through the Hub (M13-057, ADR-033).** Additive; no version bump.

*Added:* `config_rejected` and `hardware.simulated` in `node.status` (§5.5). The
Hub checks a plan against the board's resource table that the firmware checks its
provisioning with at boot (`crates/board-resources`). The simulator refuses what
that table refuses with `resources`; the ESP32 and RP2350 images report `invalid`,
`peripherals`, `version_jump` and `too_often`. *Compatibility:* an
older Node reports no reason, and the Hub then still shows a setup as not
confirmed after its timeout; an older Hub ignores both fields.

**2026-12-24 - Node management and firmware updates (ADR-026, M13-025, M13-027).**
Additive; no version bump.

*Added:* §5.18, the topics `commands/manage` and `diagnostics`, the message kinds
`command.manage` and `node.diagnostics`, `update` and new `firmware` fields in
`node.status`, and the refusal `updating` (§5.8 step 13c). The Node subscription
set is thirteen exact topics. *Compatibility:* a Node from before this entry does
not list `manage` in `commands`, and the Hub sends it none; a Hub from before it
ignores `diagnostics` and the new status fields, and reads `updating` as `unknown`,
which is a refusal.

**2026-12-23 - monitoring peripherals in `node.config` (PRD 132).** Additive; no version bump.

*Added:* the optional `peripherals` block (§5.7) and the `commands` entry
`config.peripherals` (§5.5). The simulator and the ESP32 image apply it. A change
of peripherals restarts the Node and is paid from the settings budget even with
the pump off, so a faulty Hub cannot restart it in a loop.

**2026-12-22 - limits of the Node (M14-016, M13-031).** Additive; no version bump.

*Added:* `flash_bytes`, `heap_bytes` and `sleep_limits` in `hardware`, `slots` in
`firmware`, and `pump_blocks` and `memory` in `node.status` (§5.5).
*Changed:* a Node refuses a `config_version` or `policy_version` that jumps too far or
comes too often (§5.7), and a repeated LWT after a newer status is a new loss (§5.6).

**2026-12-22 - hardware manifest (ADR-025).** Additive; no version bump.

*Added:* `hardware`, `firmware`, `commands`, `water_usage` and
`capabilities.displays` in `node.status`, and `model`, `bus` and `evidence` for each
Component (§5.5). Old Hubs ignore them.

**2026-12-23 - Node cameras (PRD 200, ADR-031).** Additive; no version bump.

*Added:* §5.17, the topics `camera/config` (retained), `commands/camera`,
`camera/captured` and `camera/grant`, the message kinds `camera.config`,
`command.camera`, `camera.captured` and `camera.grant`, `capabilities.cameras`
and the status block `cameras`. The Node subscription set is twelve exact
topics. *Compatibility:* a Node from before this entry never declares a camera
and the Hub sends it nothing; a Hub from before it ignores `camera/captured`.

**2026-12-22 - lighting, environment and power (ADR-023).** Additive except as
noted; no version bump.

*Added:* the kinds `ppfd`, `load_voltage`, `load_current`, `load_power`,
`tank_high` and `light_output` and the units `umol_m2_s`, `ampere` and `watt`
(§5.1); `command.light` on `commands/light` (§5.15), which makes the Node
subscription set nine exact topics; tolerant decoding of an unrecognised unit
as `unknown`. *Narrowed:* `illuminance` is no longer eligible as a policy
control measurement (it never was meaningful for watering). *Compatibility:* a
Hub built before this entry rejects a whole batch containing one of the new
units, so the Hub must be updated before or with Nodes that send them.

**2026-12-27 - explicit control eligibility (MOD-01).** No change on the wire; no
version bump.

*Narrowed:* `scale_raw`, `scale_spread` and `scale_event` are no longer eligible as a
policy control measurement or a `control` binding; they are diagnostics (ADR-020
amendments) and only `pot_weight` is a scale's control kind. Every known kind now has
an explicit role in the contract (control, safety input or advisory) and a new kind is
advisory until one is chosen. *Compatibility:* a Node from before this entry still
accepts a policy on those kinds; a Hub from this entry neither authors one nor uses a
stored control binding on them.

**2026-12-27 - battery fuel gauges (ADR-036).** Additive; no version bump.

*Added:* the kinds `battery_current`, `battery_power`, `battery_remaining_capacity`,
`battery_full_capacity`, `battery_temperature`, `battery_health` and
`battery_gauge_event` and the unit `milliampere_hour` (§5.1); `peripherals.battery_gauge`
and the `commands` entry `config.gauge` (§5.7); the optional `firmware` of a
Component in `capabilities`. *Compatibility:* a Hub from before this entry stores
the new kinds and unit as unknown, advisory samples (one from before 2026-12-22
would reject the batch for the unit); a Node from before it ignores
`battery_gauge`, and the Hub sends it only to a Node that lists `config.gauge`.

**2026-12-24 - pump supply switch and USB PD contract (M11-019, ADR-032).** Additive; no
version bump.

*Added:* `actuators[].supply_switch` in `node.status` (§5); the kinds `pd_voltage` and
`pd_current` (§5.1). *Compatibility:* a Hub from before this entry ignores the field
and stores the new kinds as unknown, advisory samples; a Node from before it sends
neither.

**2026-12-22 - local pump limits (M11-016).** No change on the wire; no version bump.

*Narrowed:* a Node keeps a compiled pause of 60 s between runs, also after a restart, and
refuses with `pump_unavailable` when `pump.ml_per_second` is outside the range set over USB.

**2026-12-20 - pump operating limits (M11).** Additive; no version bump.

*Added:* optional `pump.run_limit_seconds` and `pump.cooldown_seconds` (§5.7),
and the `cooldown_active` refusal (§5.10, step 13b). They can only shorten or
refuse a dose; the firmware maxima stay compile-time constants. A Node acts on
`pump.enabled = false` as it arrives, ending a dose in progress, and requires a
newer configuration with `enabled = true` after every boot before it will pump.
A dose that ends early reports the volume for the time it actually ran.
Since 2026-12-28 (seventh review P1-04) also: a Node with **no stored
configuration** (new, or its stored state lost) applies the first one it
receives, typically the broker's retained copy, without arming, because it
cannot tell a fresh permission from an obsolete one. Arming takes a newer
configuration, which the Hub sends when the owner enables the pump again.

**2026-09-02 - the pending-result ledger's refusal reason (M9-011).** Additive;
**no version bump, and none was needed.**

*Added:* the `result_ledger_full` value of `command.result.reason` (§5.10), and
§5.8's step 13a which describes when a Node emits it. A Node retains every
result until the Hub acknowledges it, so a bounded durable ledger is implied by
§5.14 and every bounded structure eventually saturates. Firmware must fail
closed there
([ADR-014](../adr/014-failure-and-retry-policy.md) §Node-side pending-result
ledger), and refusing without being able to say *why* would have made a
correctly-behaving Node indistinguishable from a broken one.

*Changed:* §5.10's durability bullet that read "A Node MAY bound how many
unacknowledged results it holds, **evicting oldest first**". That permission
predates the ledger analysis and is not safe as written: an evicted result
removes a quantity the Hub's rolling 24-hour budget is derived from, and the
Hub learns nothing at all - unlike a `history.gap`, which reports a lost
*record* the Hub can see and reason about. The bound stays permitted; the
eviction does not.

Backward compatible in both directions. Step 13a is a **Node-local
precondition**, not a step of the shared gate - `validate_water_command` is
unchanged and still implements steps 1-12 - and both ends already decode an
unrecognised `reason` to `unknown`, so a Hub or a Node that predates this
still interoperates. No field was removed, retyped, or given a new meaning, and
no topic, retention, or QoS rule changed.

**2026-08-31 - result durability and dose attribution (post-M6 correction).**
Additive throughout; **no version bump, and none was needed.** Two defects were
found by tracing existing guarantees rather than by a failing test, and both
were places where v1 relied on a property MQTT does not have.

*Added:* the `command.result.ack` message kind and the
`rhizo/v1/nodes/{id}/commands/result/ack` topic (§5.14), never retained; and
the optional `detail.plant_id` on a `watering.offline_autonomous` event (§5.4).

*Changed:* §5.10's retry rule. It read "retried until the broker acknowledges
the QoS 1 publish, for up to 60 s" - a hop-by-hop guarantee described as though
it were end to end. The broker PUBACKs a Node on receipt, so a result could be
lost by a Hub that crashed between receipt and its commit, and the Node,
already acknowledged, would never send it again. A lost `completed` under-counts
the SAFETY-006 budget, which is the direction that over-waters. §5.13 had always
said this plainly for replayed events ("QoS 1 is not sufficient and MUST NOT be
treated as sufficient"); §5.10 now says the same, with the same mechanism.

*Also changed:* the Node subscription set is now **eight** exact topics, not
seven. `commands/result/ack` is a distinct exact topic from `commands/result`,
so no Node receives its own output.

Both changes are backward compatible on the wire. A v1 Node that never
subscribes to `commands/result/ack` still works and simply retries results it
has no way to retire; one that omits `detail.plant_id` gets binding-based
attribution, which is what every v1 Node got before. No field was removed,
retyped, or given a new meaning, and no retention or QoS rule changed.

**2026-08-28 - battery and deep-sleep Node mode
([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md)).** Additive
throughout; **no version bump, and none was needed.** Added: the
`battery_voltage` and `battery_percent` measurement kinds (§5.1, the designed
extension point of [ADR-017](../adr/017-extensible-measurement-model.md)); the
optional `power` block in `node.config` (§5.7) and in `node.status` (§5.5);
and the `sleeping` offline reason (§5.6).

No topic was added, no retention or QoS rule changed, and the Node subscription
set was still exactly seven exact topics at that date (it became eight on
2026-08-31, above). Holding commands for a sleeping Node
is entirely a Hub-side mechanism - an intent persisted in SQLite and turned
into an ordinary command once the Node is awake - so nothing about command
delivery, command TTL, or `hub.time` changed on the wire
([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) §3, §4).

Both new enums resolve conservatively and in opposite directions, which is the
point: an unrecognised `power.mode` means `always_on` (never start sleeping on a
guess), and an unrecognised offline `reason` means `connection_lost` (never
assume a silent Node is merely asleep).

---

## 10. Malformed message handling

| Condition | Receiver behaviour |
| --- | --- |
| Not valid JSON | quarantine, `mqtt_decode_errors_total{reason="json"}` |
| `v` != 1 | reject, `reason="version"` |
| `kind` inconsistent with topic | reject, `reason="kind_mismatch"` |
| payload `node_id` != topic `node_id` | reject, `reason="node_mismatch"` |
| invalid `node_id` grammar | reject, `reason="node_id_grammar"` |
| missing required envelope field | reject, `reason="envelope"` |
| field outside its valid range | **store the message; set that field to null**; raise `sensor_invalid` |
| one sample in a batch out of range | store the batch; null **that sample only**; raise `sensor_invalid`; keep the rest |
| unrecognised `kind` in a sample | **store the sample**, mark it advisory-only; never gate actuation on it |
| `unit` disagrees with the sample's `kind` | reject that sample, `reason="unit_mismatch"`; keep the rest of the batch |
| empty `samples` array | reject the message, `reason="empty_batch"` |
| replayed event with a duplicate `event_id` | ignored by the dedup path - the normal, expected outcome |
| `NaN` / `Infinity` | treat as out of range |

The last row is the important asymmetry: a message with one bad field is
partially usable and MUST NOT be discarded whole - the good fields may be
exactly what the safety logic needs. A message whose *identity* is inconsistent
is untrustworthy in its entirety and MUST be rejected.

Quarantine is bounded: at most 1000 stored messages, at most 10 quarantine
writes per minute per Node.

---

## 11. Conformance checklist

An implementation is conformant when:

- [ ] `clean_session = true`; LWT configured before connect
- [ ] the thirteen Node subscriptions are established on **every** connect
- [ ] messages arriving on `commands/result` are ignored, never acted on
- [ ] retained on `status`, `config`, and `policy` only; never on `commands/*`, telemetry, events, actuator, or time
- [ ] QoS 1 everywhere
- [ ] envelope complete and `node_id` consistent with the topic
- [ ] `message_id` is UUIDv7 when the clock is synced
- [ ] `sequence` monotonic within a `boot_id`; `boot_id` fresh each boot
- [ ] water command validation follows §5.8 in order
- [ ] NVS persistence precedes actuation
- [ ] a `command.result` is published for every command, including rejections
- [ ] results are retried and survive a reboot
- [ ] a result is retained until `command.result.ack` names its `command_id`,
      and is **never** retired on the broker's publish ack
- [ ] an unacknowledged result is republished periodically, not only on reconnect
- [ ] a `command.result.ack` for an unheld `command_id` is a no-op and clears no
      other result
- [ ] `command.result.ack` is published **non-retained**, QoS 1, only after the
      persisting transaction has committed, and **also for a duplicate result**
- [ ] `validate_water_command` is the only actuation gate
- [ ] unknown fields are ignored; unknown enum values map to a safe branch
- [ ] telemetry is published as **one batch per sampling cycle**, never split
- [ ] every sample carries `kind`, canonical `unit`, and `quality`
- [ ] a read failure publishes `value: null` + `quality: "fault"`, never a stale value
- [ ] an unrecognised `kind` is stored and treated as advisory only
- [ ] `capabilities` is declared in status; the Hub assumes nothing undeclared
- [ ] `policy` is validated, staged, verified, then activated atomically
- [ ] a policy with `policy_version` ≤ applied is ignored
- [ ] an invalid or interrupted policy update leaves the previous policy active
- [ ] the Node subscribes to thirteen **exact** topics and to no wildcard
- [ ] an update is checked (manifest hash, both signatures with the Node's own
      keys, board, release, epoch) before anything is written, and the pump stays
      disabled from acceptance to confirmation
- [ ] no subscription matches a topic the Node publishes, `commands/result`
      included - checked as a subscription-set property, not as "ignored on
      receipt"
- [ ] a `watering.offline_autonomous` event names the plant it dosed in
      `detail.plant_id`, and the Hub charges that plant rather than whichever
      plant the actuator is bound to at replay time
- [ ] buffered events keep a stable `event_id` across every replay
- [ ] the final replay batch sets `"complete": true`
- [ ] buffer overflow emits a `history.gap` event with range and count
- [ ] a `history.gap` marker is immutable once sent, and takes its `node_seq`
      at send time
- [ ] audit-tier events are never evicted to make room for telemetry
- [ ] replayed events are discarded only on `event.ack`, never on the broker's
      publish ack
- [ ] `event.ack` is published **non-retained**, QoS 1, and only after the
      persisting transaction has committed
- [ ] an `event.ack` for another `boot_id` is ignored
- [ ] an `event.ack` beyond the highest issued `node_seq` deletes nothing and
      is **not** clamped
- [ ] a duplicate `event.ack` is idempotent; a lower one does not regress
- [ ] an applied `event.ack` survives a Node restart
- [ ] an unsent `history.gap` survives any acknowledgement
- [ ] `time` is published **non-retained**, QoS 1
- [ ] the Hub sends `hub.time` on every `node.status` and at least every 300 s
- [ ] a `hub.time` older than **or equal to** the last applied one is ignored
- [ ] an ignored `hub.time` does **not** refresh `synced_at_monotonic`, so a
      replayed message cannot keep `clock_synced` alive
- [ ] `clock_synced` reflects synchronisation **age**, not SNTP success
- [ ] water commands are refused with `clock_unsynced` until sync is established
- [ ] telemetry continues while unsynchronised

Fixtures for automated conformance testing live in
`test/fixtures/protocol/` and are run by both workspaces
([ADR-008](../adr/008-shared-code-simulator-and-firmware.md)).
