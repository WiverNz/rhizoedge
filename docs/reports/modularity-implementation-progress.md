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
| MOD-08 | P1 | Done | Local routes and proxy coverage |
| MOD-09 | P1 | Done | Feature messages and scoped CSS |
| MOD-10 | P1 | Partly | Pilot one reusable peripheral family |
| MOD-11 | P1 | Done | Configuration service |
| MOD-12 | P1 | Done | Simulator behavior separated from registration |
| MOD-13 | P1 | Done | Typed hardware services and domain math |
| MOD-14 | P1 | Done | Schema evolution and write ownership decision |
| MOD-15 | P1 | Done | Feature-owned UI pages |
| MOD-16 | P1 | Partly | Local alert rules and shared messages |
| MOD-17 | P2 | Partly | Provider registry |
| MOD-18 | P2 | Partly | Board tooling, scenarios, documentation, metrics |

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
| Peripherals change, then interval change; sleeping Node reads the last retained only | Last retained has `peripherals: None`; the change never reaches it | Defect, fixed in MOD-11 |
| A setter reserves a version, another publishes first | Both publish the same version; the Node ignores the second | Defect, fixed in MOD-11 |
| Broker refuses the publish | Nothing published or stored; retry reuses the version | Safe |
| Database fails after publish | Retained version N sent, Hub still records N-1, next change is N again | Defect, fixed in MOD-11 |
| Power change with warmup and awake budget, then interval change | Mode and wake kept (from the reported state), warmup and budget dropped | Defect, fixed in MOD-11 |
| Battery mode set, interval changed before the Node reports battery | No power block sent; the Node reads always-on | Defect, fixed in MOD-11 |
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

## MOD-08 - Routes and proxy coverage

- `crates/hub/src/api/scales.rs`: `routes()` owns the nine scale routes; `server.rs` merges it
  before the shared layers (origin guard, change log, 64 KiB body limit, metrics, CORS,
  timeout), as the observer router already did. Other families can follow the same pattern
  one at a time; `server.rs` still holds the rest.
- `scripts/dashboard_exposure.py`: reads every `.route("...")` of the Hub's non-test source
  (test-only modules skipped) and the imported matchers of `ui/rhizo-ui/Caddyfile`, and says
  whether Caddy forwards a method and path. `python scripts/dashboard_exposure.py` lists them.
- `scripts/test_dashboard_exposure.py`: `EXPOSED` is the reviewed matrix, one row per Hub
  route (164) with a sample path and the methods Caddy forwards (empty is internal). A new
  route, a removed route, or a matcher that widens or narrows exposure fails. Internal routes
  (metrics, health, audit, ingest, offline policy, quarantine) are checked for every method.
  The baseline is the exposure at `9f2e2a0`; it was the same before and after the scale move.
- `scripts/check.py`: runs that test whenever the Caddyfile or `crates/hub/src/` changes.
- Rust test `merged_feature_routes_keep_the_shared_layers`: a foreign-origin write to a moved
  route is 403, an oversize body 413, a read 200.
- Note: Caddy forwards some methods the Hub does not serve (for example `PUT /api/v1/cameras`);
  the Hub answers 405, so that is not exposure. The UI's request paths were compared by hand
  with the matrix and all fall under forwarded routes.

## MOD-09 - Feature messages and scoped CSS

Pilot: energy (220 keys, prefix `en_`, and the last section of `style.css`).

- Messages: `ui/rhizo-ui/src/locales/features/energy.json` holds each key once with all four
  languages side by side; the keys left the four language files. `build.rs` merges the
  language files and every feature file into `OUT_DIR/locales/<code>.json`, which `i18n.rs`
  and the `plant.rs` tests embed. The build refuses a key two files define, a feature key
  without all four languages, a placeholder count that differs from English, and a key
  repeated within one source file (the check moved from the `i18n.rs` test to the build).
  Verified: the four merged catalogs equal the four files at `HEAD` (3066 keys each), and the
  duplicate and missing-language refusals fire. A new feature adds one file; no list changes.
- Browser tests read texts through `ui/rhizo-ui/tests/catalog.py`, the same merge.
- CSS: `ui/rhizo-ui/styles/energy.css` is loaded by `index.html` right after `style.css`, so
  the cascade order is unchanged. Trunk, the dashboard Dockerfile, its dockerignore and
  `bench-deploy.py` know the folder. A new page style adds a file and one `<link>` line.
