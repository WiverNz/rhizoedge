# Modularity refactoring - implementation progress

Tracks the backlog of the [modularity and change locality audit](modularity-and-change-locality-audit.md)
(section 19). A later session resumes from here without repeating the audit: read the audit's
entry for the next open item, verify it against the current code, implement, test, then update
this file.

- **Started** 2026-12-27, on `main` at `9f2e2a0` (audit baseline `e189904` plus Power
  Management, LED support and battery fuel gauge work, all committed).
- **Rules** No commits by the agent; the owner commits. MQTT v1 stays compatible, persisted
  data stays readable, safety boundaries stay in reviewed code.

## Status

| ID | Priority | State | Summary |
| --- | --- | --- | --- |
| MOD-01 | P0 | Done | Explicit, exhaustive control role per measurement kind |
| MOD-02 | P0 | Done | Resolved driver key in every driver-specific plan check |
| MOD-03 | P1 | Done | Atomic scale calibration and tare invalidation |
| MOD-04 | P1 | Done | Configuration loss and concurrency test matrix |
| MOD-05 | P1 | Done | Measurement metadata and generic UI |
| MOD-06 | P1 | Partly | Data-driven accessories and energy presets |
| MOD-07 | P1 | Done | Board and model registry parity |
| MOD-08 | P1 | Open | Local routes and proxy coverage |
| MOD-09 | P1 | Open | Feature messages and scoped CSS |
| MOD-10 | P1 | Open | Pilot one reusable peripheral family |
| MOD-11 | P1 | Open | Configuration service |
| MOD-12 | P1 | Open | Simulator behavior separated from registration |
| MOD-13 | P1 | Open | Typed hardware services and domain math |
| MOD-14 | P1 | Open | Schema evolution and write ownership decision |
| MOD-15 | P1 | Open | Feature-owned UI pages |
| MOD-16 | P1 | Open | Local alert rules and shared messages |
| MOD-17 | P2 | Open | Provider registry |
| MOD-18 | P2 | Open | Board tooling, scenarios, documentation, metrics |

## MOD-01 - Explicit measurement eligibility

Verified: at `9f2e2a0` `scale_raw`, `scale_spread` and `scale_event` passed
`control_eligible()`, so a `control` binding and an offline policy on them were admitted.

- `crates/mqtt-contract/src/payload/telemetry.rs`: new `ControlRole` (`Advisory`, `Control`,
  `SafetyInput`) and `MeasurementKind::control_role()`, an exhaustive match without a wildcard,
  so a new kind does not compile until classified. `control_eligible()` = role `Control` and
  scalar. Scale diagnostics are `Advisory`; every other kind keeps its previous eligibility.
- `crates/hub/src/plant/mod.rs`: `Loaded::control()` ignores a stored control binding whose
  kind is not eligible, so a plant with a previously admitted invalid binding has no control
  reading and fails closed; the binding stays listed for the owner to remove. The Node's own
  `offline_gate` already refuses an invalid policy (`PolicyInvalid`).
- Tests: a table of all 34 wire names with independently written roles; scale diagnostics stay
  valid, non-advisory telemetry; offline policy refuses them (`policy.rs`); Domain binding
  refuses them as control and accepts them as advisory, `pot_weight` still control
  (`binding.rs`); Hub stored-binding tests (`plant::control_binding_tests`).
- `docs/protocol/mqtt-v1.md`: section 5.11 row and a changelog entry (no wire change).

## MOD-02 - Canonical model identity

Verified: `excitation()` matched `w.model == "nau7802"`, so an owner model linked to the
NAU7802 driver skipped the excitation checks while resource checks used the resolved key.
`gauge_issues()` and `pair()` had the same raw comparison. A mutation check (old filter
restored) makes the new test fail.

- `crates/hub/src/api/components.rs`: one `key()` helper and `keys_of()` resolver; excitation,
  gauge checks, `pair()` (diff and out-of-service marks), `placements` and `send` use resolved
  keys. The owner-facing `model` stays in the plan, changes and history. The plan view gains
  `drivers` (Component id to driver key).
