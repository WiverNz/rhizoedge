# Safety Invariant Registry

These are the properties Rhizo Edge must never violate. They are numbered,
stable, and referenced from PRDs, issues, and test names. An invariant is not
satisfied by a code review; it is satisfied by an automated test that fails when
the invariant is broken.

**Naming convention.** Every test proving an invariant is named
`safety_NNN_<short_description>` so that `cargo test safety_` runs the whole
safety suite.

**Status legend.** `PLANNED` - specified, not yet enforced. `ENFORCED` - code
and test exist and are green.

**An invariant is `ENFORCED` only when every enforcement point it names exists.**
M2 and M3 supplied tested enforcement points well before that bar was met - the
simulator's single actuation path and shared command validator for
SAFETY-001/-002/-007/-012, fail-closed persistent-state and policy mechanics for
SAFETY-013/-015/-019/-020, and durable effect identity, status ordering, event
replay, and history-gap persistence for SAFETY-001/-011/-016/-020 - and those
rows stayed `PLANNED` throughout, because a partial enforcement point is not the
invariant.

Fourteen of them moved to `ENFORCED` when M6 landed (see below), and several are
qualified in the table: an invariant whose Node half is M9 or M11 says so in
its status rather than claiming the whole. **No firmware or hardware work is
claimed complete here.**

**M9's board-free pass (2026-09-02) moved nothing to `ENFORCED`, deliberately.**
The firmware now has host-tested logic for SAFETY-001, -002, -011, -012, -013,
-015, -016, -019, -020 and -021 - boot ordering, the dedup ring across a
simulated power cycle, `credit_elapsed`'s single narrow rule, policy activation
interrupted at every step, gap sealing, the wake machine - and **not one line of
it has run on silicon**. A host test with fake adapters proves the logic is
right; it says nothing about flash, an RTC domain, a radio, or a pin. The rows
above are qualified rather than promoted, and
[docs/reports/M9.md](../reports/M9.md) labels every criterion with what was
actually done to it.

---

**M9 freeze checkpoint (2026-11-02):** see the [complete acceptance inventory](../reports/M9-acceptance-freeze.md).
Real-board virtual-actuator NVS/dedup/ledger proofs and static GPIO5 LOW do not
establish physical boot/reset/hard-limit safety. HIL-1 remains 0/20 resets,
0 watchdog, 0/10 mid-boot cuts. No invariant status is promoted by this freeze;
remaining runtime rail/result-sleep ordering gaps are also mandatory closure work.

## Summary table

| ID | Invariant | Primary enforcer | Enforced at | Status |
| --- | --- | --- | --- | --- |
| SAFETY-001 | A duplicate watering command never causes duplicate physical watering | Node + Hub | M6 (Hub), M9 (Node) | ENFORCED (Hub, simulator); firmware logic host-tested, hardware pending |
| SAFETY-002 | An expired watering command never executes | Node | M6 (sim), M9 (fw) | ENFORCED (simulator); firmware logic host-tested, hardware pending |
| SAFETY-003 | Leak detected disables all watering | Hub + Node | M6 | ENFORCED (Hub, independent lockout records since 2026-10-22, ADR-021); publish-race window F narrowed, not closed; real sensor M11 |
| SAFETY-004 | Tank below minimum disables watering | Hub + Node | M6 | ENFORCED |
| SAFETY-005 | Stale or invalid moisture disables automatic watering | Hub | M6 | ENFORCED |
| SAFETY-006 | Daily automatic water never exceeds the configured maximum | Hub | M6 | ENFORCED |
| SAFETY-007 | The Node hard maximum cannot be bypassed by Hub or cloud | Node firmware | M6 (sim), M11 (hw) | ENFORCED (validator, simulator) |
| SAFETY-008 | Cloud unavailability never disables local monitoring | Hub | M7 | ENFORCED |
| SAFETY-009 | Cloud unavailability never bypasses local watering safety | Hub | M7 | ENFORCED |
| SAFETY-010 | Hub restart never re-executes a completed command | Hub | M6 | ENFORCED |
| SAFETY-011 | Node restart during watering converges to pump-off | Node | M9 (fw), M11 (hw) | PLANNED - firmware logic host-tested; **HIL-1 unmeasured**; October bare-board bring-up does not prove GPIO safety |
| SAFETY-012 | Uncertainty defaults to not watering | Hub domain + Node | M6 | ENFORCED |
| SAFETY-013 | Autonomous action requires a validated persisted policy | Node | M6 (sim), M9 (fw) | ENFORCED (evaluator, simulator); firmware logic host-tested, hardware pending |
| SAFETY-014 | Offline doses obey the same caps and hard limits as commanded doses | Node + Hub | M6 | ENFORCED |
| SAFETY-015 | Clock uncertainty never grants budget or shortens a cooldown | Node | M6 (sim), M9 (fw) | ENFORCED (evaluator, simulator); firmware restore integration host-tested; physical timer, cold power-cycle and corrupt-RTC cases evidenced in M9 report §11; other reset classes pending |
| SAFETY-016 | Offline actions reconcile exactly once; no dose spans the seam twice | Hub + Node | M6 (Hub), M9 (Node) | ENFORCED (Hub); firmware `event_id` stability host-tested, hardware pending |
| SAFETY-017 | A required measurement that is missing or stale blocks autonomous action | Node | M6 | ENFORCED |
| SAFETY-018 | A plant with no actuator binding has no actuation path at all | Hub | M5 | ENFORCED |
| SAFETY-019 | Policy activation is atomic; a bad update never replaces a good policy | Node | M9 | PLANNED - interruption at every step host-tested; **real flash pending** |
| SAFETY-020 | Lost buffered history is reported as an explicit gap, never silently dropped | Node + Hub | M9 | PLANNED - firmware buffer host-tested; **real flash and replay pending** |
| SAFETY-021 | Expected sleep is bounded and never masks an unexpected absence | Hub | M4 | ENFORCED |
| SAFETY-022 | A learned estimate may narrow a watering decision, never widen one | Hub domain | M15 | PLANNED |
| SAFETY-023 | An unknown delivery outcome is never credited as zero | Hub | M16 | PLANNED |
| SAFETY-024 | Water movement no command authorised is a fault, not an observation | Node + Hub | M16 | PLANNED |

**Fourteen invariants moved to `ENFORCED` on 2026-08-31**, when M6 landed the
safety gate, the irrigation machine, the command lifecycle, the shared offline
evaluator, and reconciliation. Four of them are enforced for the halves M6 owns
and name the milestone that completes them:

- **SAFETY-001** holds on the Hub (`commands.command_id` as the primary key, a
  terminal-status check on every result) and in the simulator's dedup ring. The
  firmware half is M9.
- **SAFETY-002** and **SAFETY-007** are enforced by the shared validator and by
  the simulator that calls it. M9 puts the same function in firmware; M11 adds
  the hardware backstop.
- **SAFETY-013** and **SAFETY-015** are enforced by `rhizo_policy` and by the
  simulator's single call site. M9 adds the firmware NVS path.
- **SAFETY-016** is enforced on the Hub - replay is idempotent on `event_id`
  and no dose is issued to a reconciling plant. The Node half shipped in M2.

Milestone M8 re-verifies SAFETY-001 … SAFETY-010 and SAFETY-012 end-to-end in
the full Docker environment, SAFETY-013 … SAFETY-020 in its network-isolation
scenarios (SCEN-090…SCEN-107), and SAFETY-021 in its battery and deep-sleep
scenarios (SCEN-110…SCEN-117). Time synchronisation is covered by
SCEN-073…SCEN-078. SAFETY-022 … SAFETY-024 belong to milestones that have not
started and are re-verified nowhere yet.

**Done, and demonstrated rather than asserted (2026-09-02).** All forty-one
scenarios pass against the real Docker topology, and each scenario names the
invariants it re-verifies in its own catalogue entry, so the claim can be read
back rather than taken on trust. Seven deliberate mutations - one per safety
mechanism, listed in
[mutation-verification.md](../testing/mutation-verification.md) - each turn the
suite red. Three of them did not, at first: the record says which, why, and what
was strengthened, because a mutation that stays green is a statement about the
tests and not about the mutation.

**No invariant has ever been renumbered, and none ever will be.** SAFETY-001 …
SAFETY-012 are the original twelve and are unchanged. Everything above them was
appended, in four dated batches:

| Added | Invariants | Why |
| --- | --- | --- |
| 2026-08-26 | SAFETY-013 … SAFETY-020 | Node offline autonomy became a requirement ([ADR-015](../adr/015-node-offline-autonomy.md)) |
| 2026-08-28 | SAFETY-021 | A Node that sleeps between samples is not an offline Node ([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md)) |
| 2026-09-01 | SAFETY-022 | A per-plant learned model may narrow a dose and never widen one ([ADR-019](../adr/019-per-plant-adaptive-water-model.md)) |
| 2026-09-01 | SAFETY-023, SAFETY-024 | Measured delivery evidence, and water moving with no command ([ADR-020](../adr/020-verified-watering-and-delivery-evidence.md)) |

The last three rows are **`PLANNED`**: they specify M15 and M16, neither of which
has started, and nothing in the enforced set changed when they were appended.