- Step 2 (2026-12-28): six more features, one file each in `src/locales/features/`:
  `firmware` (`fw_`, 113 keys), `scales` (`sc_`, 94), `battery` (`bt_`, 70), `rain`
  (`rain_`, 54), `cameras` (`cam_`, 54), `lights` (`led_`, 32). The merged catalogs again
  equal the four files at `HEAD` plus `energy.json` (3066 keys each); `check.py standard`
  12 ok.
- Still in the language files: shared words and prefixes used across pages (`pl_`, `o_`,
  `h_`, `notice_`, `g_`, `c_`, `a_` and smaller ones). Moving those needs a decision per key
  about which page owns it; the Hub's rule test reads `notice_` from the language files.
  Narrow-screen rendering was not re-checked beyond the unchanged cascade.

## MOD-10 - Pilot peripheral family

Pilot: SHT45 (fixed address, no state between readings).

- Baseline first: `env::tests::sht45_through_env_sensors_keeps_its_behaviour` was written and
  passed on the old code (one 0xFD write to 0x44, two samples with units, declared
  capability, fault with null value on a dead bus), and passes unchanged after the move.
- `firmware/node-app/src/drivers/sht4x.rs`: the driver, its datasheet notes and tests
  (CRC example, conversion, clamping, CRC failure, one command then one read).
  `env::sht45` remains a re-export, so `resources.rs` callers and
  `tests/board_resources.rs` are unchanged.
- `firmware/node-app/src/drivers/mod.rs`: `FIXED_I2C`, a static table of `FixedI2c` rows
  (model, address, sensor id, point, kinds, enable rule, read function). `EnvSensors::new`
  declares, `EnvSensors::sample` reads, and `resources::wanted` claims the address from the
  row; the three SHT45 branches are gone. Tests: rows agree with the shared model table
  against datasheet addresses written in the test; a test-only SHT40 row reads through the
  same driver with no new kind or loop change.
- Not hardware-verified: host fake-bus tests and both firmware images only; nothing flashed.
- Step 2 (2026-12-28): VEML7700 and HUSB238 moved to `drivers/veml7700.rs` and
  `drivers/husb238.rs` and became rows. `FixedI2c.read` now gets the slot's `configured`
  flag (the loop already clears it after a failed read), which covers the VEML7700's
  configure-once step. Rows also carry `set`, `remote` and the console `usage`, and
  `monitoring()` takes the `config.peripherals` class from the shared model table. The rows
  now drive the two remote merges (`Peripherals::merged_remote` in `env.rs`, `remote::next`),
  `needs_i2c`, the `provision <model> on|off` parser and the resource claims; their own
  branches in those places are gone. Baseline
  `veml7700_and_husb238_through_env_sensors_keep_their_behaviour` (configured once and again
  after a failure, saturation suspect at full scale, PD contract, plain Type-C suspect,
  faults with null) passed before and after. Declaration order changed: the rows are
  declared together, so `usb-pd-0` now comes before `par-*` and `power-*` in capabilities;
  nothing reads that order.
- Open: INA260 (several instances, a configure step and an identity check) and SEN0641
  (Modbus) keep their own branches; the console printout in `provision.rs` still lists the
  fields by name. Build-time catalog projection was not attempted: the row is reviewed
  code checked against the model table, not generated.

## MOD-11 - Configuration composition (first step)

No schema change, no wire change.

- `crates/hub/src/control/config.rs`: `partial()` is the one path of `set_power`,
  `set_profile`, `set_interval` and `set_peripherals` (base from storage with the pump off,
  apply the change, contract validation, publish). Behaviour of each setter is unchanged.
- `Commander::config_lock(node)` (`control/command.rs`): one async lock per Node, held from
  reserving a version to publishing it, by `partial()`, `stop_pump()`, the full `PUT`
  (`api/node_config.rs`) and `republish_all()` (which now re-reads each Node under its lock,
  so it cannot republish an older version over a newer one). Held for one database read and
  one publish, so a stop waits at most for one other publish; every partial path still sends
  `pump.enabled: false`.
- Test `concurrent_updates_to_one_node_get_distinct_versions` (four concurrent changes, a
  stop among them): versions 8-11, published in order. Mutation check: without the lock all
  four reserved version 8.

## MOD-11 - Durable desired configuration (second step)