- `ui/rhizo-ui/src/owner.rs`: the Component form chooses driver-specific fields (scale,
  channel, Modbus, switch, contact) by `drivers`, falling back to the model.
- Test `an_owner_model_linked_to_the_nau7802_is_checked_like_it`: built-in, linked and both
  mixed orders give identical excitation and chip-count outcomes; an unknown model is refused.
  Refusal before publication is the existing `send()` path (`plan_invalid` on any error issue).

## MOD-03 - Atomic scale calibration

Verified: `api/scales.rs` `accept` wrote the factor, then cleared the tare with the result
discarded, then recorded `scale.calibrated` with the result discarded.

- `crates/hub/src/scale.rs`: `accept_calibration()` reads the current unit and its draft inside
  one transaction, accepts only a row still in `draft` (so a repeat finds nothing), clears the
  tare and records the observer fact in the same transaction. The fact is the durable local
  record; its key `scale-cal:<id>` makes the insert idempotent. Delivery stays with the
  observer, outside the transaction. `api/scales.rs` `accept` maps its errors.
- `crates/hub/src/notify.rs`: `record()` takes any SQLite executor, so a producer can record its
  fact in its own transaction. Existing callers pass the pool unchanged.
- The transaction lives in the Hub, not Storage: the fact insert is Hub observer logic, and
  write ownership is MOD-14's decision. Move it when MOD-14 decides.
- Tests (`api/scales_tests.rs`): a trigger makes the tare write fail; the response is 5xx and
  factor, tare and fact are unchanged; the same draft is then accepted once; a repeat answers
  409 with one fact; a series of a replaced unit is not accepted.

## MOD-04 - Configuration matrix

Tests only, no behaviour change. `crates/hub/src/control/config_matrix_tests.rs` (module
`control::config::matrix`) and `firmware/node-app/src/config.rs`
(`only_the_final_retained_message_counts_for_a_sleeping_node`). A test whose name ends in
`_today` pins a confirmed defect; MOD-11 must change its assertion deliberately.

| Case | Current behaviour | Verdict |
| --- | --- | --- |
| Peripherals change, then interval change; sleeping Node reads the last retained only | Last retained has `peripherals: None`; the change never reaches it | Defect |
| A setter reserves a version, another publishes first | Both publish the same version; the Node ignores the second | Defect |
| Broker refuses the publish | Nothing published or stored; retry reuses the version | Safe |
| Database fails after publish | Retained version N sent, Hub still records N-1, next change is N again | Defect |
| Power change with warmup and awake budget, then interval change | Mode and wake kept (from the reported state), warmup and budget dropped | Defect |
| Battery mode set, interval changed before the Node reports battery | No power block sent; the Node reads always-on | Defect |
| Lost retained state, `republish_all` | Stored version, pump off, no peripherals, no warmup or budget | Safe for the pump; loses settings |
| Applied version ahead of the Hub database | Outranked (applied + 1) | Safe |
| Contract refuses the change | Nothing published, version not stored | Safe |
| Different Nodes | Independent version sequences | Safe |
| Node: non-newer message delivered late | Ignored | Safe |
| Node: absent `peripherals` | Remote setup unchanged | Safe |
| Node: absent `power`, warmup, budget | Always-on and defaults | Explains the power defects |

Root cause shared by every defect: each partial setter rebuilds a whole retained message from
the reported row (`stored()` / `pump_off_config()`) instead of from a durable desired state, and
reserves the version outside a transaction. That is MOD-11's scope. Pump permission is never
restored by any path (all setters and recovery send `enabled: false`).

## MOD-05 - Measurement metadata

Verified: the UI's `KNOWN_KINDS` had 13 of 34 kinds, so `ppfd`, rain, scale, PD and fuel gauge
kinds showed as unknown in the generic Measurements panel.

- `crates/mqtt-contract/src/payload/telemetry.rs`: `pub static KNOWN_KINDS` lists every
  recognised kind once; decoding looks wire names up there (the separate string match is
  gone). The independent role table test checks the table holds each kind exactly once.
- `crates/hub/src/api/nodes.rs`: the registry (`GET /api/v1/nodes`, already polled by the
  dashboard and already exposed by Caddy) gains `measurement_kinds`: kind, unit, class, role.
  No new route.
