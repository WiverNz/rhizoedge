# Connectivity Modes

Until now "offline" meant one thing in this project: the cloud is unreachable.
That was never the whole picture, and it is no longer sufficient. A plant-side
Node that loses Wi-Fi must remain useful and safe, not merely silent.

This document defines the modes precisely, because each degrades a *different*
capability and each has a different safe behaviour.

Related: [offline-autonomy.md](offline-autonomy.md) ·
[ADR-015](../adr/015-device-offline-autonomy.md) ·
[ADR-018](../adr/018-battery-and-deep-sleep-device-mode.md) ·
[failure-model.md](failure-model.md)

---

## 1. The four modes

```text
MODE 0 - CONNECTED (normal)
  internet ✅   LAN ✅   broker ✅   edge ✅   device link ✅
  everything works; cloud history syncs

MODE A - CLOUD OFFLINE
  internet ✅/❌   LAN ✅   broker ✅   edge ✅   device link ✅
  the cloud endpoint is unreachable; nothing local is affected

MODE B - SITE OFFLINE
  internet ❌   LAN ✅   broker ✅   edge ✅   device link ✅
  no route off-site at all: no cloud, and no route to any external service

MODE C - DEVICE ISOLATED
  device cannot reach Wi-Fi, the broker, or the edge
  the device is alone with its sensors, its actuator, and its policy
```

Mode A is a subset of mode B. They are separated because mode B removes every
off-site dependency at once - the cloud, and anything else the deployment might
have reached outward for. Node clocks are deliberately **not** in that set:
time comes from the Hub over MQTT, so mode B does not touch it (§3).

## 1b. Reachability: a fifth state, orthogonal to the four modes

The four modes above describe what is *broken*. A battery Node introduces a
condition that is not a breakage at all: it is asleep, on purpose, and will be
back shortly ([ADR-018](../adr/018-battery-and-deep-sleep-device-mode.md)).

This is deliberately **not** a fifth mode. Sleeping is orthogonal to modes 0/A/B/C
\- a sleeping Node can perfectly well be in mode B, and a Node that sleeps
*and* cannot reach the Hub when it wakes is in mode C like any other. What
changes is only how the Hub interprets silence.

```text
Connected                          awake and reachable
Sleeping   { expected_wake_at }    announced, bounded, and expected back
Isolated                           absent without an announcement, or overdue
Reconciling                        replaying buffered history after an absence
```

`Isolated` is the mode-C state under its existing name; it is what an
"offline unexpectedly" state would be, and it already existed. Only `Sleeping`
is new.

**The rule that makes it safe (SAFETY-021).** A Node is `Sleeping` only while
it is inside a window the **Hub** computed from its own clock, and only after
the Node announced the sleep:

```text
expected_wake_at = received_at(sleep announcement) + wake_interval_seconds
overdue_at       = expected_wake_at + max(wake_interval_seconds, 300 s)
```

Past `overdue_at`, the Node is `Isolated`. So the new state can only ever
*defer* the offline indication, never suppress it - a flat battery, a failed wake
timer, and a stolen node all surface, late but reliably.

Two directions of interpretation carry the safety weight, and both resolve the
same way:

| Input | Interpretation |
|---|---|
| Node's announced `expected_wake_ms` | advisory only; never extends the Hub's window |
| Last Will (`connection_lost`) | `Isolated` - a will is not an announcement |
| offline status with an unrecognised `reason` | `Isolated` (SAFETY-012) |
| `power.mode` unrecognised, anywhere | `always_on` - never start sleeping on a guess |
| `power` block absent from a status | a declaration was not made; the Hub keeps what it already knew |
| sleep announced with an interval outside `30 - 86400` | rejected, so `Isolated` - never clamped to a default |

A Node with a wrong clock cannot make itself look punctual, for the same reason
it cannot make stale data look fresh (SAFETY-005).

