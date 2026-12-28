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

Revised after the ninth review of 2026-12-28 (of `a73e855`) and its fixes.
"Done" means the audit item's acceptance criteria are met; MOD-08, MOD-09 and MOD-10 are
pilots by the audit's own wording ("extract one route family", "pilot one feature", "pilot
one reusable peripheral family"), and their pilots now meet every criterion. Count: 18 done.
What stays deliberately outside the criteria is listed under "Known limits" below; the
RP2350 stop-latency measurement and all physical verification stay with the hardware
integration phase.

| ID | Priority | State | Summary |
| --- | --- | --- | --- |
| MOD-01 | P0 | Done | Explicit, exhaustive control role per measurement kind |
| MOD-02 | P0 | Done | Driver key in plan checks and the form; browser test of a changed model (found and fixed a wrong module match) |
| MOD-03 | P1 | Done | Previewed-draft acceptance; one draft per unit (unique index), every draft write over the draft read, races tested |
| MOD-04 | P1 | Done | Matrix; saturated client queue on the first connection and after a lost one; Hub-plus-simulator dose; a killed Hub process |
| MOD-05 | P1 | Done | Measurement metadata and generic UI |
| MOD-06 | P1 | Done | Load cells and calculator profiles from the Hub; a power preset is one `PRESETS` row plus its label, a load cell one `LOAD_CELLS` row plus its catalog entry; `extension_tests` scans every source and fails on a second spelling |
| MOD-07 | P1 | Done | Remote classes instead of lists; `the_catalog_and_the_tables_agree_on_every_fact`: bus, I2C addresses and default, remote class and Node feature, every board and its chip, both directions |
| MOD-08 | P1 | Done | Scale routes feature-owned; exposure matrix for all routes; the family's tests cover origin, size, methods, invalid ids, preflight and repeated writes |
| MOD-09 | P1 | Done | Feature catalogs; rain and energy own their `messages.json`, energy its `style.css` scoped under `.feature-energy` (`feature_styles_are_scoped`) |
| MOD-10 | P1 | Done | Fixed-address I2C family as `FIXED_I2C` rows (SHT45, VEML7700, HUSB238, test-only SHT40); INA260 and SEN0641 drivers in `drivers/` |
| MOD-11 | P1 | Done | One owner per transition (`lifecycle::Transition`, `control/versions.rs`, triggers held to the same table), arrival-stamped stop, atomic discard, Apply and rollback as replacements, claimed tries, a lost applied version put back as a new try (`ever_applied` kept), `begin_write` writers |
| MOD-12 | P1 | Done | One application for preview and apply; per-component faults; a switched group's wiring and sensor in its `SWITCHED` row; fresh simulator disarmed as the firmware (`--armed-at-start` for tests) |
| MOD-13 | P1 | Done | `crate::hardware` behind typed inputs: `ObservedNode`, `Models` (one query per operation, also setup and the plan view), `PlanChange`, `PlanIssue`; handlers only translate |
| MOD-14 | P1 | Done | Decision recorded; migration strategy applies from the first external release |
| MOD-15 | P1 | Done | `crate::features`: a page is one `FeaturePage` (address, menu place, label, scope, view); rain, energy and a Node's energy moved into feature directories with their messages and styles |
| MOD-16 | P1 | Done | `rules!` declares id and outgoing words; Node, plant, camera, scale and power rules in their modules; `no_provider_names_a_rule` |
| MOD-17 | P2 | Done | `CHANNELS` drives routing, validation, test dispatch, UI options and worker startup (`Build`); settings stay per channel for their credentials |
| MOD-18 | P2 | Done | Scenario split, board and reference checks, CI images against release boards, walkthroughs against the catalog, change impact, broker tests serialised |

## Ninth review of 2026-12-28

A review of `a73e855`. It accepted MOD-06, MOD-11, MOD-16 and the MOD-10 and MOD-15
pilots and found two correctness gaps from before the batch, a test regression and tests
that proved less than they claimed. All were real and are fixed.

| Finding | Fix | Tests |
| --- | --- | --- |
| P1-01 A load cell change was four writes | `scale::save_settings`: the stored cell is read in the transaction, and the new unit, the settings and the `replaced` history entry are one write; two saves are serialised by the write lock | `a_load_cell_change_is_one_write` (refused history: nothing stands; two saves at once: one new unit) |
| P1-02 A webhook address and its secret could come from different saves | Secrets are written per settings revision (`<name>.r<n>`) before the settings that name it are committed, unchanged ones carried forward; `Settings.secrets_revision` is set by the Hub only; a worker reads the secrets of the revision of the settings it loaded (`delivery::secret_for`); one older revision stays for a send in flight. Revision 0 is the plain file name, so secrets saved before keep working | `settings_and_secrets_change_together` (old pair, new pair, failed commit keeps the stored pair, client revision ignored) |
| P2-01 The browser tests' catalog lost 274 keys; the CSS check named one file | `tests/catalog.py` reads `src/features/*/messages.json` too (3,066 keys per language); `scripts/tests/test_ui_catalog.py` holds it to the sources `build.rs` reads; `feature_styles_are_scoped` finds every feature's `style.css`, its `index.html` link and its page scope on disk | both pass |
| P2-02 Provider lists outside the registry | `Provider` declares its secret file, request field and re-addressing; the settings save derives the secrets revision and the cancellation from `CHANNELS`; the UI's test buttons come from the Hub's `channels` (labels `notice_test_<channel>`). Settings fields, validation and forms stay per channel for their credentials; `every_channel_is_registered_once` keeps its own expected list on purpose (an independent expectation) | notify suite |
| P2-03 A simulator group needed more places | `groups!` declares a group's variant, name and `ALL` place once; `group_specs` takes switched groups' sensors from their row; the resource order is the row's `after_kits` | simulator 481 incl. fixture drift |
| P2-05 Model resolution | Accepted as is: one query per operation; `Models::get` resolves in memory each call (no storage), and a successful Apply loads once for the work and once for the answer | - |
| MOD-08 The idempotency check compared two 404s | The test Hub's Node reports a NAU7802; both writes must answer 200 and the stored settings and unit must be equal after them | `merged_feature_routes_keep_the_shared_layers` |
| MOD-07 The reverse check and board status | The exact remote class of every part sent remotely (also a commercial module through its driver); every board with a table has `implemented` or `planned` | `the_catalog_and_the_tables_agree_on_every_fact` |
| MOD-18 The RP2350 target was assumed | Read from `firmware/rp2350-node/.cargo/config.toml` | `test_ci_builds_every_release_board_with_its_target` |
| Report | The locality table above uses the stricter counts; the I2C sensor path is stated as 6-10+ files | - |

## Eighth review and completion batch of 2026-12-28

The eighth review found no P0 and judged MOD-11 closed. Its findings and every remaining
architectural item were done in one batch at the owner's request.