Owner's go-ahead on 2026-12-27 for the schema change under the prototype rule.

- `migrations/hub/0001_initial.sql`: `nodes.desired_config_json` (the whole configuration
  the Hub last committed, JSON object CHECK) and `nodes.peripherals_sent_version` (the
  version that introduced the current peripherals block). `crates/storage/src/migrate.rs`
  column assertion updated.
- `crates/hub/src/control/config.rs`:
  - `publish()` stores version, interval, configuration and peripherals version **before**
    publishing; a failed publish restores the previous values (if that also fails the
    version only stays reserved, a gap of one). A database failure therefore stops a change
    before anything is sent.
  - `base_config()` is what every partial change, the stop and `republish_all()` start from:
    the stored configuration at the new version, pump block always the disabled one of
    `pump_off_config()`; the peripherals block only while
    `peripherals_sent_version > applied_config_version`. Without a stored configuration it
    falls back to the old reconstruction from the reported row.
  - `set_peripherals()` merges a still-pending block with the new one (`merged()`).
- Tests (`control::config::matrix`): each `_today` test replaced by the fixed behaviour
  under a name that says so; new `pending_peripherals_changes_are_merged` and
  `a_stored_pump_permission_is_never_carried_forward` (a stored enabled pump never reaches a
  partial change, a stop or a republication; other settings do).
- Bench database: backup `hub.sqlite.20261227T220627Z.bak` in the `rhizo-edge_hub-data`
  volume; rehearsal on a copy (`nodes` rebuilt, +2 columns, 163,440 rows unchanged in 95
  tables), copy removed; then Hub stopped, `addobjects.py` applied (rows unchanged),
  `bench-deploy.py deploy`: hub healthy, no migration error, `/api/v1/nodes` 200. Both Nodes
  have `desired_config_json` NULL until their next configuration change, so until then the
  fallback applies.
- Not covered: a Node configured over USB after it applied a Hub block keeps its own setup
  (the block is no longer repeated), which is the intended rule; there is no test of a USB
  change racing a pending block, because the Node's own `IgnoredNotNewer` decides that.

## MOD-12 - Simulator registration

Family: the monitoring groups a peripherals block switches.

- Verified: `node.rs` applied a block in `apply_peripherals` and previewed it in
  `clone_for_check` with two copies of the group list; the preview skipped the PAR address
  and the display, so a PAR readdress during a dose was not refused (the firmware's
  `remote::next` refuses any hardware change during an open dose). The group-to-model list of
  the resource check and the simulated I2C addresses were two more copies.
- `crates/node-simulator/src/components.rs`: `apply_to(capabilities, block)` is the one
  application, used by `apply_peripherals` and by the refusal preview (on a copy);
  `clone_for_check` is gone. `SWITCHED` holds one row per Boolean group (group, block field,
  model, resource-check id, role) and drives the group switching and the resource uses;
  `i2c_address()` takes the simulated bus addresses from the shared model table.
- Tests: `the_preview_is_the_application` (four blocks, preview equals result and the
  changed flag), `a_hardware_change_during_a_dose_is_refused` (PAR readdress now refused as
  `watering`, same address not), `components::rows_agree_with_the_model_table` (models exist,
  datasheet addresses written in the test).