Two existing invariants gained scope on 2026-08-26 rather than changing meaning:

- **SAFETY-006** (rolling cap) now counts autonomous doses in the same window -
  one budget per plant, not one per control path. See SAFETY-014.
- **SAFETY-012** (uncertainty ⇒ no watering) now also governs the Node's
  offline gate, which is why it lists the Node as an enforcer.

**Hub time synchronisation added no invariant.** When the Node clock source
changed from NTP to `hub.time` over MQTT on 2026-08-26
([ADR-013](../adr/013-clock-and-time-semantics.md)), the count stayed at twenty
deliberately. The mechanism is a *means* of satisfying SAFETY-002 - "an expired
command never executes" - not a new safety property, so SAFETY-002 gained the
enforcing rule, the failure scenarios, and three tests instead. The isolated-Node
case, where no synchronisation is possible at all, is already SAFETY-015. A
further invariant would have restated one of the two without constraining
anything new, and an invariant catalogue is only useful while every entry earns
its number.

That the registry later reached twenty-four is not a reversal of this. SAFETY-021
constrains a state that did not exist in the model on 2026-08-26, and
SAFETY-022 … SAFETY-024 constrain decisions no component was yet permitted to
make. Each earned its number by forbidding something no existing entry forbade;
none restated one.

---

## SAFETY-001 - Duplicate command, single watering

**Statement.** If the same watering command (`command_id`) is delivered to a
Node more than once - by MQTT QoS 1 redelivery, by a Hub retry, or by a
broker restart - the pump runs at most once.

**Rationale.** QoS 1 is at-least-once by definition. Without command-level
idempotency, every network hiccup is an over-watering event.

**Enforcing components.**

- *Node*: maintains a bounded set of recently executed `command_id`s. Before
  actuating, the id is written to NVS; on repeat, the stored result is
  re-published rather than the pump re-run.
- *Hub*: `commands.command_id` is the primary key; a result for an already
  terminal command updates nothing and creates no second `watering_event`.

**Persisted state required.**

- Node NVS: ring of last 16 `command_id`s + their outcomes.
- Hub SQLite: `commands` (PK `command_id`), `processed_messages`.

**Failure scenarios covered.** Broker redelivery after reconnect; Hub crash
between publish and result; Node reboot between receipt and result publish.

**Planned tests.**

- `safety_001_duplicate_command_single_actuation` - **green since M2**
  (`node-simulator`, unit) plus
  `safety_001_the_same_command_published_three_times_actuates_once`
  (`tests/safety_007.rs`, real broker): three publications, three results, one
  actuation, confirmed against the reservoir. The Hub half remains M6.
- `safety_001_duplicate_command_single_actuation` (integration, M6): publish the
  same command twice, assert exactly one `watering_event` and one pump run.
- `safety_001_repeat_result_is_idempotent` (unit, M6).
- Property test: N random duplications of a command sequence produce actuation
  count == distinct `command_id` count.

**Enforced since M6 (2026-08-31)** for the Hub and the simulator; M9 for
firmware; re-verified in M8 scenario `duplicate-command`. The Hub half is
`safety_001_duplicate_command_single_actuation` (`rhizo-hub`, real
broker): one command, three identical results with distinct `message_id`s, one
`watering_event`.

---

## SAFETY-002 - Expired command never executes

**Statement.** A water command whose `expires_at` has passed is refused by the
Node and never actuates the pump.

**Rationale.** A Node that was offline for six hours must not wake up and
execute the queue of commands the broker held for it. Yesterday's decision is
not evidence about today's soil.

**Enforcing component.** Node (authoritative). The Hub also refuses to count
an expired command as delivered.

**Persisted state required.** None beyond the command itself - but the Node
needs a trustworthy wall clock, which is why:

> **A Node that is not synchronised to the Hub clock must refuse every water
> command** with `reason = clock_unsynced`. It cannot evaluate TTL, so under
> SAFETY-012 it must decline. Synchronisation arrives over MQTT
> ([mqtt-v1.md](../protocol/mqtt-v1.md) §5.12) and expires by age, so this covers
> both "never synchronised" and "synchronisation too old". See
> [time-model.md](time-model.md).

**Failure scenarios covered.** Long Node offline period; broker holding QoS 1
messages; clock skew; Node booting with an unset RTC; **a stale `hub.time`
attempting to move the Node clock backwards**; **a duplicated `hub.time`
replayed to keep the synchronisation window alive without a newer Hub
timestamp**; synchronisation ageing out while connected; commands arriving in the
window after reconnect but before re-synchronisation.

**Planned tests.**

- `safety_002_expired_command_rejected` (unit, contract crate; and **green
  since M2** at Node level in `node-simulator`).
- `safety_002_offline_node_rejects_queued_commands` (integration, M6).
- `safety_002_unsynced_clock_rejects_command` (unit, M9 shared logic).
- `safety_002_stale_time_sync_never_applied` (unit): a `hub.time` older than
  the last applied one is ignored, so the clock never moves backwards.
- `safety_002_duplicate_time_sync_does_not_extend_validity` (unit): the same
  `hub_time_ms` replayed many times never refreshes `synced_at_monotonic`, so
  `clock_synced` still becomes false once `TIME_SYNC_MAX_AGE_SECONDS` elapses.
  Acceptance is **strictly** increasing, not non-decreasing.
- `safety_002_sync_age_expiry_rejects_command` (unit): synchronisation older than
  `TIME_SYNC_MAX_AGE_SECONDS` makes `clock_synced` false and commands refused.
- `safety_002_command_refused_until_resync_after_reconnect` (integration, M8).

**Becomes enforced.** M6 (simulator, via the shared `validate_water_command`);
M9 (firmware).

---

## SAFETY-003 - Leak lockout

**Statement.** While the leak sensor reports water present, no watering occurs -
automatic, recommended, **or manual**. Clearing requires the leak signal to be
absent *and* an explicit operator reset.

**Rationale.** A leak means water is already going where it should not. The one
thing that must not happen next is more water. Manual override is excluded
deliberately: the operator who would click "water anyway" is exactly the person
who has not yet looked at the floor.

**Enforcing components.** Hub (gate, first check in `evaluate`) and Node
(local refusal, in case the Hub is stale).

**Persisted state required.** One `plant_lockouts` row per latched or held
reason (since 2026-10-22, [ADR-021](../adr/021-independent-plant-lockouts.md));
`plants.lockout_reason` / `lockout_since` are a display summary only. Leak state
on Node in RAM.