| Finding or item | Change | Tests |
| --- | --- | --- |
| P1-01 Edits made during Save, Apply or Suggest were lost | The plan editor is a `fieldset` disabled while a request runs, and `edit` ignores changes then | UI build; browser checks `two_editors`, `apply_after_refusal` |
| P2-01 MOD-13 still resolved models per stage | `Models::load`: every owner's model in one query, the catalog in memory; checks, diff, placements, service marks, setup, the wiring page and the plan view use one per operation. `model()` and `model_key()` are gone | Hub suite; `the_catalog_and_the_tables_agree_on_every_fact` |
| MOD-13 typed observed Node | `hardware::observed::ObservedNode` read once from the Node view; nothing in `hardware/` reads Node JSON | Hub suite |
| P2-02 MOD-06 lacked a real extension | `presets_json(table)` and `scale::cells_for`, `load_cell_in` take a table; tests add a preset and a load cell to copies and see them served, validated and offered | `a_new_preset_row_reaches_the_profile_list_and_the_contract`, `a_new_load_cell_row_is_offered_for_its_module` |
| P2-03 A fresh simulator started armed | Disarmed like the firmware; `--armed-at-start` for tests and the simulated topologies that dose without a Hub | simulator 481, broker 62 |
| MOD-07 | Two-way parity of catalog, model and board tables | as above |
| MOD-08 | The extracted family's matrix completed | `merged_feature_routes_keep_the_shared_layers` |
| MOD-09, MOD-15 | Feature directories (`src/features/rain`, `src/features/energy`): view, client helpers, `messages.json` (read by `build.rs`), `style.css` (scoped); `FeaturePage` drives parsing, links, menu, label and rendering | `a_feature_page_is_one_declaration`, `feature_styles_are_scoped`, UI browser tests |
| MOD-10 | INA260 and SEN0641 drivers moved to `drivers/` | node-app 344, `no_std` |
| MOD-12 | Switched groups' wiring and sensor in their rows | simulator 481 incl. fixture drift |
| MOD-16 | Words with the declaration; `notify/nodes.rs`, `plants.rs`, `cameras.rs` | notify suite, `no_provider_names_a_rule` |
| MOD-17 | Worker startup from `CHANNELS` (`Build` per provider) | notify suite incl. hung-provider isolation |
| MOD-18 | `test_ci_builds_every_release_board_with_its_target`, `scripts/tests/test_wiring_catalog.py` (run by `check.py` when walkthroughs or the catalog change) | both pass |

### Change locality of representative extensions

Handwritten implementation files, tests and documentation left out. Revised after the
ninth review, which counted the dependencies more strictly; the figures are a forecast
from the code, to be compared with the next feature tasks.

| Extension | Files | Evidence |
| --- | --- | --- |
| Power preset | 2: its `PRESETS` row, its label in `features/energy/messages.json` | `extension_tests` (served, validated; no other spelling) |
| Load cell | 2: its `LOAD_CELLS` row, its catalog entry | `extension_tests` (offered for its module; no other spelling) |
| Commercial variant of a supported part (same `driver_model`) | 1-3: its catalog entry, and labels | the catalog parity test resolves it to its driver |
| Independently configurable I2C sensor on an existing driver | 6-10 or more: a `FIXED_I2C` row, the model table, the catalog, the `peripherals` block field (`payload/status.rs`) and its composition (`hardware/configuration.rs`), the USB lines (`hardware/usb.rs`), the console provisioning (`provision.rs`) | the test-only SHT40 row proves the driver and kinds only, not that path |
| Alert rule of an existing subject | 2-4: its `rules!` line with its words, its evaluation in the subject's module, its `notice_` label | `no_provider_names_a_rule`, `every_rule_has_an_id_and_words_everywhere` |
| Notification provider | 5-8: its module with `Provider` and `Build` (secret, request field, re-addressing), one `CHANNELS` row, its settings fields and validation, its settings form, its labels | `every_channel_is_registered_once`, fake-provider tests |
| UI page | 2-5: its `FeaturePage` and view, one `features::PAGES` entry; with messages and styles also `messages.json`, `style.css` and its `index.html` link | `a_feature_page_is_one_declaration`, `feature_styles_are_scoped` |
| Simulator switched group | 2-3: its `SWITCHED` row, its `groups!` line, and a sensor spec only if it has more than one fixed sensor | `the_preview_is_the_application`, fixture drift |
| Driver bug fix | 1-2: the driver file in `drivers/` | driver tests beside it |

### Known limits (outside the criteria, on purpose)

- INA260 instances are a list in the provisioning, not `FIXED_I2C` rows (several per Node,
  a configure step and an identity check); SEN0641 stays on the Modbus exchange.
- The simulator does not model fuel-gauge battery parameters.
- `server.rs` still holds the route families other than scales and the observer; each can
  move like the scale family.
- Shared words and prefixes stay in the four language files; only feature words moved.
- Each notification channel keeps its own settings fields and form for its credentials.
- An independently configurable I2C sensor on an existing driver still touches 6-10 or more
  files (block field, composition, USB lines, console provisioning); only a commercial
  variant of a supported part is a catalog entry alone. Worth folding when the next such
  sensor is added.
- Nothing here was verified on hardware beyond the boot of both boards on the new image.

## Seventh review of 2026-12-28

A review of `5a738a4`. Each finding was checked against the code; all were real. Done in one
batch at the owner's request.

| Finding | Fix | Tests |
| --- | --- | --- |
| P1-01 A restored version stayed `applied`: a refusal was lost, no retry | A version the Node applied and then lost is put back as a new try: `Claim` may start from `applied` (attempts from 1), so it is `pending`, the refusal trigger keeps a refusal, the retry retries one for now and a failed hand-over. New column `node_config_versions.ever_applied`, set by the apply trigger, keeps that the Node held it | `a_restored_version_can_be_refused_or_retried_like_any_other` (for good, for now, failed enqueue), `an_applied_version_the_node_lost_is_put_back_without_the_pump`, `every_move_starts_only_where_the_table_allows` |
| P1-02 Apply merged its block with a pending one; an empty diff kept it | Apply sends the whole plan: `replace_peripherals` as for rollback; with nothing to send but a block pending, the block is withdrawn (history `sent`) | `a_repeated_apply_to_an_offline_node_sends_only_the_current_plan` (fails with the merge, and without the withdrawal) |
| P1-03 Save then failed apply left the draft on its old revision | The draft is `PlanDraft { base, rows, saved }`: a save inside Apply moves the base to `saved_revision` and marks those rows saved, so a retry posts again without a second save and a correction saves over the new base | browser check `apply_after_refusal` (duplicate id refused, retried, corrected, applied; fails with the old rule) |
| P1-04 A retained pump permission arms a Node that lost its stored configuration | `PumpArming::applied_after`: a Node with no stored configuration never arms from the first one it applies (ESP32 and RP2350; the simulator does the same). esp-idf-svc 0.52 does not expose the retain flag, so the rule goes by stored state. Documented in mqtt-v1 and the safety invariants | `the_first_configuration_after_a_loss_never_arms`; broker test `a_retained_pump_permission_does_not_arm_a_node_that_lost_its_state` (fails without the simulator rule) |
| P2-01 A late acknowledgement completion could hide the timeout | `AckWatch` latches a wait past the limit, also one seen only at completion, until the next dose resets it | `a_late_completion_still_trips_the_watch_until_reset` (before, at, after the limit), `a_whole_dose_ends_behind_a_stuck_acknowledgement` (`run_dose` with the real rust-mqtt client as reader) |
| P2-02 The suggestion took the revision current when its answer came | The base is taken when the request starts | UI build |
| P2-03 Grow-light write read sensors on a second connection, defaulting to none | `grow_lights::sensors_on` reads in the transaction; a failed read answers an error. `BEGIN IMMEDIATE` is written once: `rhizo_storage::BeginWrite::begin_write` | Hub suite |
| MOD-18 Broker tests shared one broker across parallel nextest processes | `.config/nextest.toml`: the broker test binaries are in the `mqtt-broker` group, one at a time | broker suite under nextest |