- Step 2 (2026-12-28): `components::component_faults()` turns the fault set into
  per-component faults (unplugged soil, rain gauge and scale, the scale's overload and
  unstable, the lamps' three faults) in one place; the telemetry pass and the status both
  use it instead of reading fault names themselves. `COMPONENT_FAULTS` lists the names and
  `component_faults_are_real_cli_faults` checks each parses as a CLI fault and switches its
  field, so a misspelt name fails. The telemetry pass still adds an unpowered rain gauge as
  unplugged and the status does not, as before. 480 simulator tests pass (fixture drift).
- Still open: a new Boolean group needs its `SensorGroup` variant and `capabilities.rs` spec
  besides its `SWITCHED` row; per-component telemetry generation stays in `telemetry.rs`.

## MOD-13 - Domain scale math

- `crates/domain/src/scale.rs`: `Calibration`, `compute`, `RAIL`, `Raw`, `Mass`, `masses`
  (takes `stability_g`), `steady`, `raw_series`, `EXCITATION_MAX_MA`, `excitation_ma`,
  `DoseCheck`, `check_dose`. No storage, clock or JSON. The calibration and dose tests moved
  with them; new tests for stillness, fault and rail filtering and the excitation load.
- `crates/hub/src/scale.rs` re-exports them (every call site unchanged) and keeps a
  `masses(raws, cal, &Settings, tare)` wrapper. Settings, units, load cells, SQL and the JSON
  views (`reservoir`, `plant`) stay in the Hub.
- Already done under MOD-03: the multi-write calibration acceptance is one transaction.
- Step 2 (2026-12-28): `crates/hub/src/api/components.rs` is now `components/mod.rs` with
  `checks.rs` (plan checks, gauge and excitation checks), `observed.rs` (the plan a Node
  reports), `diff.rs` (pairing, changes, what a Node can confirm), `usb.rs` (`provision`
  lines) and `configuration.rs` (plan to `peripherals` block). Pure move: functions became
  `pub(super)`, `mod.rs` glob-imports them, the inline tests are unchanged. 575 Hub tests,
  clippy, and the route-exposure matrix unchanged.
- Not done: moving more multi-write operations into Storage; MOD-14 keeps the coordinated
  writers, so this is now case by case.

## MOD-14 - Schema evolution and write ownership

Decision recorded, no code: amendment of 2026-12-27 in
`docs/adr/004-sqlite-hub-persistence-model.md` (status note, "Writers" replacing "One
writer", "Where the prototype rule ends" under "Migrations") and a paragraph in
`docs/protocol/versioning-policy.md` §4.

- Supported databases: one, the owner's bench. `v0.1.x` tags are prototype releases of that
  installation; it is aligned with an edited `0001_initial.sql` by `scripts/addobjects.py`
  after a backup and a rehearsal on a copy (done for MOD-11 on 2026-12-27). Unknown starting
  states are refused by `sqlx` without changes.
- The exception ends with the first release meant for another installation; then
  `0001_initial.sql` is frozen and changes are numbered forward migrations tested from each
  supported starting state. The audit's upgrade-rehearsal and ordering-check items start
  then; until then there is no second starting state to rehearse.
- Writers: several coordinated writers in one process are the retained design, with the
  required transaction rules listed in the ADR (ingest dedup, command and configuration
  persist-before-publish, outbox in the same transaction, multi-write changes atomic, no
  transaction across a publish).
- The MOD-06 energy profile CHECK stays; under this rule a new profile edits the baseline.

## MOD-15 - Page addresses

- Verified: a page's address was written twice in `ui/rhizo-ui/src/hardware.rs`, as
  parallel 32-arm matches in `Route::parse` and `Route::href`.
- Baseline first: `every_page_keeps_its_address` lists all 32 pages with their addresses
  written out and nine fallback addresses; it passed on the old code and passes unchanged.
- `PAGES`: one row per address pattern (`{}` an id, a final `**` the rest) with the page it
  makes, in match order. `parse` matches the rows; `href` takes the first row that rebuilds
  the same page from its ids. Adding a page is one row for both directions.
- Step 2 (2026-12-28): `DEVICE_SECTIONS` holds the sections of the devices menu with their
  title keys; `dashboard.rs` builds the sub-navigation from it, so a section is listed once.
  Test `device_sections_match_the_menu` (each section is its own menu entry, every page
  below the devices names a section, no duplicates).
- Still compiler-checked exhaustive matches, kept on purpose: `menu()`, the titles and the
  page dispatch in `manage.rs`. Moving page code into `features/` directories was not done.
- Pre-existing wasm clippy findings in `owner.rs` and `plant.rs` are unrelated and left.

## MOD-16 - Alert rule declaration

- Verified: `crates/hub/src/notify.rs` declared `enum Rule` with each id as a serde rename,
  then listed every variant again in `RULES: [Rule; 41]`; message words sat in a match
  inside `delivery.rs`, and the UI words in the four catalogs, with no check tying them.
- `rules!` declares each rule once (variant and durable id); it generates the enum,
  `Rule::id()`, `RULES` and the serialisation. Ids and order are unchanged (the journal
  catalog serves the same 41 ids).
- `delivery::label(kind)` is the message-words table as a function; messages are unchanged.
- Test `every_rule_has_an_id_and_words_everywhere`: unique ids, words in four languages for
  outgoing messages, and `notice_<id>` in the four UI catalogs (base and feature files; a
  feature file other than `energy.json` must be added to the test when one holds notices).
  `scripts/check.py` lists `ui/rhizo-ui/src/locales/` as read by `rhizo-hub`.
- A new rule is now: one `rules!` line, its evidence where the feature lives, its words in
  `delivery::label` and the UI catalogs; the test names whatever is missing.
- Step 2 (2026-12-28): the power and energy rules (`power.energy_low`, `node.wake_failures`,
  `power.budget`, `power.supply_range`, `power.gauge`) moved with their pass from `notify.rs`
  into `notify/power.rs`, as the scale rules already live in `notify/scales.rs`.
- Open: the component and node rules stay in `notify.rs` and `evidence.rs`. Server and UI words are still two
  sources (they differ in wording on purpose in places).

## MOD-17 - Provider registry

- Verified: the `Provider` trait already gave each channel its name, enabled check and
  recipients, yet `routes.rs` (destinations, the default channel, validation, the routing
  loop), the test dispatch in `api.rs` and the UI route editor each listed the three
  channels again.
- `crates/hub/src/notify/delivery.rs`: `Channel` and `CHANNELS`, built from each
  provider's trait impl (`channel::<Telegram>()` etc.), default first, and
  `channel_named()`. `routes.rs` and the `api.rs` test dispatch use them; behaviour is the
  same (empty name is the default, unknown names are refused by validation).
- `GET /notifications/settings` adds `channels`; `ui/rhizo-ui/src/notices.rs` offers those
  in the route editor (older Hub: the default and the route's own channel).
- Test `every_channel_is_registered_once`. The existing fake-provider and isolation tests
  pass unchanged.
- Still per channel, on purpose: worker construction with each provider's own client and
  secret file, the settings fields and their secret-change comparison in `api.rs`, and the
  channel forms in `notices.rs`, because each channel has different settings. Home
  Assistant stays a separate read-only integration.

## MOD-18 - Tooling, references and metrics

- Protocol reference: contract test `the_protocol_reference_lists_every_kind` reads the
  §5.1 table of `docs/protocol/mqtt-v1.md` and requires every `KNOWN_KINDS` kind with its
  canonical unit, and no row for a kind the contract does not know. `scripts/check.py`
  lists the file as read by `rhizo-mqtt-contract`.
- Board tooling: `scripts/test_firmware_boards.py` checks that every board of
  `firmware-release.py` `BOARDS` is in `boards::ALL` with the same chip and a `board-*`
  feature of its platform manifest, and that every table board without a release image is
  named with its reason (the three ESP32-S3 boards, M13-046). `check.py` runs it when the
  board table or a firmware manifest changes. CI selection was not changed.
- Change impact: `python scripts/change-impact.py [BASE]` prints changed paths by the
  audit's categories, packages, central hotspots, and whether the schema or the protocol
  reference changed. Advisory, never fails; tested by `scripts/test_change_impact.py`.
- Scenario catalog (2026-12-28): the 42 scenario implementations moved out of
  `crates/scenarios/src/scenarios/mod.rs` (4,716 lines) into family modules `telemetry`,
  `watering`, `restart`, `cloud`, `isolation`, `reconciliation`, `battery`, `demo` (pure
  move, each function now `pub(super)`). `mod.rs` keeps `Scenario`, shared helpers and
  constants, the one catalogue (names and order checked identical against the old file),
  `select` and the tests. Verified with `python scripts/check.py full`: 48 ok, Docker
  scenario suite in three shards 468.8 s.
- Not done: generated walkthrough consistency against the catalog.

## Verification log

| Date | Scope | Command | Result |
| --- | --- | --- | --- |
| 2026-12-27 | MOD-01, MOD-02 | `python scripts/check.py quick` | 6 ok (nextest, node-app, Trunk, UI tests, fmt, docscheck) |
| 2026-12-27 | MOD-03 | `cargo nextest run -p rhizo-hub scales` | 6 passed |
| 2026-12-27 | MOD-04 | `cargo nextest run -p rhizo-hub matrix`, node-app `cargo test --lib` | 10 passed, 1 passed |
| 2026-12-27 | MOD-01 to MOD-05 | `python scripts/check.py standard` | 13 ok (clippy, nextest, doc tests, node-app incl. `no_std`, ESP32-C3 and RP2350 images, Trunk) |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/check.py standard` | 13 ok |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/bench-deploy.py deploy` and `check` | hub, cloud-api, dashboard, wiring-sync `ok`; live `/api/v1/nodes` lists 34 kinds; plan view serves `drivers` and `load_cells`; Measurements panel renders |
| 2026-12-27 | MOD-08 | `cargo nextest run -p rhizo-hub`, `python scripts/test_dashboard_exposure.py` | 573 passed, 5 passed |
| 2026-12-27 | MOD-08, MOD-09 | `python scripts/check.py standard` | 33 ok, incl. browser tests `windows_interaction`, `windows_languages`, `windows_offline`; two stale `windows_interaction.py` assertions updated to the text `ec9c0f4` introduced |
| 2026-12-27 | MOD-08, MOD-09 | `bench-deploy.py deploy` and `check` | all `ok`; `/api/v1/scales` 200 through Caddy; both stylesheets served; Energy page shows its texts |
| 2026-12-27 | MOD-10 | `python scripts/check.py standard` | 39 ok (node-app clippy, tests, `no_std`, ESP32-C3 and RP2350 images) |
| 2026-12-27 | MOD-11 | `cargo nextest run -p rhizo-hub`, `cargo clippy -p rhizo-hub --all-targets -D warnings` | 573 passed, clean |
| 2026-12-27 | MOD-11 step 2 | `cargo nextest -p rhizo-hub`, `-p rhizo-storage`, `check.py standard` | 575, 129 passed; standard 5 ok |
| 2026-12-27 | MOD-11 step 2 | bench schema update and deploy | see MOD-11 section; all images `ok` |
| 2026-12-27 | MOD-12 | `cargo nextest run -p node-simulator`, `check.py standard` | 479 passed (fixture drift included); standard 8 ok |
| 2026-12-27 | MOD-13 | `nextest -p rhizo-domain -p rhizo-hub`, clippy, `check.py standard`, bench deploy | 836 passed; clean; 10 ok; hub `ok`, `/api/v1/scales` 200 |
| 2026-12-27 | MOD-14 | `cargo run -p rhizo-docscheck`, `rumdl check` | OK, no issues |
| 2026-12-27 | MOD-12 to MOD-15 | UI `cargo test` 70 passed, `check.py standard` 12 ok, bench deploy | dashboard and hub `ok` |
| 2026-12-27 | MOD-16 | Hub nextest 574, clippy clean, `test_check.py`, bench deploy | ok; live journal catalog lists 41 rules |
| 2026-12-27 | MOD-17 | Hub nextest 575, clippy clean, UI tests 70, `check.py standard` 34 ok, bench deploy | ok; live `channels` served |
| 2026-12-27 | MOD-18 | contract test, new script tests, `check.py standard` | 38 ok (all script tests, exec-bit) |
| 2026-12-28 | MOD-18 scenario split (and everything before) | `python scripts/check.py full` | 48 ok, incl. Docker scenarios (3 shards), full browser suite, Tauri, both firmware images |
| 2026-12-28 | MOD-10 step 2 | node-app tests and clippy, `check.py standard` | all passed; 11 ok incl. both firmware images |
| 2026-12-28 | MOD-09 step 2 | merged catalogs equal `HEAD`, UI tests 70, `check.py standard` | 12 ok |
| 2026-12-28 | MOD-09 to MOD-16 step 2 | `python scripts/check.py full` | 47 ok, docscheck failed on three audit links to the moved `components.rs`; links repointed (`components/mod.rs`, `components/checks.rs`, stale line anchors dropped), docscheck then OK |
| 2026-12-27 | MOD-06, MOD-07 | `cargo nextest run -p rhizo-hub`, `-p rhizo-board-resources`, node-app `--test board_resources`, UI wasm check | 572, 21, 6 passed; wasm check clean |

## Next

All eighteen items have their main work in; each section lists what is deliberately left:

- MOD-06: the energy profile SQL CHECK (a new profile still edits the baseline).
- MOD-09: shared word prefixes (`pl_`, `o_`, `h_`, `notice_`, ...) need an owner per key.
- MOD-10: INA260 and SEN0641 keep their own branches in `env.rs`.
- MOD-16: component and node rules stay in `notify.rs` and `evidence.rs`.
- MOD-17: per-channel workers, settings and forms stay per channel on purpose.
- MOD-18: generated walkthrough consistency.

Not run: hardware, flashing, physical verification.