- `ui/rhizo-ui/src/measurements.rs`, `dashboard.rs`: `is_known(kind, hub_list)`; the 13-entry
  list is gone. An older Hub without the field falls back to the charted `QUANTITIES`.
  `model.rs::QUANTITIES` stays: it is chart presentation, a deliberate subset.
- `docs/protocol/mqtt-v1.md` §5.1: added `rainfall_total`, `rain_tips`, `rain_gauge_uptime`,
  `scale_raw`, `scale_spread`, `scale_event` and their rules.
- Tests: contract table test, `nodes::kind_tests`, UI `the_hub_list_decides_which_kinds_are_known`.

## MOD-06 - Accessories and energy presets

- Load cells: the plan view (`GET .../components/plan`) serves `load_cells` from
  `scale::LOAD_CELLS`; `owner.rs` filters them by the Component's resolved driver, so the
  hardcoded three-entry array is gone and setup and calibration offer one list. Test
  `load_cells_match_the_catalog_in_both_directions` pins the catalog's `load_cell` parameter
  choices and part entries to the table.
- Energy: the calculator in `energy_view.rs` reads `/energy/profiles` (already served from
  `rhizo_domain::energy::PROFILES`); `PRESETS` is gone.
- Open: the `node_power.profile` SQL CHECK still repeats the profile ids, and a profile is a
  Rust enum variant, so a new preset is not data-only. Test
  `profile_parity::the_schema_admits_exactly_the_domain_profiles` makes drift fail. Dropping or
  replacing the CHECK is a schema change for MOD-14. The "test-only accessory" demonstration is
  not done: adding a load cell is now one `LOAD_CELLS` row plus its catalog entry and labels.

## MOD-07 - Registry parity

- `crates/board-resources/src/models.rs`: `ModelSpec.remote` is now `Remote` (`Local`,
  `Peripherals`, `Hardware`, `Gauge`, `RemovalOnly`) instead of a Boolean.
- `crates/hub/src/api/components.rs`: `REMOTE` and `REMOTE_HARDWARE` are gone; `changes()`
  decides `node_config` / `firmware_update` / `usb` from the class and the Node's features.
  `remote_models` in the plan view is derived. Behaviour is unchanged (same matrix).
- Tests: independent class per model and unique keys, gauge class equals the gauge table
  (Board Resources); catalog and model table agree in both directions
  (`the_catalog_and_the_model_table_agree`); the firmware board test enumerates `boards::ALL`
  with independently written camera expectations and fails for a board without one.
- The legacy monitoring-only rule was already covered
  (`only_monitoring_peripherals_go_to_an_older_node`).

## Verification log

| Date | Scope | Command | Result |
| --- | --- | --- | --- |
| 2026-12-27 | MOD-01, MOD-02 | `python scripts/check.py quick` | 6 ok (nextest, node-app, Trunk, UI tests, fmt, docscheck) |
| 2026-12-27 | MOD-03 | `cargo nextest run -p rhizo-hub scales` | 6 passed |
| 2026-12-27 | MOD-04 | `cargo nextest run -p rhizo-hub matrix`, node-app `cargo test --lib` | 10 passed, 1 passed |
| 2026-12-27 | MOD-01 to MOD-05 | `python scripts/check.py standard` | 13 ok (clippy, nextest, doc tests, node-app incl. `no_std`, ESP32-C3 and RP2350 images, Trunk) |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/check.py standard` | 13 ok |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/bench-deploy.py deploy` and `check` | hub, cloud-api, dashboard, wiring-sync `ok`; live `/api/v1/nodes` lists 34 kinds; plan view serves `drivers` and `load_cells`; Measurements panel renders |
| 2026-12-27 | MOD-06, MOD-07 | `cargo nextest run -p rhizo-hub`, `-p rhizo-board-resources`, node-app `--test board_resources`, UI wasm check | 572, 21, 6 passed; wasm check clean |

## Next

MOD-08: extract one route family from `crates/hub/src/api/server.rs` into its feature module
(the observer router is the precedent) and add a parity test between Hub routes and the
dashboard allowlist in `ui/rhizo-ui/Caddyfile`.