Also: MOD-06's example (`extension_tests`: a preset id or load cell key spelled anywhere but its
row fails, with the known other words named), MOD-13's per-operation `Models` and typed
`PlanIssue`.

## Sixth review of 2026-12-28

A review of `44278e8`. Each finding was checked against the code; all were real.

| Finding | Fix | Tests |
| --- | --- | --- |
| P1-01 A stop queued behind an earlier publication whose PUBACK is stuck stays unread | The receipt hook also notes when each acknowledgement starts waiting (`pump_run::AckWatch`); the dose reader marks it handed over after `poll_body`. A run ends as if disarmed once one has waited `ACK_STALL_MS` (500 ms): `pump_run::may_continue` in the RP2350 step's permission and in the dose's early-stop check. Fail-closed: a link that holds an acknowledgement that long cannot be trusted to carry a stop. README corrected (the old "a stalled PUBACK cannot hold a stop back" was too broad) | `a_stop_behind_a_stuck_acknowledgement_still_ends_the_run` (real rust-mqtt client: an ordinary QoS 1 publication, then a stop, writes blocked), `a_stuck_acknowledgement_ends_an_armed_run`, `an_acknowledgement_counts_as_stuck_only_from_its_limit_on`; both fail with the check removed |
| P1-02 A version the Node applied and then lost is never put back | `lifecycle::is_attempt` is false for an `applied` version: putting it back is delivery, no try, no claim, no state change. A pump permission is still put back only where the Node reports exactly that version | `an_applied_version_the_node_lost_is_put_back_without_the_pump` (none, 0 and an older version reported; fails with the old rule), `restoration_rules` |
| P1-03 Rollback compared plans as text and merged its block with the pending one | Rollback goes through `service::send` with its target: when the Node needs no configuration change to hold it (also when the confirmed plan holds scale settings the report cannot show), the unapplied change is withdrawn (`discard_plan`, with the service marks in its transaction); otherwise `config::replace_peripherals` (`Intent::Replace`): the block replaces the pending one, whose versions are superseded | `a_rollback_withdraws_a_pending_change_beside_confirmed_scale_settings` (fails with the old plan-only write), `a_rollback_block_replaces_the_pending_one` |
| P1-04 A UI draft adopted the refreshed revision; save-and-apply re-read it | The editor keeps `(base revision, rows)` together from the first edit until a save, apply, rollback, discard or reload; every request names that base. `PUT` and restore answer with `saved_revision`, which apply uses | `a_save_names_the_revision_it_committed`; browser check `two_editors` in `windows_hardware.py` (an open edit across another operator's save and two background refreshes is refused on save and on apply) |
| P1-05 Deferred read-then-write transactions fail with `SQLITE_BUSY_SNAPSHOT` | `HubDb::begin` and every Hub write transaction begun on the pool use `BEGIN IMMEDIATE` (33 sites), so a writer waits out the busy timeout instead of failing on a stale snapshot; network publication stays outside | `a_read_then_write_survives_a_commit_from_another_connection` (file-backed WAL, two connections; shows the deferred failure, then the immediate wait) |
| P2-01 The rollback's version named the plan revision before the rollback | `PlanSent::sent_revision` is computed once and used for the version and the history | assertion added to `a_rollback_that_sends_is_one_transaction_over_its_revision` |
| P2-02 Named profiles depended on their place in `PRESETS` | `Profile` holds its id; `PRESETS` is a slice (no length to keep) | `a_preset_is_one_row_with_its_label` checks every named profile's id and row |
| P2-03 The hardware service decided on untyped JSON and read the catalog through `crate::api` | `diff::PlanChange` with `ChangeKind` and `Delivery` (serialised as before); `reachable`, `peripherals`, the plan status and the service use the typed fields. The static catalog lookups moved to `hardware/catalog.rs` (`api::catalog` re-exports them). Not done: one model resolution per operation, a typed observed Node | the 625 Hub tests, plan view shape unchanged |
| P2-04 The report contradicted itself | Status table revised (MOD-06 and MOD-13 back to Partly); MOD-04's table marked as the baseline; MOD-06 and MOD-13 sections give the current state | docscheck |

## Fifth review of 2026-12-28

A review of `a8b0dc1`. Each finding was checked against the code and the pinned dependency
sources; all were real.

| Finding | Fix | Tests |
| --- | --- | --- |
| P0 RP2350 can receive a stop and keep pumping while its PUBACK waits | rust-mqtt 0.6 sends the PUBACK and flushes before `poll_body` returns the publication (confirmed in `client/mod.rs`). The client's `ack_manually_when` predicate runs on the decoded publication before that: `stepped::receipt::gate` disarms there (only ever disarms; acknowledgements stay automatic). esp-mqtt on ESP32 delivers before it acknowledges (checked in `mqtt_client.c`) | `a_stop_disarms_before_its_puback_is_sent` (the real rust-mqtt client on a socket whose writes never complete; fails with the gate emptied) |
| P1 The 10 ms stop guarantee is unsupported | The wait in progress ends once the pump is disarmed (once per run), so the stopping step runs in the same executor turn as the receipt; the reader yields after every packet. The "10 ms" claim is gone: README and ADR-022 now split receipt, output change and the 20 ms PWM frame, none measured | `a_stop_received_mid_run_stops_the_pump_in_the_same_turn`, `continuous_traffic_never_starves_the_run`, `a_disarm_cuts_one_wait_short_and_never_spins` |
| P1 Unbounded deferred messages; post-dose ordering | `stepped::Backlog` (16 messages, 16 KiB); a refusal makes the session reconnect after the dose (the broker resends the retained configuration; a refused command expires at the Hub). The session loop handles the deferred messages first, then what came since | `the_backlog_keeps_order_and_refuses_past_its_bounds` |
| P1 Retry claim can overwrite a permanent refusal | The claim also matches the refusal reason it read (`rejection IS ?`) | `a_refusal_that_turns_permanent_before_the_claim_stands` (fails without the condition) |
| P1 Rollback can leave the unwanted change active; no revision | Rollback to the setup the Node reports is a withdrawal (`discard_plan`, history `rollback`); otherwise the confirmed setup is sent with the plan written in the configuration's transaction (`PlanSent.desired`). Apply, rollback and discard require `{"revision"}` | `a_rollback_withdraws_a_change_the_offline_node_never_applied`, `a_rollback_that_sends_is_one_transaction_over_its_revision`, `plan_actions_against_an_older_revision_change_nothing` |
| P2 The cancellation test bypassed the production guard | The guard, the run and the reader are `stepped::run_dose` behind `SteppedPump`; the RP2350 `dose` calls it | `a_cancelled_dose_stops_the_pump_through_its_guard` (fails with the guard emptied) |
| P2 The ESP32 equivalence test compared the drive with itself; `Wait(0)` | `forward` runs the first running poll in the same step (no zero wait). The test now compares every call (output, supply, permission, sleep) with the loop from `8a90227` kept verbatim, over refusals at every point, late sleeps and driver failures | `the_new_drive_repeats_the_old_loop_call_for_call` (fails with the zero wait back) |
| P2 Plan actions without the UI's revision | The UI sends the shown revision (apply: the one its own save returned) | browser scripts updated |
| P2 Plan save and its history were two writes | One transaction (`store::save`, `record_on`, `write_desired`) | `a_plan_save_and_its_history_entry_are_one_write` |

Architecture (review sections 5 and 7):

- MOD-11: `lifecycle::Transition` lists every move with its predecessor states and owner; the
  Hub's moves are made only by `control/versions.rs` (commit, enqueue, claim, withdraw, take
  back) over exactly those states; `every_move_starts_only_where_the_table_allows` drives
  every move from every state, the two SQL triggers included. Plan writes that travel with a
  version moved from `control/config.rs` to `hardware/store.rs` (`write_sent`,
  `write_discard`).