**Commands.** A sleeping Node cannot be commanded, so the Hub holds the
operator's request as a durable *intent* and mints the command when the Node is
actually awake, re-running the full safety gate at that moment
([ADR-018](../adr/018-battery-and-deep-sleep-device-mode.md) §3). Nothing is
retained, no TTL is widened, and the latency - up to one wake interval - is
surfaced as `pending_for_device_wake` rather than hidden.

**Time.** A waking Node receives a fresh, never-retained `edge.time` before any
command is delivered to it, exactly as F-040-17 already requires. The retained
sleep announcement carries `expected_wake_ms` as a **diagnostic only**; no field
of any retained message may ever set a clock.

**Autonomy.** Deep sleep does not weaken §4's rule. The RTC timer keeps running
across a timer wake, so elapsed time is credited from a genuine monotonic source
when the RTC-retained state's checksum is valid, and falls back to "assume no
time has passed" on any other reset reason or a failed checksum. A deep-sleep
wake is not a reboot for accounting purposes; a reboot is still never a way to
earn budget (SAFETY-015).

## 2. What each mode degrades

| Capability | Mode 0 | A - cloud offline | B - site offline | C - Node isolated |
|---|---|---|---|---|
| Node telemetry → Hub | ✅ | ✅ | ✅ | ❌ buffered on Node |
| Hub storage, API, metrics | ✅ | ✅ | ✅ | ✅ (minus that Node) |
| Recommendations | ✅ | ✅ | ✅ | ❌ Hub has no fresh data |
| Hub-commanded watering | ✅ | ✅ | ✅ | ❌ Node unreachable |
| **Offline autonomous watering** | n/a | n/a | n/a | ✅ **if provisioned** |
| Cloud history sync | ✅ | ⏸ queued | ⏸ queued | ⏸ queued |
| Hub time sync to Nodes | ✅ | ✅ | ✅ **over MQTT** | ❌ no refresh |
| Node wall clock | ✅ | ✅ | ✅ **from the Hub** | ⚠️ ages out, see §4 |
| Operator UI | ✅ | ✅ | ✅ | ✅ shows Node offline |

The row that changes the architecture is **offline autonomous watering**. In
every earlier version of this plan, mode C meant the plant simply went
unwatered until someone noticed. That is now a supported, explicitly provisioned
capability.

## 3. Mode B and the Node clock

SAFETY-002 requires a Node to refuse Hub commands when its wall clock is not
synchronised. If Nodes took their time from the public internet, then **mode B
would silently disable all watering across the whole site** - an internet outage
would become an irrigation outage, which is precisely the coupling this project
exists to avoid.

**Decision: Nodes take wall time from the Hub, over the MQTT connection they
already have.** No NTP client on the Node, no NTP daemon on the Hub, and no
time-server configuration field
([ADR-013](../adr/013-clock-and-time-semantics.md),
[mqtt-v1.md](../protocol/mqtt-v1.md) §5.12).

```text
device connects → publishes retained device.status
Edge sees it    → publishes edge.time  (live, retain=false, QoS 1)
device applies  → clock_synced = true
Edge repeats every 300 s while the device is online
```

Consequences:

- Mode B keeps Node clocks synchronised, so commanded watering keeps working
  with no internet at all.
- The Hub is a time authority for the site, consistent with it already being the
  authority for staleness, the rolling cap, and `received_at`.
- **Time and commands share one channel.** There is no case where commands can
  reach a Node but time cannot, which removes a whole class of partial-failure
  reasoning.
- A Node that cannot reach the Hub is by definition in mode C, where a
  different rule applies (§4).

`clock_synced` means *"sufficiently synchronised to the Hub clock"* - the last
applied synchronisation is younger than `TIME_SYNC_MAX_AGE_SECONDS` (1800 s) -
not *"an SNTP transaction succeeded"*.

## 4. Mode C and time

An isolated Node cannot refresh its wall clock, and its clock drifts. Naively
this would disable autonomy for the same reason it disables commands.

**The resolution: offline autonomy needs elapsed time, not wall time.**