**Failure scenarios covered.** Leak during a dose; leak while the Hub is
restarting; leak sensor asserting between the safety check and actuation
(caught by the Node's own check).

**Planned tests.**

- `safety_003_leak_blocks_automatic` (property, domain).
- `safety_003_leak_blocks_manual_api` (integration, M6) - asserts the REST
  endpoint returns 409 rather than issuing.
- `safety_003_leak_requires_explicit_reset` (unit).

**Enforced since M6 (2026-08-31).** Real sensor in M11.
`safety_003_leak_blocks_all_modes` is the property over random states and modes;
`safety_003_leak_blocks_manual_api` is the API half, and the broker-backed
`safety_003_leak_blocks_manual_api_with_nothing_published` adds the assertion a
status code cannot make - that no message appears on any command topic.

**Correction (2026-10-21): a stale leak reading erased the latch.** The gate
answered `LeakState::Unknown` with `Uncertain` *before* consulting the sticky
lockout, the Hub persisted that answer over `leak`, and `uncertain` auto-cleared
the moment telemetry resumed - a leak lockout lifted with no operator. Found by
`scenario_leak` on CI (End-to-end run 39663877363). `safety_gate` now refuses
`Detected` first, then honours a sticky or held lockout, and only then answers
`Unknown` with `Uncertain`; every step still refuses, so no new permission
exists. Regression tests:
`gate::leak::safety_003_an_unknown_signal_does_not_displace_a_sticky_lockout`,
`gate::leak::safety_003_a_leak_lockout_survives_a_silent_sensor_and_its_return`
(domain, the tick loop folded), and the Hub
`safety_003_a_leak_lockout_survives_a_silent_sensor_and_its_return` (real ticks,
then the operator reset) and `safety_003_removing_the_pump_does_not_rewrite_a_leak_lockout`.
**Cutover (2026-10-21, M9 report §15).** Every lockout is now an independent
`plant_lockouts` record and the gate reads only those: a forward clock step and
a `clock_unsynced` refusal each record a hold *beside* a latched leak, a
detected leak is latched beside any other latch, the automatic clear is gone,
and `lockout/clear` removes one named latch inside the transaction that
re-checks the leak reading. `plants.lockout_reason` is a display summary only.
Regression tests: Hub `safety_003_concurrent_latches_clear_independently`,
`safety_003_a_clock_step_hold_expiring_leaves_the_leak`,
`safety_003_clearing_the_leak_inside_a_clock_hold_leaves_the_hold`,
`safety_003_a_restart_keeps_every_recorded_lockout`,
`safety_003_a_clock_unsynced_refusal_cannot_displace_a_leak`,
`a_latch_written_during_a_pass_is_not_lost`, and
`the_summary_column_decides_nothing`. Since 2026-10-22 a command is also
refused inside its issuing transaction and again before every publish attempt
when a lockout has been recorded (`command::path_f::*`). **Still open:** the
interval between that last check and the broker taking the message, after
which nothing recalls a command (M9 report §15, *What path F still leaves
open*); SAFETY-003 is not yet declared closed.

**Stage 6 assessment (2026-10-22, [ADR-021](../adr/021-independent-plant-lockouts.md),
M9 report §15 *Stage 6*).** Of the six loss paths, A (clock step), B (a leak over
another latch), C (a silent sensor over a leak), D (a `clock_unsynced` settle)
and E (the automatic clear) are **closed by construction** - no writer can
replace or remove another's record, and there is no automatic clear. F (a
lockout recorded while a command is on its way out) is **narrowed**: refused at
issue and before every publish attempt, inside `BEGIN IMMEDIATE`, but not after
the message reaches the broker. Added in stage 6:
`safety_003_after_a_restart_each_lockout_ends_only_its_own_way` (a latch, a
clock-step hold, and a `clock_unsynced` hold across a restart, each ending only
its own way) and the end-to-end SCEN-046 `scenario_concurrent_latches`
(`no_delivery_detected` → leak → leak reset → `no_delivery_detected` still
refuses manual and automatic watering → its own reset → the next automatic dose).
**Status: enforced on the Hub with one documented residual window (F); not
declared closed.** The Node-side half (the Node's own leak refusal) is
unchanged and still awaits a real sensor in M11.

---

## SAFETY-004 - Empty reservoir lockout

**Statement.** When the tank level is at or below `tank_min_percent`, no command
is issued and the Node refuses to run the pump.

**Rationale.** Peristaltic pumps are damaged by dry running, and a dose that
delivers nothing while the system believes it delivered 50 ml corrupts the daily
budget and the moisture model.

**Enforcing components.** Hub gate; Node local check.

**Persisted state required.** Latest tank telemetry with its age; the same
staleness rule as SAFETY-005 applies - an unknown tank level is not a permissive
one.

**Failure scenarios covered.** Tank drains mid-cycle; tank sensor missing; tank
telemetry stale.

**Planned tests.**

- `safety_004_low_tank_blocks_dose` (property, domain).
- `safety_004_unknown_tank_blocks_dose` (unit) - absence is not permission.
- M8 scenario `tank-empty`.

**Enforced since M6 (2026-08-31).** Real sensor in M11.
`safety_004_tank_unknown_or_low_blocks` is the property; the gate answers
`Uncertain` for a level it cannot read and `TankLow` for one it measured, which
is the same distinction protocol §5.8 step 7 draws.

---

## SAFETY-005 - Stale or invalid moisture disables automatic watering

**Statement.** Automatic watering requires a moisture sample that is both
range-valid and no older than `max_sample_age` (default 3× the telemetry
interval, minimum 15 minutes). Otherwise the plant enters `SensorFault` or
`StaleData` lockout.

**Rationale.** Automatic irrigation is a control loop. A control loop without
fresh feedback is an open-loop timer pointed at a plant.

**Enforcing component.** Hub domain gate.

**Persisted state required.** `measurements.received_at` (Hub clock - see
[time-model.md](time-model.md)); `nodes.last_seen_at`.

**Note.** This invariant constrains *automatic* watering. Explicit operator
manual watering is permitted under sensor fault, because a human has taken
responsibility - but it is still subject to SAFETY-003, -004, -006, and -007.
This asymmetry is intentional and must be visible in the UI.

**No power field may widen this window.** `max_sample_age` derives from the
configured telemetry interval and from per-plant `MeasurementPolicy.stale_after`,
and from nothing else. **Neither half may be dropped.** The threshold is
`min(policy.stale_after_ms, max(15 min, 3 x telemetry_interval))`, resolved by
the Hub adapter in `control::inputs::resolved_freshness` and passed into the
gate as `IrrigationInputs::control_max_age` - the domain cannot compute it,
because the cadence is a Node row the domain may not read. An earlier revision
passed the raw `MeasurementPolicy` list into the gate and applied only the policy
half: `stale_after_ms` is validated solely as positive, so an operator could set
a day and have the gate water on day-old data. The gate now clamps whatever it is
handed to `gate::MAX_FRESHNESS_SECONDS` (three hours - the slowest cadence the
Hub will ever configure, tripled) as a backstop, so forgetting the cadence half
again is bounded rather than unbounded.

**One limit per kind, never one limit across kinds.** The same earlier revision
took the *minimum* `stale_after_ms` across every configured kind, so a plant's
ambient-temperature policy silently set its soil-moisture threshold. Each check
now reads its own kind's resolved limit - `control_max_age` for the control
sample, `tank_max_age` for the reservoir - and a plant may read the two from
different Nodes with different cadences. A battery Node's `wake_interval_seconds` is a
*Node-declared* field admitting values up to 86 400 seconds; it feeds the
registry's connectivity/liveness indication and is bounded there
([PRD 040](../prd/040-node-registry-and-health.md) F-040-26), but it must never
reach this threshold. Otherwise a Node could advertise itself a three-day
freshness window and make an old moisture reading look like grounds for watering
\- SAFETY-021's failure arriving through the staleness door. The two calculations
are deliberately separate functions, `max_sample_age_seconds` and
`liveness_interval_seconds`, so that using the wrong one is a visible choice.

**Failure scenarios covered.** Sensor unplugged; Node offline; probe returning
a constant; NaN readings; a battery Node declaring a very long wake interval.

**Planned tests.**

- `safety_005_stale_sample_blocks_auto` (property over random sample ages).
- `safety_005_control_freshness_cannot_be_widened_by_a_declared_wake_interval`
  (unit, already green in M4's registry).
- `safety_005_a_widened_stale_after_cannot_outlive_the_cadence_bound`
  (Hub, end to end through `POST /water`).
- `safety_005_an_unbounded_freshness_limit_is_clamped_to_the_ceiling` and
  `the_tank_limit_and_the_control_limit_do_not_couple` (domain gate).
- `safety_005_invalid_sample_blocks_auto` (unit: NaN, out-of-range, absent).
- M8 scenarios `stale-sensor`, `invalid-sensor-value`.

**Enforced since M6 (2026-08-31).** `safety_005_stale_or_invalid_blocks_auto`
is the property, and it asserts both halves: automatic watering is blocked, and
manual watering is not.

---

## SAFETY-006 - Daily water cap

**Statement.** The total automatically delivered volume for a plant within any
rolling 24-hour window never exceeds `profile.max_daily_ml`.

**Rationale.** This is the last line of defence against a logic bug in the state
machine. Every other rule can fail and this one still bounds the damage.

**Design decision - rolling, not calendar.** A calendar-day cap allows two full
daily allowances within a few hours around midnight. The cap is computed over
`now - 24h`, summing `delivered_ml` from `watering_events`.

**Enforcing component.** Hub, checked immediately before issuing each dose and
again with the dose included (`delivered_today + dose <= max`).

**Persisted state required.** `watering_events(plant_id, completed_at,
delivered_ml)`, indexed on `(plant_id, completed_at)`. Survives restart by
construction.

**Failure scenarios covered.** State machine looping; repeated restarts each
issuing a dose; clock adjustment; partial delivery accounting.

**Planned tests.**

- `safety_006_rolling_24h_cap_never_exceeded` - **property test**, the flagship
  one: generate random command/restart/clock-jump sequences, assert the rolling
  sum never exceeds the cap.
- `safety_006_cap_survives_restart` (integration, M6).

**Enforced since M6 (2026-08-31).** `safety_006_rolling_24h_cap_never_exceeded`
passes at `PROPTEST_CASES=10000` against histories containing restarts, forward
and backward clock steps, interrupted doses, and duplicate results.

**The cap is only as good as the rows it sums** (post-M6 correction,
2026-08-31). The invariant is derived from `watering_events`, so anything that
loses or misfiles a row weakens it silently, in the over-watering direction. Two
such paths were found and closed:

- **A lost `command.result`.** Protocol §5.10 previously stopped a Node's
  retry on the broker's QoS 1 PUBACK, which is written on receipt and says
  nothing about whether the Hub committed. A Hub that crashed in between lost
  the row and the Node never sent it again, so a delivered dose was never
  counted. Closed by `command.result.ack` (§5.14): a result is retained on the
  Node until the Hub acknowledges its own commit.
- **A misattributed offline dose.** A replayed `watering.offline_autonomous`
  event was charged to whichever plant held the actuator binding *at replay
  time*. Rebinding the pump while a Node was isolated therefore charged the
  wrong plant - leaving the plant that really was watered with a clean budget
  and free to be watered again. Closed by `detail.plant_id` (§5.4): the dose
  names its own subject, and that name is written in the same transaction as the
  event.

Both are covered by named tests; neither changed the invariant's statement, its
enforcing component, or its rolling-window derivation.

**The same argument has a Node-side half, and it is M9 work.** Retaining a
result until the Hub acknowledges it turns the Node's single `pending_result`
slot into a **bounded durable ledger**, and a bounded ledger saturates. Firmware
must therefore fail closed when it is full and must not silently discard an
unacknowledged watering result in a way that can under-count delivered water -
which would starve this cap from the far end, invisibly. The requirement is
[ADR-014](../adr/014-failure-and-retry-policy.md) §Node-side pending-result
ledger and PRD 090 F-090-17…19; M9-011 decides the mechanism and M9-022 verifies
it. **Not enforced today**, because no firmware exists: the Node simulator
bounds its ledger at 32 entries and evicts the oldest, which is acceptable for a
host that is exercising the protocol and is explicitly *not* a specification for
firmware.

---

## SAFETY-007 - Node hard maximum cannot be bypassed

**Statement.** No command from the Hub or cloud, however well-formed, causes
the Node to run the pump longer than `FIRMWARE_MAX_RUN_SECONDS` or deliver
more than `FIRMWARE_MAX_ML_PER_RUN` in one command. In any 24 hours it delivers at
most `FIRMWARE_MAX_DAILY_ML` and runs the pump at most
`FIRMWARE_MAX_DAILY_RUN_SECONDS`. Between two runs it waits at least
`FIRMWARE_MIN_PAUSE_SECONDS`.

**Rationale.** This is the invariant that makes the system trustworthy with a
real plant and a real floor. Every other component may be compromised, buggy, or
misconfigured; the Node still cannot flood the room.

**Enforcing component.** Node firmware **only**. These constants are compile-
time, are not present in the retained config topic, and there is no message that
can change them.

**Additional hardware backstop (M11).** A hardware watchdog and an unconditional
`pump_off()` timer independent of the MQTT task, so that a hung task cannot
leave the pump energised.

**Persisted state required.** Volume and run time per observed hour in NVS
(`DailyUsage` in `rhizo-mqtt-contract`, one implementation for firmware and
simulator).

**How the 24 hours are counted** (M11-015, 2026-12-22):

| Option | Verdict |
| --- | --- |
| Calendar day | Rejected. Two allowances fit around midnight, and the Hub sets the clock |
| Fixed 24-hour window from the first dose | Rejected. Two allowances fit around its end |
| Sliding window, one bucket per hour | **Chosen.** A dose is released 24 to 25 observed hours later |

- Only time the Node measured itself counts: awake time from the monotonic timer
  and a timer sleep with valid retained memory. A restart, a power cut, a lost
  connection or a new wall clock adds nothing. Without a trusted clock the limit
  works the same.
- There is no command, setting or message that clears it. The Hub can only lower
  what is allowed.
- A dose is charged in full in the write that comes before the pump starts, and
  corrected to the real run afterwards. A power cut or a driver error keeps the full
  charge.
- The run time limit exists because the Hub sets `pump.ml_per_second`. A false value
  makes the millilitres wrong, but not the seconds.
- Unreadable or missing records count as a used-up limit. Two slots are kept, and every
  dose is written before and after its run, so one damaged slot does not forget it.
- An erased store starts at zero, but it has also lost the fitted sensors and the pump
  range. Such a Node cannot water until a person sets them over USB.
- Flash: no write of its own on an idle Node, at most 25 extra writes after a dose.
  A restart loses at most one hour of progress, which only waits longer. A Node
  that restarts more often than once an hour never releases anything and stops
  watering. That is intended.

**Limits the Hub cannot loosen** (M11-016, 2026-12-22):

| Limit | Value | Set by | What the Hub can do |
| --- | --- | --- | --- |
| One run | 20 s | Firmware | Shorten it with `pump.run_limit_seconds` |
| Run time in 24 hours | 360 s | Firmware | Ask for less |
| Pause between runs | 60 s | Firmware | Lengthen it with `pump.cooldown_seconds` |
| Pump rate | A range up to 90 ml/min | USB, `provision pump-rate` | Choose a value inside the range; narrow the range or remove the pump through `peripherals.pump_rate` (M13-057), never create or widen it |

- There is no flow sensor, so every volume is **calculated**: run time multiplied by a
  rate. Only the seconds are certain. 360 s of the fastest accepted pump are 540 ml, and
  that is the real bound. A faster pump needs shorter limits in the firmware.
- Without a range, or with a rate outside it, the pump counts as unavailable.
- The hardware the Hub sets (M13-057) is a statement about wiring: it never enables an
  output, is refused while a dose is in flight, and has no field for contact inversion.
- The pause counts observed time and is stored with the daily limit, so a restart
  never shortens it.

**Failure scenarios covered.** Malicious or buggy Hub sending `10000 ml`; a
compromised cloud; an operator typo; Hub software regression.

**Planned tests.**

- `safety_007_oversized_command_rejected` (unit, contract crate - the shared
  `validate_water_command` both simulator and firmware call).
- `safety_007_simulator_refuses_like_hardware` - **green since M2**
  (`crates/node-simulator/tests/safety_007.rs`), earlier than planned because
  the simulator exists: it publishes `requested_ml: 10000` straight to the
  broker and asserts on the reservoir as well as the reported number.
- `safety_007_oversized_command_clamped_not_delivered` (unit, M2).
- `safety_007_simulator_refuses_like_hardware` (integration, M6) - the simulator
  must be no more permissive than firmware.
- `firmware/node-app/tests/daily_limit.rs` and the property test in
  `safety.rs`: 24-hour window, restarts, clock jumps, power cuts, flash writes.
- M11: hardware-in-the-loop test with a measuring cup.

**Enforced since M6 (2026-08-31)** for the shared validator and the simulator;
M9 for firmware; M11 for real hardware including the watchdog. M6 extracted
steps 10-12 into `rhizo_mqtt_contract::safety::bound_dose` so the *autonomous*
actuation path applies the same ceilings from the same function.

---

## SAFETY-008 - Cloud outage does not disable monitoring

**Statement.** With the cloud unreachable, telemetry ingestion, persistence,
plant state, recommendations, the REST API, and metrics all continue to work.

**Rationale.** The whole thesis of the project.

**Enforcing component.** Hub architecture - the outbox pattern. The control
loop has no code path that awaits a cloud response.

**Persisted state required.** `pending_cloud_events` grows; a configured cap
(`outbox_max_rows`, default 500 000) triggers oldest-first pruning of
low-value events (measurements) while preserving high-value ones (watering
events, lockouts) and raising an alert.

**Planned tests.** Demonstrated in M7:

- `safety_008_hub_readiness_stays_200_without_cloud` and the real-Mosquitto
  Hub integration/irrigation suites with `cloud-api` stopped (M7).
- M8 scenario `cloud-outage-recovery`.

**Enforced since M7 (2026-08-31).**

---

## SAFETY-009 - Cloud outage does not bypass safety

**Statement.** A cloud outage never relaxes a lockout, never grants extra daily
volume, and never causes a dose to be issued that would not have been issued
with the cloud up.

**Rationale.** The inverse of SAFETY-008: degradation must be in features, never
in safety. A "we cannot reach the cloud so we will assume it is fine" path is
exactly the class of bug this forbids.

**Enforcing component.** Hub - cloud state is not an input to
`rhizo_domain::evaluate`. This is enforced structurally: `IrrigationInputs` has
no cloud-derived field, and the `domain` crate cannot depend on `cloud-client`.

**Planned tests.** Demonstrated in M7:

- `safety_009_decisions_identical_with_cloud_down` (integration, M7): run the
  same scenario with cloud up and down, assert the issued command sequence is
  identical.

**Enforced since M7 (2026-08-31).**

---

## SAFETY-010 - Hub restart does not replay completed commands

**Statement.** Restarting the Hub - at any point, including mid-dose
\- never causes a previously completed command to be re-issued or a completed
watering event to be double-counted.

**Rationale.** Crash-restart loops are common in practice. A restart that
re-waters is a restart that floods.

**Enforcing component.** Hub, via the persist-before-publish ordering and
terminal command states.

**Recovery procedure on boot:**

```text
1. load all commands with status IN ('issued','in_flight')
2. for each:
     expires_at < now  → mark 'expired', irrigation_state → Recheck
     otherwise         → mark 'in_flight', await result until expires_at
3. never re-publish a command that already has a command_id on the wire
4. rebuild irrigation state from SQLite, never from defaults
```

**Persisted state required.** `commands.status` with terminal states
(`completed`, `rejected`, `expired`, `failed`); `irrigation_state` table.

**Planned tests.**

- `safety_010_restart_mid_command_no_replay` (integration, M6): kill the process
  after publish, restart, assert no second command and no second event.
- `safety_010_terminal_commands_never_reissued` (property).

**Enforced since M6 (2026-08-31).** `safety_010_restart_mid_command_no_replay`
and the broker-backed `restart_mid_command` both assert the two halves: no
second command, and exactly one `watering_event`.

---

## SAFETY-011 - Node restart converges to pump off

**Statement.** However a Node restarts - power loss, watchdog, panic, OTA - it
comes up with the pump de-energised and does not resume an interrupted dose.

**Rationale.** An interrupted dose of unknown delivered volume must not be
completed blindly; the correct response is to report what is known and let the
Hub re-evaluate with fresh soil data.

**Enforcing component.** Node firmware.

**Requirements this places on the design:**

- The pump GPIO must be driven to the inactive level as the first action in
  `main`, before Wi-Fi, before MQTT. The driver must be chosen so the *default*
  electrical state of an un-driven pin is pump-off (pull-down on the MOSFET
  gate), so the pump is also off during the bootloader window.
- Before actuating, the Node records `command_id` + `started_at` in NVS.
- On boot, an unfinished record produces a `command_result` with
  `status = interrupted` and `delivered_ml = null`.
- The Hub treats `interrupted` as a terminal, non-crediting outcome and moves
  to `Recheck` rather than assuming success or failure.
- After a boot the pump stays disarmed until a configuration newer than the
  stored one enables it; a Node with no stored configuration (new, or its
  stored state lost) never arms from the first one it applies, which may be an
  obsolete retained permission (2026-12-28, `PumpArming::applied_after`;
  `the_first_configuration_after_a_loss_never_arms`, broker test
  `a_retained_pump_permission_does_not_arm_a_node_that_lost_its_state`).

**Planned tests.**

- `safety_011_interrupted_dose_reported` - **green since M2**
  (`node-simulator`, unit): a restart mid-dose reports `interrupted` with
  `delivered_ml: null`, credits the full requested volume, and deduplicates the
  command afterwards. `restart_mid_dose_kills_the_node_after_the_state_write_and_reports_interrupted`
  covers the fault path.
- `safety_011_boot_state_pump_off` (unit, firmware host tests).
- `safety_011_interrupted_dose_reported` (integration, M9 with simulator
  restart; M11 with real hardware).

**Becomes enforced.** M9 (firmware logic, host-testable); M11 (hardware).

---

## SAFETY-012 - Uncertainty defaults to no watering

**Statement.** Whenever a required input to the watering decision is missing,
unparseable, contradictory, or of unknown age, the decision is *do not water*
plus a visible lockout - never *water anyway*.

**Rationale.** This is the meta-invariant. It converts every unforeseen gap in
the other eleven into a safe outcome rather than an undefined one.

**Enforcing component.** `rhizo_domain::evaluate`, structurally.

**Design requirement.** `IrrigationInputs` uses `Option<T>` for every input that
can be absent, and the safety gate matches exhaustively. There is no
`unwrap_or_default()` on a safety input, and no `_ =>` arm that falls through to
a permissive branch. A new input added without a gate arm must fail to compile.

**Failure scenarios covered.** Everything not enumerated elsewhere: new sensor
types, partially migrated databases, profile fields added later, corrupt rows.

**Planned tests.**

- `safety_012_corruption_never_makes_the_node_more_permissive` - **green since
  M2** (`node-simulator`, `tests/state_fails_closed.rs`): arbitrary corruption
  of persisted state can never restore actuation permission, replenish a budget,
  shorten a cooldown, or substitute a policy.
- `safety_012_missing_input_never_waters` - property test that generates
  `IrrigationInputs` with random fields set to `None` and asserts the decision is
  never `IssueDose` when any safety-relevant input is `None`.
- A compile-time guard: the gate `match` is exhaustive with no catch-all arm.

**Enforced since M6 (2026-08-31).** `safety_012_missing_input_never_waters` is
the property, and `safety_012_no_catch_all_arm_on_a_safety_match` is its
compile-time half, asserted against the gate's own source.

---

## SAFETY-013 - Autonomous action requires a validated, persisted policy

**Statement.** An isolated Node actuates only from an offline policy that the
Hub validated, that the Node re-validated and persisted, and that is currently
active. No policy, an unparseable policy, a failed CRC, an unknown version, or
`enabled = false` all mean **no actuation**.

**Rationale.** This is the invariant that separates "provisioned autonomy" from
"a Node improvising". A Node that invents a threshold because it has none is
more dangerous than a Node that does nothing, because nobody authorised what it
does and nobody can predict it. Absence of configuration is not permission -
SAFETY-012 applied to the offline path.

**Enforcing component.** Node, in `rhizo_policy::evaluate_offline`, gate steps
1-2 ([offline-autonomy.md](offline-autonomy.md) §4).

**Persisted state required.** NVS: `policy_blob` + `policy_version` + CRC, and the
active/staging pointer. The simulator mirrors this in its state file.

**Failure scenarios covered.** Never-provisioned Node; NVS erased by a
reflash; corrupted flash sector; policy for a plant whose actuator binding was
removed; operator disabled autonomy but the Node has not yet been told.

**Planned tests.**

- `safety_013_no_policy_never_actuates` (property, `rhizo-policy`): generate
  arbitrary inputs with `policy = None`; assert the decision is never `Dose`.
- `safety_013_corrupt_policy_never_actuates` (unit): bit-flipped blob, bad CRC,
  truncated blob, unknown version - each refuses and keeps the previous policy.
- `safety_013_disabled_policy_never_actuates` (unit).
- SCEN-093, SCEN-094.

**Enforced since M6 (2026-08-31)** by the evaluator and the simulator; M9 adds
the firmware NVS path.

---

## SAFETY-014 - Offline doses obey the same caps and hard limits

**Statement.** Water delivered autonomously counts toward the **same** rolling
volume window as commanded water, and is bounded by the same firmware hard
limits. There is one budget per plant, not one per control path.

**Rationale.** Two independent budgets is the obvious way to build this and the
obvious way to double-water a plant: the Node spends its allowance while
isolated, reconnects, and the Hub - whose own counter never moved - spends the
allowance again.

**Enforcing components.**

- *Node*: `budget_used_ml` accumulator checked before every autonomous dose;
  `validate_water_command`'s hard limits apply unchanged to the actuation path.
- *Hub*: after reconciliation the rolling window is recomputed from
  `watering_events` rows, which now include `origin = 'offline_autonomous'`
  entries - so the Hub's budget absorbs the Node's spending automatically.

**Persisted state required.** Node NVS accumulator + window start; Hub
`watering_events` with `origin`.

**Failure scenarios covered.** Long isolation with several autonomous cycles;
reconnect immediately after an autonomous dose; Node and Hub disagreeing about
elapsed time; repeated reboots during isolation.

**Planned tests.**

- `safety_014_offline_dose_counts_in_rolling_window` (integration, M6).
- `safety_014_combined_budget_never_exceeded` (**property**): interleave random
  commanded and autonomous doses across a simulated 72 h with reconnections;
  assert the rolling 24 h sum never exceeds `max_volume_per_window`.
- `safety_014_hard_limit_applies_offline` (unit): a policy dose is still clamped
  by `FIRMWARE_MAX_ML_PER_RUN`.
- SCEN-096, SCEN-101.

**Enforced since M6 (2026-08-31)**, re-verified M8, hardware M11.
`safety_014_combined_budget_never_exceeded` passes at `PROPTEST_CASES=10000`.

---

## SAFETY-015 - Clock uncertainty never grants budget or shortens a cooldown

**Statement.** An isolated Node evaluates every offline rule from **monotonic
elapsed time**. Loss of wall-clock sync, clock drift, or a reboot never
replenishes the volume budget, never shortens a cooldown, and never shortens a
confirmation or absorption interval.

**Rationale.** Offline rules are durations, so they do not need a calendar
([ADR-013](../adr/013-clock-and-time-semantics.md)). But a reboot resets the
monotonic clock, and the naive recovery - "start the day fresh" - would let a
Node in a reboot loop water without limit. The safe direction is to assume no
time has passed.

**Enforcing component.** Node. `evaluate_offline` takes elapsed time as a
parameter and has no clock access at all, so this is structural rather than
disciplined.

**Persisted state required.** `budget_used_ml`, `window_started_monotonic`, and
`cooldown_remaining_ms` - the cooldown stored as a **remaining duration**, never
as an absolute deadline the Node might not be able to interpret after boot.

**Note.** Hub commands are unaffected: they still require a synced wall clock and
are still refused otherwise (SAFETY-002). This invariant governs only the
autonomous path.

**Failure scenarios covered.** Boot with no Hub synchronisation ever;
synchronisation lost mid-isolation; wall clock jumping backward or forward when a
late `hub.time` is applied on reconnect; repeated power cycling; overflow of the
monotonic counter.

**Planned tests.**

- `safety_015_reboot_does_not_replenish_budget_or_shorten_cooldown` - **green
  since M2** (`node-simulator`, `tests/isolation.rs`): ten consecutive reboots
  leave the stored cooldown and budget untouched, and observed time is the only
  thing that moves them.
- `safety_015_reboot_does_not_replenish_budget` (property): random reboot points
  in a dosing sequence; assert total delivered never exceeds the window cap.
- `safety_015_reboot_does_not_shorten_cooldown` (unit).
- `safety_015_unsynced_clock_still_refuses_commands` (unit) - SAFETY-002 holds.
- `safety_015_monotonic_overflow_is_safe` (unit).
- SCEN-097, SCEN-098.

**Enforced since M6 (2026-08-31)** by the evaluator; M9 adds firmware
persistence. `evaluate_offline` takes credited elapsed time as a parameter and
the crate cannot read a clock, so this is structural rather than disciplined.

---

## SAFETY-016 - Offline actions reconcile exactly once

**Statement.** Events buffered during isolation are applied to Hub history
exactly once however many times they are replayed, and the Hub issues no dose to
a reconnecting plant until reconciliation completes.

**Rationale.** Two failure modes meet at the reconnection seam. Replaying a
buffered dose twice inflates history and the budget. Issuing a fresh dose to a
plant that autonomously watered ninety seconds ago delivers double water to a
plant that already has enough - and the Hub cannot know that until it has read
the buffer.

**Enforcing components.**

- *Node*: stable `event_id` per buffered event, generated once at buffering
  time and never regenerated on replay; events retained until acknowledged.
  While an autonomous dose is still unacknowledged, every Hub water command is
  refused with `cooldown_active` (protocol §5.8 step 13b, M11-018). This closes
  the seam between a reconnecting Node's `status` and the Hub's first committed
  replay batch, which the Hub cannot see: the Hub acknowledges only after the
  commit, so a command decided without the dose finds the Node still holding it.
- *Hub*: dedup on `event_id` through the existing `processed_messages`
  transaction; plant held in `Uncertain` until the Node signals replay complete
  and the Hub has committed it. A replayed dose is dated no earlier than the
  Node's measured clock offset allows and never after its arrival, so the pause
  and the 24-hour total cannot be shortened by a Node clock behind the Hub's
  (M11-018).

**Persisted state required.** Node event ring with ids and `node_seq`;
`last_reconciled_seq`; Hub `processed_messages`, `watering_events.origin`.

**Failure scenarios covered.** Node disconnects mid-replay and reconnects; Hub
crashes mid-reconciliation; broker redelivers a replay batch; Node reboots
after replay but before acknowledgement; two reconnections racing.

**Planned tests.**

- `safety_016_replay_is_idempotent` - **green since M2**
  (`node-simulator`, `tests/replay.rs`), with
  `safety_016_event_id_is_stable_across_every_replay` (unit) and
  `event_ids_survive_a_restart_unchanged`. The Node half is complete; the Hub
  half remains M6.
- `safety_016_replay_is_idempotent` (property): replay a buffered set an
  arbitrary number of times in arbitrary order; assert one `watering_event` per
  distinct `event_id`.
- `safety_016_no_dose_before_reconciliation_completes` (integration, M6): assert
  the Hub publishes no command while a plant is reconciling.
- `safety_016_hub_crash_midreplay_loses_nothing` (integration).
- SCEN-100, SCEN-101, SCEN-102.

**Enforced since M6 (2026-08-31)** on the Hub; the Node side shipped in M2;
re-verified M8. The hold is derived from `replay_progress` rather than stored in
a flag, so a routine `node.status` cannot clear it.

**"Exactly once" also means "to exactly one plant"** (post-M6 correction,
2026-08-31). Idempotence on `event_id` guarantees one row per dose; it says
nothing about *whose* row it is. Attribution originally resolved the plant from
`actuator_bindings` at replay time, which asks a question about the present and
applies the answer to the past - and an isolated Node is precisely when an
operator has time to rebind a pump. A dose delivered to plant A while A was
alone was then charged to plant B, leaving A with a clean budget and free to be
watered again immediately. A replayed `watering.offline_autonomous` event now
carries `detail.plant_id` (protocol §5.4), written onto the `watering_events`
row inside the same transaction as the event, so the charge is fixed when the
history is committed. Covered by
`safety_016_a_replayed_dose_is_charged_to_the_plant_the_node_named` and
`safety_016_a_named_dose_survives_repeated_replay_and_further_rebinding`, with
`without_a_named_plant_the_dose_follows_the_binding` as the negative control
that pins the fallback for a Node predating the field.

---

## SAFETY-017 - A required measurement that is missing or stale blocks action

**Statement.** A plant's offline policy names the measurements it requires. If any
required measurement is absent, stale beyond its limit, or of non-`Ok` quality,
autonomous actuation is refused. Advisory measurements never gate actuation.

**Rationale.** SAFETY-005 says the same thing about the Hub's control loop; this
extends it to the Node and makes it *per plant*. It also states the converse,
which matters just as much: a plant that never had a pot scale must not be
blocked by the absence of one. Requirements are declared, not inferred.

**Enforcing component.** Node, gate steps 6-7. The `role` on each
`SensorBinding` (`Control` / `Required` / `Advisory`) is the source of truth
([ADR-016](../adr/016-plant-binding-and-policy-model.md)).

**Persisted state required.** The required-measurement list inside the persisted
policy; per-kind last-sample timestamps in Node RAM.

**Failure scenarios covered.** Probe unplugged mid-isolation; sensor returns
`Fault` quality; one of several required kinds goes stale; a kind the plant never
bound is missing (must **not** block); uncalibrated sensor reporting a value.

**Planned tests.**

- `safety_017_missing_required_blocks` (property): for each required kind,
  remove it and assert refusal.
- `safety_017_missing_advisory_does_not_block` (property) - the converse.
- `safety_017_non_ok_quality_blocks_control` (unit): `Uncalibrated`, `Suspect`,
  and `Fault` are all unusable for control.
- `safety_017_unbound_kind_is_irrelevant` (unit).
- SCEN-099, SCEN-105.

**Enforced since M6 (2026-08-31)**, on both the offline path
(`safety_017_missing_required_blocks`) and the Hub's own gate, which reads the
`required` role from the plant's bindings. The converse,
`safety_017_missing_advisory_does_not_block`, is asserted alongside it.

---

## SAFETY-018 - A plant with no actuator binding has no actuation path

**Statement.** A monitoring-only plant cannot be watered by any path: no command
may be issued for it, no offline policy may enable automation for it, and the API
refuses the attempt distinguishably from a safety refusal.

**Rationale.** Monitoring-only is the common case in a real home, not a degraded
state. Modelling it as "has a pump but it is disabled" produces a plant sitting in
a permanent lockout and a UI offering watering controls for hardware that does not
exist - which is how an operator comes to believe water is possible when it is
not.

**Enforcing component.** Hub, at validation and at the API boundary.

**Persisted state required.** Absence of a row in `actuator_bindings` - the
`[0..1]` cardinality is the mechanism.

**Distinguishable refusal.** `POST /plants/{id}/water` returns **422**
`no_actuator_bound`, not 409 (which means "refused by safety") and not 500. The
UI renders no watering controls at all rather than disabled ones.

**Failure scenarios covered.** Watering a monitoring-only plant via API; enabling
connected or offline automation without an actuator; removing an actuator binding
while automation is enabled; a policy naming an actuator the Node never
declared; **applying a species preset carrying dose and cooldown defaults to a
plant with no actuator** (M5-018) - which must succeed and create measurement
policies, while creating no actuator binding and no actuation path.

**Planned tests.** All present and green as of M5 (2026-08-29):

- `api::plants::tests::safety_018_no_actuator_no_command` - `POST /water` on a
  monitoring-only plant.
- `api::offline_policy::tests::safety_018_automation_rejected_without_actuator`
  \- authoring is refused, and `validate::tests::safety_018_a_policy_without_an_actuator_is_rejected`
  refuses it in the shared validator whether the policy is enabled or not.
- `api::plants::tests::safety_018_api_returns_422_not_409` - the distinction is
  the point, and the same test proves no `force`, `override`, or `bypass` field
  is honoured.
- `offline_policy::tests::safety_018_a_plant_with_no_actuator_cannot_have_an_offline_policy`
  and `binding::tests::*` - a binding naming an undeclared capability is refused.
- `api::plants::tests::safety_018_preset_creates_no_actuation_path` - applying a
  preset to a monitoring-only plant succeeds, writes its measurement policies,
  writes no `actuator_bindings` row, and leaves the plant unwaterable.
- `recommend::tests::safety_018_a_plant_with_no_actuator_is_never_advised_to_water`.
- SCEN-106, as `binding::tests::scen_106_a_monitoring_only_plant_binds_normally`
  and `api::bindings::tests::scen_106_a_monitoring_only_plant_is_first_class`.

**Enforced.** M5 (validation and API); M12 adds the UI omission.

---

## SAFETY-019 - Policy activation is atomic

**Statement.** A policy update that is invalid, interrupted, or truncated leaves
the previously active policy in force. At every instant exactly one valid policy
is active, or none.

**Rationale.** The dangerous failure is a half-written policy taking effect - a
Node acting on a dose field from the new policy and a cooldown from the old.
Power loss during a flash write is not exotic; it is the normal way an
unmaintained Node eventually fails.

**Enforcing component.** Node: validate → stage → verify read-back → atomic
activate → acknowledge ([offline-autonomy.md](offline-autonomy.md) §7). Steps
before activation are non-destructive.

**Persisted state required.** Separate `policy_blob` and `policy_staging` regions,
each CRC-protected, plus an atomically flipped active pointer.

**Failure scenarios covered.** Power loss at each step; CRC failure on read-back;
policy exceeding a firmware hard limit; policy naming an undeclared capability;
`policy_version` at or below the applied version (retained-message replay after a
rollback); repeated redelivery of the same policy.

**Planned tests.**

- `safety_019_interrupted_activation_leaves_one_valid_policy` - **green since
  M2** (`node-simulator`, `tests/policy.rs`): the process is killed after each
  of the five steps and a reload from disk finds exactly one valid active policy
  whose checksum matches and whose version equals the acknowledged one.
  `safety_019_invalid_policy_keeps_previous` and
  `safety_019_lower_version_ignored` are green there too.
- `safety_019_invalid_policy_keeps_previous` (unit, one case per rejection reason).
- `safety_019_interrupted_activation_leaves_one_valid_policy` (property):
  interrupt at every step index; assert exactly one valid active policy after.
- `safety_019_lower_version_ignored` (unit).
- SCEN-095, SCEN-103.

**Becomes enforced.** M9 (firmware); modelled in M6 by the simulator.

---

## SAFETY-020 - Lost buffered history is reported as an explicit gap

**Statement.** When the Node event buffer overflows, the loss is recorded as a
gap marker carrying the lost `node_seq` range and count, replayed on reconnect,
stored, and made visible. Audit events are never evicted to make room for
telemetry.

**Rationale.** A bounded buffer is honest; silently dropping from it is not. If an
autonomous dose disappears from history, the plant's record is wrong in the one
direction that matters - the operator and the budget both under-count water that
was actually delivered. Making the gap first-class keeps the ledger truthful even
when it is incomplete.

**Enforcing components.** Node (tiered ring, gap markers); Hub (`history_gaps`
table, API exposure, UI rendering).

**Persisted state required.** Node: ring with tier tags and eviction counters.
Hub: `history_gaps` ([ADR-004](../adr/004-sqlite-hub-persistence-model.md)).

**Failure scenarios covered.** Very long isolation; high-rate telemetry filling
the ring; an audit-event storm (repeated refusals); reboot with a partially full
ring; overflow during replay.

**Planned tests.**

- `safety_020_telemetry_never_evicts_audit` and
  `safety_020_overflow_emits_gap_marker` - **green since M2**
  (`node-simulator`): audit survives ten times the telemetry capacity, and the
  gap carries its range, count, and tier. The Hub and UI halves remain M6/M12.
- `safety_020_telemetry_never_evicts_audit` (property): fill with mixed events;
  assert audit-tier survival.
- `safety_020_overflow_emits_gap_marker` (unit): assert range and count.
- `safety_020_gap_reaches_hub_and_api` (integration).
- SCEN-104.

**Becomes enforced.** M9 (Node); M6 (simulator model); surfaced in M12.

---

## SAFETY-021 - Expected sleep is bounded and never masks an unexpected absence

**Statement.** A Node is reported as `sleeping` only while it is inside a wake
window the **Hub** computed from its own clock, and only after the Node
announced the sleep. A Node that is overdue past `overdue_at`, or that vanished
without an announcement, is reported as `isolated`. No configuration, and no
field of any Node-supplied message, can extend a wake window indefinitely or
convert an unannounced absence into an expected one.

**Rationale.** A battery Node is quiet almost all the time, so "quiet" stops
being evidence of anything ([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md)
§1). Without a bound, `sleeping` becomes the state a flat battery, a failed wake
timer, a crashed Node, and a stolen node all sit in for ever, and the operator
loses the one indication that something has died. The invariant is what makes the
new state safe to add: it can only ever *defer* the offline indication, never
suppress it.

The direction of the two derivations is load-bearing. The window is computed by
the Hub, so a Node with a wrong clock cannot make itself look punctual - the
same reason SAFETY-005 uses `received_at`. And an unrecognised `reason` on an
offline status resolves to `connection_lost`, so uncertainty produces *absent*,
never *asleep* (SAFETY-012).

**Enforcing components.** Hub (`node` liveness derivation and the liveness
timer). The Node's announcement and its `expected_wake_ms` are advisory inputs
and are never authoritative.

**Persisted state required.** Hub: `power_mode`, `wake_interval_seconds`,
`expected_wake_at`, `missed_wake_count` on `nodes`. Derived per read, in the
same way and for the same reason as `stale` (PRD 040 state model).

**Failure scenarios covered.** A battery Node that stops waking; a Node that
announces sleep and is then unplugged; a Node whose announced
`expected_wake_ms` is years in the future; a Node that announces sleep with an
unrecognised reason; a Node that misses one wake and returns on the next.

**The reported state is derived, not read back.** `connectivity_mode` is stored,
because the liveness timer needs somewhere to record the transition it makes, the
event it emits, and the counter it increments. What is *reported* re-checks
`overdue_at` against the Hub clock on every read. The distinction is the
invariant's whole margin of safety: a stored state needs a writer, and a writer
that dies leaves a Node permanently asleep - which is exactly the failure the
invariant exists to prevent, reintroduced by the mechanism meant to enforce it.
So the timer is what makes the transition durable and observable, and the
derivation is what makes it true in the meantime.

**An unrecognised stored mode is absent, not reachable.** The derivation parses
`connectivity_mode` into a closed `StoredMode` before deciding anything, so the
decision itself is an exhaustive match with no catch-all arm and a mode added to
the schema fails to compile until someone chooses what it means for watering.
The one unavoidable wildcard - a `match` on `&str` can never be exhaustive -
lives in the parse and produces a *named* `Unrecognised` variant rather than a
meaning. That wildcard previously lived in the decision and answered
`Reconciling`, which is a **reachable** state: an operator would have read
"reachable, already sorting itself out" for a row nothing could explain.
Nothing writes such a value today, and that is a claim about code that can
change. `the_only_catch_all_arm_produces_the_unrecognised_variant` is the
sibling of the domain's `no_catch_all_arm_on_a_safety_match`, which reads
`irrigation/gate.rs` and does not reach this crate.

**Tests.**

- `safety_021_overdue_sleeper_becomes_isolated` (unit,
  `rhizo-hub::node::connectivity`): a Node past `overdue_at` derives
  `isolated`, not `sleeping`, and carries no `expected_wake_at`.
- `safety_021_an_incomplete_sleep_window_is_never_reachable` (unit): a
  `sleeping` row missing either half of its window derives `isolated`, never a
  reachable state (SAFETY-012).
- `safety_021_node_wake_time_is_advisory` (unit,
  `rhizo-hub::node::status`): an announced `expected_wake_ms` of
  `u64::MAX` does not extend the Hub-computed window.
- `safety_021_unannounced_absence_is_never_sleeping` (unit): an LWT with
  `connection_lost`, an offline status with an unrecognised `reason`, a sleep
  claim without a battery declaration, and a sleep claim with an out-of-range
  interval all derive `isolated`.
- `safety_021_sleep_window_detected_by_timer` (`rhizo-hub::node::health`):
  the liveness timer transitions an overdue sleeper with no inbound message, per
  F-040-09.
- `safety_021_an_overdue_sleeper_reports_isolated_with_no_expected_wake` and
  `safety_021_an_overdue_sleeper_is_isolated_after_a_restart_with_no_timer`: the
  REST projection is `isolated` across a process restart with the timer never
  run.
- `safety_021_a_retained_sleep_redelivered_after_a_broker_restart_extends_nothing`
  (integration, live Mosquitto): a retained announcement replayed on re-subscribe
  moves neither the window nor `last_seen_at`.
- SCEN-111, SCEN-112.

**Becomes enforced.** M4 - the Hub derivation and the liveness timer landed in
the dated 2026-08-28 post-M4 battery-compatibility correction and its 2026-08-28
post-M4 review, not in M5. Re-verified in M8 against a sleeping simulator (which
M5-021 still owes) and in M12's presentation.

---

## SAFETY-022 - A learned estimate may narrow a watering decision, never widen one

**Statement.** No value produced by a per-plant adaptive model may increase a
dose above the plant's configured `AutomationPolicy::dose_ml`, add to a rolling
budget, shorten a cooldown, relax a staleness threshold, satisfy a required
measurement, clear or defer a lockout, or reach a Node's `OfflinePolicy`. Its
only permitted effects are to propose a **smaller** dose inside
`[min_effective_ml, dose_ml]`, to supply advisory timing, and to populate
explanations. The clamp that enforces the bound is applied in exactly one place,
**before** the safety gate runs.

**Rationale.** An inference is not an observation, and the difference is the
whole reason this invariant exists. Every other safety input in the system is
something a sensor measured or a person authored; a learned coefficient is
something the system concluded, and a system permitted to act on its own
conclusions without a ceiling can be wrong in an unbounded direction. Bounding
it to "less than the operator asked for" makes the worst realistic failure
under-watering - visible, recoverable, and already surfaced - rather than a
flooded floor.

It is also what keeps the existing invariants meaningful. `safety_gate`,
`budget::dose_fits`, the cooldown, the cycle dose limit, and the firmware
ceiling all run on the clamped value and cannot tell where it came from, so
adding a model does not add a second path through any of them
([ADR-019](../adr/019-per-plant-adaptive-water-model.md) §5).

**Enforcing components.** Hub domain (`rhizo_domain::hydration::clamp_proposal`)
and the control loop that is its only caller. The Node is not involved: no
learned value crosses the wire, and an isolated Node keeps evaluating the
statically provisioned policy ADR-015 requires.

**Persisted state required.** Hub: `plants.adaptive_mode`,
`plant_hydration_model`, and `plant_adaptive_decisions` recording the proposal,
the clamped value, and which was applied. Nothing on the Node.

**Failure scenarios covered.** A model that proposes more than the configured
dose; a model that proposes a dose crossing the rolling 24-hour cap; a corrupt
or undecodable model row; a model that is confident about a plant whose probe
has drifted; a cold-start plant in `adaptive` mode; an epoch reset that would
otherwise let superseded observations back into an estimate.

**The clamp precedes the gate, and that ordering is the invariant.** A clamp
applied after the gate would leave a window in which an unclamped volume existed
inside the decision path, and a gate taught to recognise adaptive doses would be
a gate with two paths through it. One clamp, before everything, is what makes
"the model cannot widen anything" checkable by reading a single function.

**Planned tests.**

- `safety_022_adaptive_dose_never_exceeds_the_static_dose` (unit,
  `rhizo-domain::hydration`): a proposal above `dose_ml` clamps to it, for every
  generated policy and history.
- `safety_022_adaptive_dose_cannot_cross_the_rolling_cap` (unit,
  `rhizo-domain::irrigation`): a clamped dose is offered to the unchanged
  `budget::dose_fits`, and the 24-hour total never exceeds `max_daily_ml`.
- `safety_022_adaptive_dose_cannot_shorten_a_cooldown` (unit): no model value
  reaches `cooldown_until`.
- `safety_022_a_model_cannot_clear_a_lockout` (unit): an active lockout is
  unaffected by any model state, including a reset epoch.
- `safety_022_a_missing_or_corrupt_model_falls_back_to_the_static_policy`
  (`rhizo-hub::hydration`): an undecodable model row produces today's
  decision and one warning.
- Property: for arbitrary observation histories, the issued volume is finite and
  `<= automation.dose_ml`.
- Scenarios registered by M15-014.

**Becomes enforced.** M15 - specifically M15-012, the only issue in that
milestone permitted to change a volume that reaches a pump. Until then the model
is inference only, and every mode below `adaptive` is inert by construction.

---

## SAFETY-023 - An unknown delivery outcome is never credited as zero

**Statement.** An actuation whose outcome cannot be established credits the full
`effective_ml` to the plant's rolling 24-hour budget, records
`OutcomeUnknown` with a typed reason, and holds the plant under the existing
reconciliation rules. No timeout, restart, reconnection, replay, TTL expiry, or
reconciliation failure may resolve an unknown outcome to zero delivery, to
`NoFlow`, or to any other measured condition.

**Rationale.** The tidiest possible state machine is also the most dangerous one
here. From the Hub, a dose whose result never arrived is indistinguishable from
a dose that never happened - and resolving it to "nothing was delivered" makes
every diagram simpler while freeing the entire budget of a plant that may have
just received a full dose and then lost power. The Node kept pumping under its
own limits; the Hub simply stopped hearing about it.

`NoFlow` is the specific confusion worth naming. It is a **measured** condition:
it requires a working witness that observed nothing move. A silent Node is not
a witness, and treating silence as a measurement is how an uncertainty becomes a
false certainty in the permissive direction.

**Enforcing components.** Hub (`control::reconcile`, `repo::delivery`,
`budget::credited_ml`). The Node's contribution is the in-flight NVS record
that lets it report `interrupted` on the next boot - evidence that narrows the
unknown, never evidence that erases it.

**Persisted state required.** Hub: `watering_deliveries.outcome`,
`unknown_reason`, `reconciliation`, and `credited_ml`, written in the same
transaction as the result's other effects. The charge is **stored**, not
recomputed on read, so a later change to the rules cannot rewrite history.

**Failure scenarios covered.** A Node that loses power mid-dose; a network
partition during actuation; a Hub restart between actuation and result; a
result lost before the Hub commits; a command whose TTL expires with no result;
a Node replay whose buffer contains no result for the `command_id`; a witness
whose baseline is lost across a reboot.

**Conservative is not the same as accurate, and that is accepted.** Charging the
full `effective_ml` for a dose that may have delivered nothing wastes budget, and
that waste is the price of the invariant. PRD 160 §Open questions 6 records the
case for trusting a *verified* zero as needing its own ADR - it is exactly the
kind of loosening that should not arrive as a refinement.

**Planned tests.**

- `safety_023_unknown_outcome_is_never_credited_as_zero` (unit,
  `rhizo-domain::delivery`): every `UnknownReason` charges the full
  `effective_ml`.
- `safety_023_a_missing_result_never_becomes_a_zero_delivery`
  (`rhizo-hub::delivery`): TTL expiry with no result records
  `OutcomeUnknown`, never `NoFlow`.
- `safety_023_reconciliation_failure_keeps_the_conservative_charge`: an
  unresolvable replay keeps the charge and the hold.
- Property: any ordering and duplication of results for one `command_id` yields
  one attempt row and one charge.
- Scenarios registered by M16-016.

**Becomes enforced.** M16 - M16-010 for the reconciliation semantics and M16-011
for the accounting.

---

## SAFETY-024 - Water movement no command authorised is a fault, not an observation

**Statement.** Flow observed with no authorised actuation in progress, or flow
that continues beyond the settle window after an actuator has been commanded off,
is a high-severity fault. The Node asserts the actuator-off path immediately,
latches the actuator, and refuses further commands; the Hub sets an
explicit-clear lockout on **every** plant bound to that actuator. Neither half
auto-clears.

**Rationale.** The system has no other representation for this. A siphon through
a tube left below the reservoir waterline, a valve stuck open, or a pump driven
by a shorted MOSFET moves water through the *intended* path with no command in
flight - and asserts no leak sensor, because the tray stays dry until the pot
overflows. By then several litres have moved.

**It is not SAFETY-003.** A leak is water where it should not be, detected in the
tray, and it already blocks every mode. Unexpected flow is water going exactly
where the system intended, at a time nothing authorised. Conflating them would
mean the siphon is only caught once it has already flooded something, which is
the failure this invariant exists to catch earlier.

**Enforcing components.** Node firmware, because the response must be immediate
and cannot wait for a round trip - it extends the layer M11-002's independent run
guard and M11-003's latched fault already occupy. The Hub owns the lockout, the
audit record, and the recovery.

**Persisted state required.** Node: the latched actuator fault, surviving until
reboot. Hub: the lockout with its explicit-clear lifecycle,
`actuator_health.state`, and the `flow.unexpected` event - buffered through the
Node event ring so an isolated Node's fault survives the isolation and
replays.

**Failure scenarios covered.** A siphon started by a tube below the waterline; a
solenoid or check valve stuck open; a welded relay or shorted driver; a pump that
continues after de-energising; a witness reporting depletion while the Node is
idle; cumulative flow beyond any plausible bound.

**Locking every bound plant is deliberate.** Unauthorised water movement is a
property of the hydraulic path, not of one plant's schedule, and the plant being
flooded is not necessarily the one whose command was in flight. This is the one
place the milestone widens a blast radius, and it is the correct direction.

**Detection is bounded by the sampling cadence, and that is stated rather than
implied.** The idle detector runs on the telemetry cadence so a battery node can
still sleep, which means an unauthorised flow on a sleeping Node is detected at
the next wake. That is far earlier than an empty reservoir and far later than
continuous vigilance; the power budget does not fund the latter and the invariant
does not claim it.

**Planned tests.**

- `safety_024_continued_flow_after_stop_latches_and_locks_out` (firmware and
  simulator): flow past `FLOW_SETTLE_MS` asserts actuator-off and latches.
- `safety_024_flow_with_no_authorised_actuation_locks_every_bound_plant`
  (`rhizo-hub`): every plant bound to the actuator is locked, not only the
  last one watered.
- `safety_024_unexpected_flow_does_not_auto_clear`: a reboot alone does not
  clear the Hub lockout, and clearing the Hub record does not clear the
  Node's latched fault.
- A leak and an unexpected flow are distinguishable in the record, and each fires
  on its own signal.
- HIL-8's unexpected-flow cases (M16-015), run with the outlet in a measuring
  cup.

**Becomes enforced.** M16 - M16-008 for the Node half, M16-011 for the Hub
half, re-verified physically in M16-015.

---

## How invariants are kept honest

1. Every invariant above names at least one test, and no milestone is complete
   until the tests for the invariants it claims to enforce exist and pass. M6
   and M7 met that bar on 2026-08-31; M9, M11, M15, and M16 have not yet been
   asked to.
2. `rhizo-docscheck` verifies that every `SAFETY-NNN` referenced anywhere in
   `docs/` exists in this file, and that this file's summary table has no
   invariant lacking a "Planned tests" section.
3. When an invariant moves to `ENFORCED`, the status column here and the
   milestone exit criteria in [ROADMAP.md](../../ROADMAP.md) are updated in the
   same change as the test.

October 16-17 M9 evidence: real ESP32-C3 with compile-time virtual actuator
verified single logical execution across USB power loss, full durable ledger
without eviction, and result retries terminating on real Hub ACK. See
[M9 report](../reports/M9.md) for the measured scope. Physical GPIO/pump safety
is still unverified; this does not promote SAFETY-001 or SAFETY-011 to a fully
hardware-verified invariant.