- MOD-13: model resolution, observed state, board placement, checks, diff, the Node block and
  USB lines moved from `api/components` to `crate::hardware` with explicit imports (no
  `use super::*`); `hardware/service.rs` owns apply, rollback and discard with a typed
  `Refusal`; the handlers load the Node and translate. `hardware` still reads the static
  catalog through `crate::api::catalog`.
- MOD-06: `energy::Profile` is a row of `PRESETS`; the `node_power.profile` CHECK no longer
  lists ids (bench rebuilt by `addobjects.py`, rows unchanged).

## Fourth review of 2026-12-28

A review of `8a90227`. Each finding was checked against the code; all were real.

| Finding | Fix | Tests |
| --- | --- | --- |
| P1 Stop protection starts too late in the request | A Hub-wide stop sequence; the outermost router layer stamps every request with it on arrival (`Arrival`), before audit, database or lock. A stop records the new value for its Node; a pump permission is refused (409 `stopped_meanwhile`) when its Node was stopped after the request arrived (`Commander::stopped_since`), wherever it waited | `a_stop_wins_over_a_permission_that_arrived_before_it` (stop between arrival and the handler's first database read; a later request and another Node's stop do not refuse) |
| P1 Discard leaves stale plan state; older discard withdraws a newer plan | `config::discard_plan`: under the lock, one transaction writes the observed plan only over the revision the request read, clears `sent_version`, `sent_json`, `sent_block_json`, `sent_at` and `problem`, supersedes the withdrawn versions, commits the replacement version and records `discarded` with it; a plan saved meanwhile answers 409 `plan_changed` | `a_discarded_plan_is_withdrawn_whole` (HTTP, real stored plan, failed enqueue), `an_older_discard_does_not_withdraw_a_newer_plan` |
| P1 Enqueue overwrites a permanent refusal; changed reason missed | `enqueued` only from `pending`; a try claims its version first (from the state and attempt count read, to `pending`); trigger `nodes_config_rejected` also replaces a changed reason | `a_refusal_during_the_enqueue_stands` (the refusal is injected inside the publish, through the new `RecordingTransport::on_publish`) |
| P1 Reconnects bypass the retry budget | Every send of an unapplied version is a try (`lifecycle::is_attempt`), counted whether the retry or a connection sends it; `restorable` refuses `retries_spent`; an applied version is still put back. The first retry now comes one delay after the commit (`next_attempt_at` set at commit), then 2, 4 ... 60 min; the previous note that it waited a minute was wrong | `reconnects_spend_the_retry_budget`, `refusals_for_now_and_failed_enqueues_are_retried`, lifecycle unit tests |
| P1 Hardware change and Hub-side service marks diverge | Service marks are computed before the commit and written in the configuration's transaction (`PlanSent.service`, `config::write_service`); marks alone get their own transaction | `service_marks_are_committed_with_the_hardware_change` (fails with the write removed) |
| P2 Calibration samples from a replaced unit | `scale::unit_now` read when zero or reference starts; samples only after `replaced_at`; every draft write conditional on that unit still fitted | `a_replacement_keeps_old_readings_and_writes_out` |
| Real Hub process crash | Broker test with two `rhizo-hub` processes on one database file: A commits with no broker reachable and is killed; B connects and the change is retained under its version, pump disabled | `a_killed_hub_process_leaves_its_change_for_the_next_one` (Unix) |