| Rule | Clock needed |
|---|---|
| dry confirmation duration | monotonic |
| hysteresis | none - value comparison |
| cooldown between cycles | monotonic |
| absorption wait | monotonic |
| measurement staleness | monotonic |
| rolling daily volume cap | monotonic + persisted accumulator |
| **Hub command TTL** | **wall clock synchronised to the Hub - refused otherwise** |

Every offline rule is a *duration*, and a monotonic timer measures durations
correctly without ever knowing the date. So an isolated Node may act
autonomously, while still refusing any Hub command it cannot time-validate.

Across a reboot the monotonic clock resets. The Node therefore persists its
budget accumulator and cooldown deadline, and on boot with no trustworthy wall
clock it **assumes no time has passed**: the cooldown keeps running from its
persisted remaining duration and the daily budget is not replenished. That is the
conservative direction - a reboot can only ever delay watering, never grant more
of it. See SAFETY-015.

## 5. Mode transitions

```text
                 link lost                    link restored
  MODE 0/A/B ─────────────────► MODE C ──────────────────────► MODE 0/A/B
       │                          │                                 │
       │                          │ device evaluates offline policy │
       │                          │ buffers events                  │
       │                          │                                 ▼
       │                          │                        RECONCILIATION
       │                          │                   device replays buffered
       │                          │                   events; edge ingests
       │                          │                   idempotently; no dose is
       │                          │                   double-counted, no dose
       │                          │                   is re-issued for water
       │                          │                   already delivered
       ▼                          ▼
  edge commands             offline policy only
  (TTL-validated)           (monotonic, bounded)
```

**Entering mode C** is detected by the Node (MQTT/Wi-Fi failure), not
announced. The Hub learns of it through the Last Will or through silence.

A battery Node's ordinary cycle looks superficially similar and is not the same
thing at all:

```text
                announce sleep              wake, publish status
   CONNECTED ────────────────────► SLEEPING ─────────────────────► CONNECTED
       │                              │
       │                              │ overdue_at passes
       │  link lost, no announcement  ▼
       └────────────────────────► ISOLATED  ──► (mode C rules apply in full)
```

The distinction is the announcement, and it is the only distinction. A battery
Node that fails to reach the broker on waking is in mode C exactly like a mains
Node, evaluates its offline policy on the monotonic clock exactly like a mains
Node, and reconciles on reconnect exactly like a mains Node. Sleeping changes
nothing about mode C; it changes only whether silence between wakes means
anything.

Losing MQTT also stops time-sync refresh, so an isolated Node's `clock_synced`
eventually ages out. That is correct and harmless: no Hub command can reach it
anyway, and offline autonomy runs on the monotonic clock. **On reconnect, Hub
commands stay refused until a fresh `edge.time` has been applied.**

**Leaving mode C** is the dangerous transition, because two parties now hold
partial history. The rules are in
[offline-autonomy.md](offline-autonomy.md) §6 and are enforced by SAFETY-016.

**The Hub must not immediately issue a dose on reconnect.** A Node that has
been isolated may have watered minutes ago. The Hub treats the plant as
`Uncertain` until reconciliation completes and the buffered events have been
applied to the rolling budget.

## 6. What never changes across modes

These hold in every mode, including full isolation:

- Firmware hard limits are compile-time and unreachable by any message
  (SAFETY-007).
- A leak refuses all watering, autonomous included (SAFETY-003).
- Unknown tank level refuses watering (SAFETY-004, SAFETY-012).
- A required measurement that is missing or stale refuses autonomous watering
  (SAFETY-005, SAFETY-017).
- The rolling volume cap is never exceeded, whichever party issued the water
  (SAFETY-006, SAFETY-014).
- Uncertainty means do not actuate - never a guessed default (SAFETY-012).

Offline autonomy is a **narrower** capability than connected operation, not a
mode with relaxed rules.

## 7. What the operator sees

Connectivity mode is surfaced, never inferred by the operator from silence:

| Node state | UI presentation |
|---|---|
| connected | normal |
| sleeping, inside its window | "Sleeping - next wake expected around 14:45" - a normal state, **never** an error treatment |
| sleeping, overdue past `overdue_at` | "Offline unexpectedly" with the missed-wake count and how long it has been overdue |
| a dose held for a sleeping Node | "Pending until Node wakes", with the expected delivery time - never a spinner, never "sent" |
| offline, no offline policy | "Offline - monitoring stopped, no autonomous control" |
| offline, policy present, automation off | "Offline - monitoring locally, autonomous watering disabled" |
| offline, policy present, automation on | "Offline - autonomous control active (policy vN)" |
| reconnected, reconciling | "Syncing offline history…" |
| reconciled | normal, with offline events visible in history |

A plant that was watered autonomously shows that dose in its history with
`origin: offline_autonomous`, so the operator can always tell who acted.

## 8. Hub and Node scenarios

What still works, and how the parts agree afterwards. Rows marked "planned" have no code.

| Scenario | Still works | Afterwards |
|---|---|---|
| Cloud unavailable | Everything local | The Hub sends its queued history. Duplicates are ignored by `(edge_id, event_id)` |
| Hub off | Nodes measure and keep local limits. A running dose ends by its own timer. Watering continues only with a valid offline policy. Lamps go off within 3 min. No UI | Nodes reconnect, get the time, replay events and results. Retained configuration applies if it is newer |
| Broker unavailable | The Hub's API and history. No commands. Nodes act as with the Hub off | The same. Expired commands stay expired |
| Node lost Wi-Fi | The same for that Node. Others are not affected | Replay. A gap is shown if the buffer was too small (SAFETY-020) |
| Node in deep sleep | The Hub holds intents. Data is shown with its age | On wake: status, time, renewed check, then a new command |
| OTA interrupted (planned) | The old firmware keeps running, the pump stays disabled until the update ends | The download starts again. An unconfirmed image rolls back |
| Node restarted during watering | The pump is off at start. The open dose counts as delivered | The Node reports the interrupted dose. The Hub does not repeat it |
| Hub restored from a backup | Nodes keep identity, limits, their own total and recent command IDs | See below |

**Restoring a Hub.** The backup must contain the database, `edge_id`, the broker's
password file and the address or host name the Nodes use.

- Configuration: the Hub continues from the higher of its own and the Node's
  applied version, so an old backup does not block new settings.
- Doses after the backup are missing from the Hub's ledger, except those the
  Nodes still hold. Keep automatic watering off for 24 hours after a restore, or
  check the last doses by hand.
- Never run the old and the restored Hub together.

## 9. Terminology

Use these terms consistently across all documents; `rhizo-docscheck` does not
check prose, so this is a review responsibility.

| Term | Means |
|---|---|
| **cloud offline** | mode A - the cloud endpoint is unreachable |
| **site offline** | mode B - no internet route; LAN intact |
| **Node isolated** / **offline autonomous mode** | mode C |
| **connected mode** | modes 0/A/B from a Node's point of view |
| **time sync** | the Hub's `edge.time` message and the Node's applied synchronisation to it |
| **offline policy** | the persisted, versioned, validated per-plant rule set a Node may act on in mode C |
| **reconciliation** | the post-reconnect merge of buffered Node events into Hub history |
| **sleeping** | a battery Node inside an announced, Hub-computed wake window - reachability, not a mode |
| **overdue** | a sleeping Node past `overdue_at`; presented as offline unexpectedly, never as sleeping |
| **wake window** | `expected_wake_at`…`overdue_at`, derived from the Hub's `received_at` and the configured wake interval |
| **command intent** | a durable Hub-side record of what an operator asked for, held until the Node is awake; not a command, and never on the wire |

Avoid "asleep" as a synonym for "offline" as carefully as you avoid bare
"offline". A sleeping Node is expected back; that is the entire distinction.

Avoid bare "offline" in new documentation. It is the ambiguity this document
exists to remove.