RP2350 stop (Phase C, owner's choice: async dose, no flashing yet): the shared
`pump_run::Drive` state machine (the sync `drive_supplied` is a loop over it; a test checks
equal outcomes and permission questions at every stop time), `command::start_water` /
`finish_water` and `prepare_dose` / `conclude_dose` (a `PreparedDose` is the only permission to
run; `handle_water` and `execute_authorised` compose them, so ESP32 is unchanged), a fail-closed
refusal of a second dose while one is in flight, and `stepped` (`step_to_end`, `alongside`,
`stop_on_receipt`) used by RP2350 `run_water`. One synchronous run site stays
(`command::run_prepared`, checked by `tests/single_actuation_path.rs`, which caught a second
one during this work); the stepped run needs a `WaterDose` (`ServoPump::begin(&WaterDose)`),
which only the gated `start_water` makes. `RUN_OPEN` keeps the watchdog task from feeding
during a run. Tests: 6 `stepped`, 6 new `pump_run`, 3 new `command`; node-app 333, clippy clean;
RP2350 image and clippy clean. Hardware procedure and pass criteria: `firmware/README.md`,
"Stopping a dose on the Pico". Not flashed, not measured.

Still distributed (review section 5): transitions are written in `control/config.rs` and two
SQL triggers, stop ordering in `command.rs` and the router layer, confirmation in
`api/components/mod.rs`. One owner per transition is not done.

## Third review of 2026-12-28

A review of `bc397c3`. Each finding was checked against the code; all were real.

| Finding | Fix | Tests |
| --- | --- | --- |
| P0 A queued pump permission overtakes a stop | Per-Node stop epoch (`Commander::stop_epoch`), raised when a stop is requested. A full `PUT` reads it before waiting for the lock; a pump permission whose epoch changed meanwhile is refused with 409 `stopped_meanwhile`. Only a request sent after the stop can enable the pump again | `a_stop_invalidates_a_queued_pump_permission` (last retained message is the stop; a fresh request then enables) |
| P1 A cancelled stop blocks changes forever | The waiting count is an RAII guard (`Waiting`), released on drop: timeout, cancellation, early return | `a_cancelled_stop_does_not_block_changes` |
| P1 A discarded plan can be restored | `discard_pending_hardware`: under the lock, one transaction commits a new version without the block (`Intent::Withdraw`), marks every unapplied version that carried it `superseded`, and replaces the retained message. `lifecycle::restorable` never restores `superseded` | `a_discarded_change_is_superseded_and_not_restored` |
| P1 Confirmation from missing evidence after pruning | The block a plan expects is stored with it (`node_component_plans.sent_block_json`); pruning keeps versions a plan, the confirmation or the applied version refer to; a plan with no evidence is never confirmed (the `(None, _) => true` fallback is gone) | `versions_an_open_plan_needs_survive_pruning` |
| P1 A Node ahead taken as pump confirmation | `lifecycle::restorable`: a pump permission is restored only when the Node reports exactly that version; a Node ahead of the newest version gets nothing restored | `a_node_ahead_does_not_confirm_an_older_pump_permission`, lifecycle unit tests |
| P1 No retry for refusals for now and failed enqueues | `retry_pending`, every 30 s (supervised task `config_retry`): the newest version, if `pending` or refused for now and without pump permission, after 1, 2, 4 ... 60 min, at most 8 tries, counted on the version (`attempts`, `next_attempt_at`). Trigger `nodes_config_applied` sets `applied` and clears a refusal once the Node applies the version | `refusals_for_now_and_failed_enqueues_are_retried` |
| P2 Concurrent first calibration drafts | Unique index `idx_one_scale_draft` (one draft per Node, Component, unit); `scale::write_draft` writes only over the draft the request read at its start (zero and reference carry it through the measurement) and reports a lost race as 409 | `draft_writes_lose_races_visibly` (deterministic, no sleeps) |
| Broker test could skip an unwanted message | The reopen test collects every message for 3 s and inspects them together | `a_new_hub_process_restores_committed_configuration_on_connect` |
| No saturated-queue reconnect test | Test fills the client queue before the loop runs, then proves the subscription with a Node message arriving | `a_full_client_queue_does_not_stop_resubscription` |
| No Hub plus simulator dose test | Simulator hook `hold_dose_open_for_test` (test-hooks only, moves no pump): a hardware change during the dose is refused (`watering`), the stop is applied, the next change brings the hardware change and it is confirmed | `a_stop_during_a_dose_is_applied_and_the_hardware_change_follows` |
| RP2350 stop latency | Not changed: needs a run-loop change on RP2350 and a hardware check of stop latency; the run stays bounded by the firmware run limit | - |
| Progress counts wrong | Corrected above | - |

The lifecycle rules (which version is restored, which retried) now live in one module,
`crates/hub/src/control/lifecycle.rs`, with their own tests, instead of conditions spread over
the restore code. `restore_retained` and `retry_pending` share one path (`resend_newest`).

MOD-02 browser test (`windows_gauges.py`, step 6): changing gauge-0's model in the plan editor
shows the new model's fields before saving. It found a real fault: the editor took the first
module entry matching the model *or* its driver, so the Babysitter got the bare BQ27441 chip's
fields (no charge current). The exact model now wins; the driver is the fallback.

## Follow-up review of 2026-12-28

A second review of `2c7b312` and `1eddb00`. Each finding was checked against the code.

| Finding | Verdict | Fix | Tests |
| --- | --- | --- | --- |
| P1 Unconfirmed pump permission restored after a crash | Real | `not_restored()`: a version enabling the pump is restored only once the Node reports it applied that version (and only while the pump is released) | `a_pending_pump_permission_is_not_restored_after_a_crash`; `lost_retained_state_triggers_republication` (not restored before the Node applied it, word for word after); broker test `a_new_hub_process_restores_committed_configuration_on_connect` (a pending pump permission stays `pending` and undelivered after a new process connects) |
| P1 Enqueue taken for broker acknowledgement | Real (rumqttc 0.25.1 `publish().await` returns when the request is queued; it exposes no packet id to match a `PubAck`) | States renamed honestly: `pending` → `enqueued` → `rejected`; applied is the Node's own report; recovery and the pump rule use the Node's applied version, not the queue | `a_pending_pump_permission_is_not_restored_after_a_crash` checks `enqueued` |
| P1 Plan confirmed after its block was cut down | Real | Reconciliation compares content: the newest applied block-carrying version must hold every field of the block the plan's own version sent (`covers`) | `a_cut_down_block_does_not_confirm_the_plan`, `covers_compares_every_field_the_plan_set` |
| P1 Rejections replayed, lost after a stop | Real | Trigger `nodes_config_rejected` keeps the Node's refusal on the version (`state = 'rejected'`, `rejection`); `pending_block` and restoration read it, so a later status that no longer names it does not bring it back; `watering` and `too_often` are refusals for now and are repeated; restoration also skips a block the Node can no longer take; a discarded plan's pending block is no longer repeated (`forget_pending_peripherals`) | `a_kept_refusal_outlives_the_status_that_reported_it`, `a_block_the_node_cannot_take_now_is_not_restored` |
| P1 Reconciliation overwrites a newer plan | Real | The plan row is written only over the revision and sent version read, with its history in the same transaction; a lost race reads the plan again; `rollback` returns the inner conflict; service marks are written after the configuration commit | `a_stale_reconciliation_does_not_overwrite_a_newer_plan` |
| P1 MQTT back-pressure; stop behind queued changes | Real (the event loop awaited `subscribe_many` on the queue it drains; the FIFO lock had no bound for a stop) | `resubscribe()` uses `try_subscribe_many` and hands a full queue to a task, so polling never waits; each configuration publish waits at most 5 s for queue room (then stays `pending`); `Commander::stop_lock`: an ordinary holder that finds a stop waiting gives the lock back, so a stop waits for at most the change holding it | `a_stop_goes_ahead_of_queued_changes` (fails without the priority: versions 8-11 in arrival order) |
| P2 Calibration draft edits lose races | Real | Draft updates write only over the series read (`samples_json` compared) and answer 409 `calibration_changed` when they lose | by inspection only: the race cannot be injected deterministically in SQLite |
| RP2350 stop latency | Real, pre-existing | Not changed: on ESP32 the MQTT callback disarms a running pump at once (`ARMING.received`); on RP2350 nothing calls `received` and `drive` blocks between steps, so a stop takes effect after the run ends (bounded by the Node's run limit and guards). Needs an RP2350 run-loop change and hardware verification | - |
| Progress overstated | Agreed | Table above | - |

Also: the Node view (`GET /hardware/nodes/{id}`) shows `config.newest` (version, kind, state,
rejection), so a pending or refused configuration is visible.

Not done: a Hub plus simulator test that holds a dose open (needs a test pause in the
simulator's dose path), a reconnect test with a saturated client queue, the RP2350 change.

## Review of 2026-12-28

An external review of commits `fea6414` to `2c7b312` and the working tree. Each finding was
checked against the code before changing anything.

| Finding | Verdict | Fix | Tests |
| --- | --- | --- | --- |
| P0 Stop rejected by the firmware | Real, introduced by MOD-11: `stop_pump` used `base_config()`, which carried a pending peripherals block (the Node refuses the whole configuration while a dose is open) and the stored battery block (outside the "pump off and stay awake" budget exemption) | `stop_config()`: pump off, no peripherals, no power; the stored intent is kept, so the next change carries battery mode and the block again; kind `stop` | Hub `a_stop_is_minimal_and_keeps_the_intent`; Node App `a_minimal_stop_is_applied_during_a_dose_with_no_budget_left` (the old shape is refused, the new one applied, with a dose open and no budget left); `concurrent_updates_to_one_node_get_distinct_versions` (a stop among concurrent changes) |
| P1 Full `PUT` loses a pending hardware change | Real | The `PUT` goes through `commit()` and carries `pending_peripherals()`; enabling the pump while a hardware change is pending answers 409 `hardware_pending` | `a_full_put_keeps_a_pending_hardware_change` |
| P1 Plan confirmed by any later applied version | Real (a stop or a full `PUT` without the block would have confirmed it) | `peripherals_confirmed_version`, set by the trigger `nodes_peripherals_confirmed` only when the applied version carried a block; reconciliation and the pending rule use it; a later refused version refuses the plan only if it carried a block | covered by the stop and `PUT` tests |
| P1 Recovery incomplete; versions with two payloads | Real: `republish_all()` had no production caller and rebuilt a different payload under the same version | `node_config_versions` keeps each version's exact payload (`pending`, then `published`); `restore_retained()` republishes each Node's newest version word for word at every broker connection (`ingress::run_signalling` and the `config_restore` task); a failed publish stays `pending` and goes out then, except one enabling the pump, which is taken back; a payload enabling a pump no longer released is not restored | `a_refused_publish_stays_pending_and_goes_out_on_reconnect`, `a_refused_pump_permission_is_not_kept_for_later`, `restoration_republishes_the_newest_version_word_for_word`, `lost_retained_state_triggers_republication`; broker test `a_committed_configuration_reaches_the_broker_after_a_crash` (real Mosquitto) |
| P1 Rejected settings inherited | Real | A block whose carrying version the Node refused is not repeated | `a_refused_block_is_not_repeated` |
| P1 Plan publication outside the transaction | Real | `commit()` writes the plan's `sent_version`, `sent_json` and history with the version, conditional on the plan revision (409 `plan_changed`); `save()` writes only over the revision it read | existing plan tests; conditional write by inspection |
| P1 Stale calibration preview | Real | The view returns `draft_id` and `draft_revision` (a digest of the stored series); `POST /accept` requires both and answers 409 `calibration_changed`; draft updates never touch an accepted row | `a_stale_preview_is_not_accepted`; all scale tests and `windows_scales.py` send the previewed pair |
| P1 Carried block bypasses capability checks | Real | `fit()` reduces a carried block to what the Node lists now, as the plan composer does | `a_carried_block_fits_the_nodes_current_features` |
| P2 Form shows the previous driver's fields | Real | The plan view serves `model_drivers` for every choosable model; the form resolves the row's current model; the gauge selector also matches the driver | `the_plan_view_names_the_driver_of_every_choosable_model`; no browser test yet |
| P2 Simulator gauge preview | Real | A block that fits, removes or moves a gauge is a hardware change in the preview | `a_gauge_change_during_a_dose_is_refused` |
| P2 Localization test tied to one feature file | Real | The rule test reads the language files and every feature file at run time | `every_rule_has_an_id_and_words_everywhere` |
| Progress report overstated | Agreed | Status table above revised; "Next" rewritten | - |

Decisions taken here:

- A stop keeps a battery Node awake until the next change re-applies its power settings. That
  is the firmware's protective exemption; a stop that the budget can refuse would be worse.
- Restoration republishes the newest version exactly, including a pump permission a person
  sent, because that is what the broker retained; a later stop is the newer version.
- Stop latency: the per-Node lock is held for one database transaction and one publish, so a
  stop waits for at most one other publish; under MQTT back-pressure every publish, the stop
  included, waits on the same client queue.

Not done from the review: a Hub plus simulator test that lands a hardware change inside a
running dose before the stop (the dose window at time-scale 60 is a few seconds, so it would
be timing-dependent; the three levels are tested separately); a browser test of changing a
row's model; versions published before 2026-12-28 are not in `node_config_versions`, so the
bench Nodes are covered by restoration from their next configuration change on.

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

Tests only, no behaviour change. The table below is the baseline of 2026-12-27, before
MOD-11; the current behaviour is in the MOD-11 sections and the review sections above, and
the matrix tests pin it. `crates/hub/src/control/config_matrix_tests.rs` (module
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
- Since (fifth and sixth reviews): the `node_power.profile` CHECK no longer lists ids, and
  `Profile` is the `PRESETS` row with its id, so a new preset is one row plus its label in
  `features/energy/messages.json` (moved there in the completion batch), without a schema edit.
- Done in the completion batch: the test-only preset and load cell (`extension_tests`, see the batch section).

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
- `scripts/ui/dashboard_exposure.py`: reads every `.route("...")` of the Hub's non-test source
  (test-only modules skipped) and the imported matchers of `ui/rhizo-ui/Caddyfile`, and says
  whether Caddy forwards a method and path. `python scripts/ui/dashboard_exposure.py` lists them.
- `scripts/tests/test_dashboard_exposure.py`: `EXPOSED` is the reviewed matrix, one row per Hub
  route (164) with a sample path and the methods Caddy forwards (empty is internal). A new
  route, a removed route, or a matcher that widens or narrows exposure fails. Internal routes
  (metrics, health, audit, ingest, offline policy, quarantine) are checked for every method.
  The baseline is the exposure at `9f2e2a0`; it was the same before and after the scale move.
- `scripts/ci/check.py`: runs that test whenever the Caddyfile or `crates/hub/src/` changes.
- Rust test `merged_feature_routes_keep_the_shared_layers`: a foreign-origin write to a moved
  route is 403, an oversize body 413, a read 200.
- Note: Caddy forwards some methods the Hub does not serve (for example `PUT /api/v1/cameras`);
  the Hub answers 405, so that is not exposure. The UI's request paths were compared by hand
  with the matrix and all fall under forwarded routes.

## MOD-09 - Feature messages and scoped CSS

Pilot: energy (220 keys, prefix `en_`, and the last section of `style.css`).

- Messages: `ui/rhizo-ui/src/locales/features/energy.json` (since the completion batch `src/features/energy/messages.json`) holds each key once with all four
  languages side by side; the keys left the four language files. `build.rs` merges the
  language files and every feature file into `OUT_DIR/locales/<code>.json`, which `i18n.rs`
  and the `plant.rs` tests embed. The build refuses a key two files define, a feature key
  without all four languages, a placeholder count that differs from English, and a key
  repeated within one source file (the check moved from the `i18n.rs` test to the build).
  Verified: the four merged catalogs equal the four files at `HEAD` (3066 keys each), and the
  duplicate and missing-language refusals fire. A new feature adds one file; no list changes.
- Browser tests read texts through `ui/rhizo-ui/tests/catalog.py`, the same merge.
- CSS: `ui/rhizo-ui/styles/energy.css` (since the completion batch `src/features/energy/style.css`, scoped) is loaded by `index.html` right after `style.css`, so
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
- Since the completion batch the INA260 and SEN0641 drivers are in `drivers/`; INA260 instances stay a provisioning list (Known limits).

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
- Done in the completion batch: a switched group's wiring and sensor are in its `SWITCHED` row; it needs only that row and its CLI variant. Per-component telemetry generation stays in `telemetry.rs`.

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
- Step 3 (2026-12-28): `crates/hub/src/hardware/` under the API. `plan.rs`: the typed plan
  (`Plan`, `Wanted`, `ScaleWanted`, `GaugeWanted`, `Plan::text`), no HTTP or SQL. `store.rs`:
  `Stored`, `stored`, `record`, `save` (revision-checked, typed `Changed` conflict instead of
  an HTTP response), `reconcile` (typed `Observation { observed, reported_at }` and `now`
  instead of the API state and the node's JSON), `covers`, `version_block`, `CONFIRM_MS`.
  `api/components` maps them to HTTP and re-exports the types, so `setup.rs` and `scales.rs`
  are unchanged; the discard's plan write is `control::config::discard_plan` (fourth review).
  Tests: `hardware::store` (revision conflict and history; reconciliation outcomes from typed
  observations), and the 610 Hub tests unchanged.
- Step 4 (fifth and sixth reviews): the plan code moved to `crate::hardware` (see the review
  sections); changes are typed (`diff::PlanChange`), the catalog lookups are
  `hardware/catalog.rs`.
- Done in the completion batch: `Models` (one query per operation) and `ObservedNode`; see the batch section.

## MOD-14 - Schema evolution and write ownership

Decision recorded, no code: amendment of 2026-12-27 in
`docs/adr/004-sqlite-hub-persistence-model.md` (status note, "Writers" replacing "One
writer", "Where the prototype rule ends" under "Migrations") and a paragraph in
`docs/protocol/versioning-policy.md` §4.

- Supported databases: one, the owner's bench. `v0.1.x` tags are prototype releases of that
  installation; it is aligned with an edited `0001_initial.sql` by `scripts/database/addobjects.py`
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
- Step 3 (2026-12-28): each `PAGES` row also says where the page sits in the menu (`Menu::Top`,
  `Under`, `Section`, `Device`); `menu()` reads it from the row that makes the page (the same
  `made_by` rule as `href`), so the 30-arm match is gone and a new page is one row for its
  address, link and menu place. Baseline `every_page_keeps_its_menu_place` (all 32 pages,
  written from the old match) passed before and after; `section_rows_are_the_device_sections`
  replaces the run-time `debug_assert`.
- Still compiler-checked exhaustive matches, kept on purpose: the titles and the page dispatch
  in `manage.rs` (titles of id pages come from data). Moving page code into `features/` directories was done in the completion batch (`crate::features`).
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
  `scripts/ci/check.py` lists `ui/rhizo-ui/src/locales/` as read by `rhizo-hub`.
- A new rule is now: one `rules!` line, its evidence where the feature lives, its words in
  `delivery::label` and the UI catalogs; the test names whatever is missing.
- Step 2 (2026-12-28): the power and energy rules (`power.energy_low`, `node.wake_failures`,
  `power.budget`, `power.supply_range`, `power.gauge`) moved with their pass from `notify.rs`
  into `notify/power.rs`, as the scale rules already live in `notify/scales.rs`.
- Done in the completion batch: Node, plant and camera rules moved to their modules and the words into `rules!`; server and UI words stay two sources on purpose (wording differs in places).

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
  canonical unit, and no row for a kind the contract does not know. `scripts/ci/check.py`
  lists the file as read by `rhizo-mqtt-contract`.
- Board tooling: `scripts/tests/test_firmware_boards.py` checks that every board of
  `firmware-release.py` `BOARDS` is in `boards::ALL` with the same chip and a `board-*`
  feature of its platform manifest, and that every table board without a release image is
  named with its reason (the three ESP32-S3 boards, M13-046). `check.py` runs it when the
  board table or a firmware manifest changes. CI selection was not changed.
- Change impact: `python scripts/ci/change-impact.py [BASE]` prints changed paths by the
  audit's categories, packages, central hotspots, and whether the schema or the protocol
  reference changed. Advisory, never fails; tested by `scripts/tests/test_change_impact.py`.
- Scenario catalog (2026-12-28): the 42 scenario implementations moved out of
  `crates/scenarios/src/scenarios/mod.rs` (4,716 lines) into family modules `telemetry`,
  `watering`, `restart`, `cloud`, `isolation`, `reconciliation`, `battery`, `demo` (pure
  move, each function now `pub(super)`). `mod.rs` keeps `Scenario`, shared helpers and
  constants, the one catalogue (names and order checked identical against the old file),
  `select` and the tests. Verified with `python scripts/ci/check.py full`: 48 ok, Docker
  scenario suite in three shards 468.8 s.
- Done in the completion batch: generated walkthrough consistency against the catalog
  (`scripts/tests/test_wiring_catalog.py`).

## Verification log

| Date | Scope | Command | Result |
| --- | --- | --- | --- |
| 2026-12-27 | MOD-01, MOD-02 | `python scripts/ci/check.py quick` | 6 ok (nextest, node-app, Trunk, UI tests, fmt, docscheck) |
| 2026-12-27 | MOD-03 | `cargo nextest run -p rhizo-hub scales` | 6 passed |
| 2026-12-27 | MOD-04 | `cargo nextest run -p rhizo-hub matrix`, node-app `cargo test --lib` | 10 passed, 1 passed |
| 2026-12-27 | MOD-01 to MOD-05 | `python scripts/ci/check.py standard` | 13 ok (clippy, nextest, doc tests, node-app incl. `no_std`, ESP32-C3 and RP2350 images, Trunk) |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/ci/check.py standard` | 13 ok |
| 2026-12-27 | MOD-01 to MOD-07 | `python scripts/bench/bench-deploy.py deploy` and `check` | hub, cloud-api, dashboard, wiring-sync `ok`; live `/api/v1/nodes` lists 34 kinds; plan view serves `drivers` and `load_cells`; Measurements panel renders |
| 2026-12-27 | MOD-08 | `cargo nextest run -p rhizo-hub`, `python scripts/tests/test_dashboard_exposure.py` | 573 passed, 5 passed |
| 2026-12-27 | MOD-08, MOD-09 | `python scripts/ci/check.py standard` | 33 ok, incl. browser tests `windows_interaction`, `windows_languages`, `windows_offline`; two stale `windows_interaction.py` assertions updated to the text `ec9c0f4` introduced |
| 2026-12-27 | MOD-08, MOD-09 | `bench-deploy.py deploy` and `check` | all `ok`; `/api/v1/scales` 200 through Caddy; both stylesheets served; Energy page shows its texts |
| 2026-12-27 | MOD-10 | `python scripts/ci/check.py standard` | 39 ok (node-app clippy, tests, `no_std`, ESP32-C3 and RP2350 images) |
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
| 2026-12-28 | MOD-18 scenario split (and everything before) | `python scripts/ci/check.py full` | 48 ok, incl. Docker scenarios (3 shards), full browser suite, Tauri, both firmware images |
| 2026-12-28 | MOD-10 step 2 | node-app tests and clippy, `check.py standard` | all passed; 11 ok incl. both firmware images |
| 2026-12-28 | MOD-09 step 2 | merged catalogs equal `HEAD`, UI tests 70, `check.py standard` | 12 ok |
| 2026-12-28 | MOD-09 to MOD-16 step 2 | `python scripts/ci/check.py full` | 47 ok, docscheck failed on three audit links to the moved `components.rs`; links repointed (`components/mod.rs`, `components/checks.rs`, stale line anchors dropped), docscheck then OK |
| 2026-12-28 | Ninth review fixes | targeted tests per change; `check.py standard -j 2` (41 ok), every broker test under nextest (62 passed), Docker scenario suite alone (42 of 42), bench deploy and `check` (all `ok`); live: notification settings read as secrets revision 0, the three test buttons come from the Hub's channel list | all passed; no schema change, nothing flashed |
| 2026-12-28 | Eighth review and completion batch | targeted tests per change; `check.py full -j 2` (46 ok; node-app conformance failed until its simulator opted into `--armed-at-start`, fixed; one Docker scenario, `rolling_cap_across_midnight`, refused with `clock_unsynced` under the parallel gate's load at 3600x time); then alone: the Docker scenario suite 42 of 42, node-app all, `no_std`; every broker test under nextest (62 passed); browser checks `two_editors`, `apply_after_refusal`; bench deploy (the dashboard image needed the removed `styles/` COPY dropped) and `check` all `ok`; live dashboard: energy overview, a Node's energy page and rain gauges render with their menu places | all passed; the first `full` run was stopped by Claude Code for low memory and rerun with two jobs |
| 2026-12-28 | Seventh review fixes | targeted tests per change and mutation checks of the new ones; at the end: `check.py standard` (17 ok), every broker test under nextest in WSL (62 passed, the new `mqtt-broker` group), browser checks `two_editors` and `apply_after_refusal`, bench schema change (backup `hub.sqlite.20261228T144048Z.bak`, rehearsal, `addobjects.py`: `node_config_versions` +1 column, rows unchanged), deploy and `check` (all `ok`); ESP32-C3 `node-579814` updated over Wi-Fi (release 520799, confirmed), Pico 2 W `node-86d3d4` loaded over USB with picotool: both online on the new image, the Pico ignored the retained version after boot and stayed disarmed | all passed; the no-stored-configuration path is host- and broker-tested only (erasing a board's state also erases its Wi-Fi provisioning) |
| 2026-12-28 | Sixth review fixes | targeted tests per change (node-app 340 with `mqtt`, Hub 625, storage WAL test), mutation checks of every new test; at the end: `check.py standard` (17 ok), broker suite `irrigation` in WSL with `--test-threads=1` (14 passed; a parallel nextest run against the one throwaway broker fails on cross-test traffic, as before), browser check `two_editors` through `hardware.sh` (passed; fails with the old revision rule; the harness Hub now has its own ingest port, the default collided with the bench Hub), bench deploy and `check` (all images `ok`; a plan save answers `saved_revision`, a stale apply 409) | all passed; no schema change, nothing flashed |
| 2026-12-28 | Fifth review fixes, MOD-04, MOD-06, MOD-11, MOD-13 | targeted tests per change (node-app 337, Hub 621, mutation checks of the new tests); at the end: `check.py standard` (17 ok, docscheck failed on two moved-file links, fixed, docscheck then OK), broker suite `irrigation` in WSL (14 passed, incl. the lost-connection full queue) | all passed after the link fix |
| 2026-12-28 | Fifth review fixes | bench backup `hub.sqlite.20261228T071017Z.bak`, rehearsal and apply (`node_power` rebuilt without the profile list; rows unchanged), deploy | all images `ok`; Hub and dashboard 200; plan API 200; a stale discard answers 409 `plan_changed` and changes nothing |
| 2026-12-28 | Fourth review fixes, RP2350 stop, MOD-13, MOD-15 | targeted nextest per change; at the end: broker suite `irrigation` in WSL (13 passed, incl. the killed Hub process), `check.py standard` (14 ok: host clippy, nextest, doc tests, docscheck, node-app fmt, clippy, tests, `no_std`, ESP32-C3 and RP2350 images, UI tests, Trunk, dashboard exposure) | all passed; the first `standard` run failed `exactly_one_function_drives_the_pump` (a second `run_for` site), fixed |
| 2026-12-28 | Fourth review fixes | bench backup `hub.sqlite.20261228T014720Z.bak`, rehearsal and apply (trigger `nodes_config_rejected`; rows unchanged), deploy twice (after the schema, after the batch) | all images `ok`; Hub and dashboard 200; plan API 200 |
| 2026-12-28 | Third review fixes | Hub, storage and simulator nextest 1214, clippy `-D warnings` clean, broker suite `irrigation` in WSL with `RHIZO_REQUIRE_BROKER=1`, `windows_gauges.py`, docscheck, `check.py standard` | all passed; broker 12 passed; gauges e2e passed incl. the model-change step; standard 15 ok |
| 2026-12-28 | Third review fixes | bench backup `hub.sqlite.20261228T010820Z.bak`, rehearsal (`node_component_plans` +1, `node_config_versions` +2 columns, index `idx_one_scale_draft`, trigger `nodes_config_applied`; 169,458 rows unchanged), apply (169,465 unchanged), deploy | all images `ok`; Hub healthy, API 200 through the dashboard, no new warnings |
| 2026-12-28 | Follow-up review fixes | Hub nextest 592, `check.py standard`, broker suite `irrigation` in WSL with `RHIZO_REQUIRE_BROKER=1` | all passed; standard 5 ok; broker 10 passed |
| 2026-12-28 | Follow-up review fixes | bench backup `hub.sqlite.20261228T002810Z.bak`, rehearsal (`node_config_versions` +2 columns, trigger `nodes_config_rejected`; 167,775 rows unchanged), apply, deploy | all images `ok` |
| 2026-12-28 | Review fixes | Hub nextest, Node App, simulator, storage, `check.py standard`, broker suite `irrigation` in WSL with `RHIZO_REQUIRE_BROKER=1` | all passed; standard 16 ok; broker 9 passed |
| 2026-12-28 | Review fixes | bench backup `hub.sqlite.20261227T235842Z.bak`, rehearsal (`nodes` +1 column, `node_config_versions`, trigger; 166,621 rows unchanged), apply, deploy | all images `ok`, Hub healthy |
| 2026-12-27 | MOD-06, MOD-07 | `cargo nextest run -p rhizo-hub`, `-p rhizo-board-resources`, node-app `--test board_resources`, UI wasm check | 572, 21, 6 passed; wasm check clean |

## Next

1. Hardware integration phase: RP2350 stop latency on the scope (`firmware/README.md`,
   "Stopping a dose on the Pico"), physical pump readiness, the deferred failure scenarios.
2. Optional, by need: further route families out of `server.rs`, INA260 rows, simulator
   gauge parameters.

Not run: physical verification.
