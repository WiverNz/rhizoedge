# M13-007 - Events, alerts and notifications

Prototype, 2026-12-26. [Decision](../adr/034-events.md) and
[open scope](../issues/M13/007-add-notification-dispatcher.md).
Independent of the first supervised watering.

## Event sources and ownership

| Source | Types or families | Evidence and limits |
| --- | --- | --- |
| Registry and MQTT replay | node.registered, node.online, node.offline, node.boot, node.stale, node.capabilities_changed, other node.* | Existing node_events including recovery and lighting. No inference of Wi-Fi, power loss or watchdog cause from silence |
| Plants | plant.* | Existing plant_events including threshold and anomaly transitions. No new biological defaults |
| Owner and detector | annotation.* | Current nondeleted annotations, verification and volume. Notes withheld |
| Commands and irrigation | `command.request`, `command.<status>`, `watering.<status>` | Command ID links issue, settlement and watering. Known refusal codes only. Reported ml have no guarantee of physical measurement |
| Lights | lighting.command | Commanded percentage from light_switch_log. No inference of measured output |
| M13-057 | config.sent, applied, rejected, failed, replaced, calibration.started, accepted, discarded | Existing configuration history (last 200 per Node), physical unit and calibration lifecycle. No raw plans |
| Firmware | `ota.published`, `ota.request`, `ota.<phase>` | Release import, update command, observed intermediate phases once per command, final state. Existing progress remains separate |
| Hub | hub.started, notification.failed, notification.sent | Best effort startup, terminal failure and successful Telegram delivery (channel, stage, attempts; no recipient). No recursive delivery |
| Accepted domain writes | safety.lockout, pump.fault, pump.timer, pump.supply_cut, watering.failure, node.watchdog, config.failure, ota.failure, pump.stop_requested, watering.rejected | SQLite triggers queue the transition in observer_changes, or write the fact, in the same transaction as the domain record. See "Recording guarantees" |
| Bench Wiring | bench.started, step, unmarked, completed, connected, verified, measuring, measurement, outside, passed, failed, problem, stopped | rhizo-wiring-sync reads permanent walkthroughs, bench state and saved measurements and posts closed summaries to POST /hardware/bench-history. Instrument evidence never sets owner_confirmed. No raw frames or notes. bench.compared stays as a typed hook |

The SQLite view is a live projection. Original retention and edits of domain
records still apply. Existing audit, annotation timeline, diagnostic logs,
MQTT v1, Cloud outbox and PostgreSQL projections keep their responsibilities.
No schema or memory changes on a Node. Cloud also receives the Hub's own
observer facts as the observer.event kind (below). Hub owns all delivery,
read and acknowledgement state.

## Alert rules

| Stable key | Evidence of problem | Evidence of recovery | Priority |
| --- | --- | --- | --- |
| node.offline | Accepted offline status or stale registry outside sleep | Online and fresh | Warning |
| config.drift | Different known versions after existing two-interval grace outside sleep | Versions match | Warning |
| safety.leak | Fresh live true | Newer valid false | Critical |
| tank.empty | Valid zero percent | Newer valid positive percentage | Critical |
| component.fault | Explicit fault per sensor and metric | Numeric or boolean reply with ok or uncalibrated quality | Critical for leak and tank level, warning otherwise |
| safety.lockout | Persisted plant latch or hold per reason | Authoritative lockout row removed | Critical |
| plant.threshold | Existing confirmed crossing with policy hysteresis | Normal confirmed state | Warning or critical |
| hub.broker | MQTT not subscribed | Subscribed | Warning |
| cloud.sync | Pending Cloud records with failed attempts | No such pending record | Warning |
| camera.unavailable | Failed camera check | Successful check | Warning |
| pump.fault | Pump state reports faulted, current boot, newest sequence | Same with faulted false | Critical |
| watering.failure | Water command settled failed or interrupted | Next water command completed | Critical |
| pump.timer, pump.supply_cut | Command result names this detail. Clamping or lost contact do not count | Next completed watering | Critical |
| node.watchdog | New boot with wake reason watchdog, or a diagnostics reset reason of the watchdog family | Next boot with another known reason | Critical |
| ota.failure | Latest update of the Node failed, rolled back, refused or not published | Latest update confirmed or completed | Warning |
| config.failure | Latest configuration version failed or rejected | Latest version applied | Warning |
| node.clock | Fresh status with clock not synced, online, not sleeping | Fresh status with clock synced | Warning |
| node.telemetry | A Node that declares sensors has no live sample within the existing maximum age | Fresh live sample | Warning |
| component.modbus | Diagnostics: a bus component reports unhealthy | Healthy | Warning |
| component.crc, component.timeout | Counter rose by 3 or more since the last diagnostics of the same boot | Counter unchanged, healthy, more successful replies | Warning |
| component.i2c | Diagnostics: a component declared on I2C reports unhealthy | Healthy | Warning |
| component.calibration | Fresh reading of a bound control soil moisture input is uncalibrated | Fresh calibrated reading | Warning |
| power.fault | Load voltage, current or power sample with fault quality | Valid reply | Warning |
| power.voltage, power.current | Existing confirmed plant threshold state for load_voltage or load_current | Normal state | Warning or critical |

There is no rule for water that was not delivered: no flow meter, scale or
other confirmed source exists. Reported ml are not a measurement. A rule for
such a source would follow the pump.fault pattern.

Observer checks every two real seconds with the Hub clock. A warning waits
60 logical seconds by default. Critical bypasses that delay. Missing data
alone does not clear a sensor episode. Samples use live origin, freshness
and an increasing stream timestamp. Equal timestamps keep the first accepted
sample. Registry and configuration ordering stay with their existing writers.
One unresolved episode per rule, object, metric and simulation flag. A new
occurrence after resolution gets a new ID. Counts describe fresh repeated
bad sample observations, not worker polls. Acknowledgement stops reminders,
does not change command, policy or lockout state. Sensor recovery and lockout
removal are independent. There is no manual resolve action.

## Recording guarantees

| Kind of evidence | How it is recorded |
| --- | --- |
| Transitions that can come and go between two passes: lockout set and cleared, pump fault, timer or supply cut, watering failure, watchdog boot, configuration and update outcome, pump stop requests, refused watering | A trigger on the accepted domain write queues the change in observer_changes, or writes the fact, in the same transaction. The worker replays the queue in order, so a short state is not lost to polling |
| States that are what they are now: samples, registry, thresholds, cameras, Cloud sync, broker | Background pass every two seconds |
| Alerts | Derived from both, one open episode per problem |

A fact reaches the journal only once the Hub has accepted its domain record.
Node to Hub delivery keeps the existing MQTT v1 semantics: a Node that loses
power before it publishes, or a message the broker drops, leaves no record.
Repeated delivery collapses to the same domain record and episode. Order uses
the Hub's arrival time and existing boot and sequence checks, never Node wall
time. No new MQTT field or firmware memory. Triggers do SQL only, no network
or file I/O. The pump stop trigger fires on the audit row after the request
has run, so it is outside the stop path. A queue row of an unknown kind is
dropped with a warning rather than holding back later rows.

## Delivery rules and escalation

Up to 64 rules, each for one saved recipient: enabled, priority, category
(category or exact kind), object, critical only, escalation only (escalated
and resolved stages) and mute. The highest priority matching rule of a chat
decides, a later row wins a tie, and a chat gets at most one job per
transition. Without rules the global filters apply. GET
/notifications/preview evaluates the saved rules without queueing anything.
escalate_s (0 off, 60 s to 30 days) sends one escalated delivery for an
unacknowledged episode, once per episode, also across restarts. It does not
change the measured severity. New critical evidence for a warning episode
raises it to critical and clears its acknowledgement.

## Cloud synchronization

Observer facts that are not simulated and not from Bench Wiring, written
while Cloud sync is enabled, go through the existing outbox as
observer.event with a Hub revision number. Cloud keeps them idempotently by
(hub_id, event_id) and serves GET /api/v1/hubs/{hub}/journal and
/alerts (latest revision per episode). The Hub owns every episode and is the
only sender of notifications. Cloud sends nothing. Notification jobs,
recipients, tokens and settings are not synchronized.

## Local API

All paths below are under `/api/v1`. Trusted local operator model of ADR-027,
same write origin guard, request size and timeout. No public fact injection.
Time fields here are Unix milliseconds.

| Method and path | Use |
| --- | --- |
| GET /journal | id for detail, correlation_id for operation, severity, category, kind, source, node_id, plant_id, component_id, simulated, from, to, q for substring of identifiers or kind |
| GET /journal/catalog | v1 rules, stages, actions and parameter families. Unknown suffixes are open-ended |
| GET /alerts | Open and acknowledged problems plus last 100 resolved |
| POST /alerts/{id}/ack | Idempotent acknowledgement, changed count |
| GET /notifications | Unread count and last 50, before for older IDs |
| POST /notifications/read | JSON with id or all set to true |
| GET /notifications/deliveries | Last 50 external jobs of every channel with attempts, before for older IDs |
| GET and POST /notifications/settings | Settings object under settings (Telegram, email, webhook, home_assistant, rules), write-only token, smtp_password and webhook_secret alongside. GET returns only whether each secret is saved |
| POST /notifications/test | Body channel telegram, email or webhook. Queue a test for that channel's saved recipients. One per minute per recipient |
| GET /journal/unprocessed | Records the observer kept instead of processing, with source, reference, kind, reason, detection time, state and the stored record |
| POST /journal/unprocessed/{id}/retry or dismiss | Retry where safe (known kind now, complete record, no newer evidence of the same problem), or dismiss. Neither touches equipment |
| GET /hardware/bench-history | Bench Wiring bridge only: the recorded position (latest revision per walkthrough, completed steps, handled measurements) |
| GET /notifications/preview | Recipients the saved rules pick for kind, object, severity and stage. Never queues |
| POST /hardware/bench-history | Bench Wiring bridge only: closed entry, refused with an Origin header, not routed by the dashboard. Idempotent by entry key. An entry that is not valid is kept as unprocessed (200, parked) |

Journal pages descend by occurrence and ID. Pass the last occurred_at as
before and last id as cursor together. Default 50, maximum 500. JSON and
format=csv export the filtered page. Refresh the first page for late arrivals.
Search excludes secret-bearing details. Dashboard reuses Live polling.

## Storage and delivery

The prototype baseline adds event_journal, observer_nodes and observer_plants
views, observer_events, observer_streams, alert_episodes, notifications,
notification_settings and notification_log tables, then observer_changes,
observer_exports, observer_escalations and observer_diagnostics with their
triggers, then observer_rejects and ha_entities. Apply through the
[existing backup and addobjects process](../operations/local-bench.md#update).
On upgrade the worker starts with at most the last 256 measurement rows.
It then reads up to 256 per pass. Default retention 90 days, adjustable
1-3650. Batches of 250 prune finished deliveries, attempt logs, startup and
delivery failure facts, resolved noncritical observer history and episodes.
Critical history, active evidence, pending delivery, firmware and bench facts
stay. Plan storage for these and existing domain histories separately.

| Provider | Status | Routing |
| --- | --- | --- |
| Hub UI | Local inbox, polling, acknowledgement, history | All opened episodes and recoveries, including marked simulation |
| Telegram | Outbound only. Fake provider and API response fixtures | Off by default. Numeric chat IDs |
| E-mail (SMTP) | Own minimal client over the existing rustls: TLS or STARTTLS, AUTH PLAIN, platform trust store, no plain mode. Local TLS test server with a throwaway certificate | Off by default. Up to 10 addresses |
| HTTP webhook | Versioned JSON, HMAC or bearer, scope-checked and pinned addresses, no redirects. Local test servers | Off by default. One endpoint (recipient `webhook`) |
| Home Assistant | Read-only MQTT Discovery on a second broker connection. Recorder sink and the throwaway broker | Off by default. Not a routed channel: states and problems, no messages |
| ntfy, Web Push, mobile | Deferred | Add a delivery::Provider and a channel name |

All routed channels share routing, quiet hours, cooldown, reminders,
escalation, recovery, the 1000 job cap per channel, retries and the attempt
log. Simulated episodes reach the inbox only. Each channel has its own worker,
so a slow SMTP server holds back neither Telegram nor a webhook. Setup for
every channel: [notification channels](../operations/notifications.md).
Secrets live in `local/secrets/` (telegram, smtp, webhook) relative to the Hub
working directory (in the Hub data volume on Docker), separate from SQLite,
never in sync, events or exports. The [bench backup](../operations/local-bench.md#back-up)
copies the folder unread. Audit excludes notification bodies. There is no
inbound command path on any channel.

Quiet hours use whole hours and an IANA zone. Equal endpoints disable silence.
Critical and explicit tests bypass silence. Default warning cooldown 300 s
after successful delivery per channel, recipient, kind and object. Optional reminders
at least 60 s apart, at most three. Queue maximum 1000 automatic pending jobs.
One worker per channel, one request per second each, eight second HTTP
timeout (SMTP 30 s per session), 64 KiB response limit, no redirects. Up to eight attempts, exponential delay from
30 s respecting retry_after. Permanent 4xx except 429 fail immediately.
Delivery is at least once within retry limits. A crash after external success
can duplicate a send. Resolution cancels pending onset and reminder jobs.
Recovery goes only to recipients with recorded success. Disabling or rotating
the channel cancels waiting jobs. An already in-flight request may finish.

## Unprocessed records

A queued change of a kind this build does not know, and a Bench Wiring entry
the Hub cannot accept, are kept in observer_rejects with source, reference,
kind, reason, detection time and the record itself (cut to 4 KiB, then not
retryable). They neither block what follows nor disappear. While one is
open, an observer.unprocessed problem stands per source and kind: critical,
without the warning delay, when the code names a safety subject (safety,
pump, leak, lockout, stop, watchdog, supply), else a warning. Such a record
is never read as the normal state of the equipment and closes nothing.
Retry puts a change back into the observer queue only when this build knows
its kind and no newer evidence of the same problem exists; dismiss ends the
problem. Handled records follow the journal retention. A Bench Wiring entry
whose time cannot be read takes the time of arrival and records
`time_source: received`; bench facts never open or close a problem.

## Home Assistant

Entities: Hub problem and counts; per real Node connectivity, problem, Wi-Fi
signal, free memory, uptime, every present sensor kind with its quality, and
the running and fault state each actuator reported for its current boot.
Stable unique IDs `rhizo_<hub>_<node>_<sensor>_<kind>_<point>`. Discovery
configs are retained and tracked in ha_entities, so an entity of hardware
removed or replaced in the Hub is removed again, also after a restart.
`expire_after` follows the existing sample age rule; a fault or stale sample
publishes no state. The Hub status carries a last will; Home Assistant's
birth message triggers a full republish. No command topic, no retained
states. The repository ACL grants the Hub `homeassistant/#` and adds a
read-only `homeassistant` account; the bench broker was not reloaded.

## Developer workflow

1. Reuse an existing domain record by projecting a safe subset into
   event_journal. Otherwise extend notify::Fact and record with a stable
   upstream identity and structured parameters. Never pass unrestricted
   payloads or diagnostic text. Add the family to the catalog and locale keys.
2. For a condition, register Rule and RULES, feed observe from the background
   pass with the correct object and simulation flag. Skip unknown evidence,
   supply explicit recovery, test late data, recurrence and restart.
3. For a channel implement delivery::Provider (CHANNEL, enabled, recipients,
   send), add its destinations to routes::destinations and a worker in
   delivery::run. Keep credentials in a `local/secrets/` file through
   delivery::save and secret, cap retries, test through a fake transport.
   No publisher or Commander belongs here.
4. Test with `cargo test -p rhizo-hub --lib notify::`. For Windows browser
   tests build the debug Hub and node-simulator, run Trunk in ui/rhizo-ui
   with RHIZO_UI_HUB set to <http://127.0.0.1:19981>, then run
   `python ui/rhizo-ui/tests/windows_notifications.py` from the root with
   Playwright and WSL Docker. The test starts its own broker via test-broker.sh,
   uses temporary databases and state and saves local screenshots.

## Verification on 2026-12-26

| Scope | Observed result |
| --- | --- |
| Rust | 471 Hub library tests and 63 dashboard host tests passed. Hub Clippy, native builds, WASM Trunk and Docker builds passed |
| Test count | The 503 of the M13-057 report is not recorded in the repository. It fits all Hub test binaries (468 library and 36 integration test functions before this work), while 471 counted the library only. No test was removed or ignored: library test functions went 468, 472, 475 over the two commits. After the review fixes 474 library and 33 integration tests ran and passed |
| Isolated end to end | Real Mosquitto, Hub, file SQLite, REST and Chrome, simulated Node. Duplicate publications, empty tank and leak, restart with active problems, ack, read all, recovery, unplugged soil probe and raw reply recovery, forced simulator disconnect and reconnect passed |
| Browser | Four locales rendered alerts. Russian journal, settings and inbox exercised. Saving a generated token fixture with channel disabled left no token in audit bodies, settings response or journal. No external send |
| API | Filtered CSV, simulation partition, Node and Component filters, absent plant, cursor paging and related firmware events exercised. Configuration projection tested using a history row |
| Clock and safety | Test clock and direct worker passes covered warning delay, stale clear rejection, lockout unchanged after acknowledgement, retention, quiet hours, retry after 429 and cooldown. No delivery time guarantee |
| Capacity | On a private copy, filtered page query shape with 50000 extra observer rows returned 51 rows in about 22 ms locally. No sustained load claim |
| Deployment | Backup, migration rehearsal, stopped backup, addobjects preserving 131472 rows in 80 prior tables, bench-deploy with --no-dmm, all three fingerprints ok. Hub and Cloud live and ready 200. Journal and settings rendered through Caddy in Chrome. New SEN0601 samples, desired and applied versions equal, unchanged command, intent, plan, configuration and update records. No alerts, unread items or Telegram jobs at check |

### Completion round, 2026-12-26

| Scope | Observed result |
| --- | --- |
| Rust | Hub 483 library and 33 integration tests (3 more are Unix only), storage, wiring, node-simulator, mqtt-contract and 63 dashboard host tests passed. Clippy -D warnings --all-targets clean for hub, wiring, cloud-api, storage, node-simulator; fmt clean; Trunk release build passed. Dashboard wasm clippy reports only the older owner.rs findings |
| Test list | Compared by name with commit 17e4385: no Hub test removed. 16 added, all in notify. The 36 integration test functions include 3 Unix-only ones in shutdown.rs, so 33 run on Windows; that is the 36 to 33 difference |
| Cloud API | 9 tests against a throwaway PostgreSQL 17, including replayed and out-of-order observer.event delivery (one row per event, latest Hub revision per episode). The PostgreSQL tests must run one per process: CloudMetrics registers globally, an older limitation |
| Providers | SMTP over implicit TLS and STARTTLS against a local TLS server with a throwaway certificate: AUTH only after TLS, wrong password fails at once, the platform store refuses the test certificate. Webhook: HMAC per RFC 4231 vector, signed delivery, retry on 503, no redirect, no unsigned send, loopback and link-local refused. Telegram unchanged with fixtures |
| Isolated end to end | Throwaway Mosquitto with the new ACL, Hub, file SQLite, Cloud, simulated Node, Chrome. Webhook signed delivery to a private WSL address; SMTP refused a server without STARTTLS and sent nothing in the clear; Home Assistant retained discovery appeared without the simulated Node and was removed when disabled; earlier leak, tank, restart, Cloud catch-up, ack, read and recovery scenarios passed again |
| Bench Wiring | Fixture: unreachable Hub fails cleanly, three later runs record each entry once, an invalid old record is parked, no notification. Real history read only from the running Bench Wiring into a temporary Hub: 43 entries, unchanged over three runs, owner confirmation only on the 4 placement confirmations, P 4390 summaries without frames |
| Browser | Delivery settings with e-mail, webhook and Home Assistant sections and the unprocessed list in ru, en, de and es (screenshots in local/evidence/notifications, untracked) |
| Deployment | Backups of Hub SQLite, Cloud dump and image IDs. Rehearsal on a copy: two tables created, observer_delivery replaced, 140450 rows in 90 tables unchanged. Hub stopped, addobjects (140710 rows), bench-deploy of hub, cloud-api, dashboard and wiring-sync, all fingerprints ok. The Hub step recreated the dependent Cloud API, so its before-deploy tag first named the new image; it was retagged to the recorded old image and bench-deploy now tags every image before the first step. Health 200, MQTT subscribed, SEN0601 samples, configuration 3/3, no commands, all external channels and Home Assistant off, no alerts, jobs or unprocessed records. The bridge recorded the same 43 entries, restored its position after a restart with no duplicate; the canonical bench state revision is unchanged. The bench broker was not reloaded, so the ACL change applies at its next start |

The simulator scenarios use existing controls and MQTT contracts. No new firmware
or simulator binary behavior. No fault injection on the bench, instrument work,
wiring change, reset, reconfiguration, physical watering or real Telegram test.
To roll back, stop the Hub and follow the [restore procedure](../operations/local-bench.md#restore)
with the stopped pre-upgrade SQLite backup and before-deploy images together.
Preserve newer data separately before restoring an older snapshot.
Cloud schema was unchanged; Cloud reads observer.event from synced_events.

## Isolation from control, 2026-12-26

`notify/isolation.rs` runs Telegram against a server that accepts and never
answers, SMTP against one that never greets, a webhook that answers after a
minute and Home Assistant against a closed broker port, all at once, while
the control side runs on the same database. Each hung provider holds its
request for 8 s (HTTP) or 30 s (one SMTP session); every control operation
must finish in a bound far below that, so a coupling fails every run rather
than sometimes.

| Operation while all providers hang | Measured (local) | Bound |
| --- | --- | --- |
| Control pass (evaluation and irrigation) | 6-7 ms, 4-6 ms without delivery | 3 s or ten times the baseline |
| Manual watering, accepted and published | 11 ms | 2 s |
| Emergency stop (retained config with the pump off) | 1 ms | 2 s |
| Telemetry through the real pipeline | 20-24 ms | 2 s |
| Command confirmation through the pipeline | 20 ms | 2 s |
| Observer pass, a new leak opening at once | 4 ms | 3 s |

Also: nothing is sent and nothing is lost while providers hang, and after
recovery the waiting jobs are delivered; the queue stays at its 1000 cap
(overflow keeps the inbox copy); an endless outage ends after eight attempts
with delays 30, 60, ... 1920 s and one `notification.failed`, never a
notification about it; a panicking worker is restarted after 5 s; a resolver
that hangs is cut off at 5 s; one forbidden address in a DNS answer refuses
the whole answer (rebinding). Node safety does not depend on the Hub: the
Node's own limits and stops are unchanged and outside this code. The SIGTERM
shutdown test passes on Linux with the delivery and Home Assistant tasks
running.

## Tests by kind, 2026-12-26

| Kind | Count | Notes |
| --- | --- | --- |
| Hub library (unit) | 498 | 467 before M13-007, none removed or ignored, by name |
| Hub integration | 34 on Windows, plus 3 Unix-only on Linux | `shutdown.rs` runs on Linux (WSL): 3 passed. It now disables the Node download listener, whose fixed port a running bench holds |
| Storage, simulator, mqtt-contract, wiring, node-app, board-resources, dashboard host | all passed | dashboard 64 |
| Cloud API | 9, now in one ordinary run | PostgreSQL tests are serialised by a lock; `CloudMetrics` is a process-wide instance, registered once |
| End to end | `windows_notifications.py`, `windows_scales.py` | isolated broker, Hub, simulator, Chrome |
| Flaky `windows_notifications.py`, 2026-12-27 | cause found and fixed | an unprocessed Bench Wiring record raises `observer.unprocessed` with component `bench:<kind>`; its lifecycle facts have source `hub`, and the Cloud export trigger excluded only source `bench`, so the problem was queued for the Cloud whenever an observer pass ran before the test looked. The trigger now also keeps `bench:` components local. `bench_entries_parking_time_quality_and_cursor` fails with the old trigger (one queued row) and passes with the new one; the end-to-end assertion is the original, unweakened |
| Broker ACL | 23 checks on a throwaway broker | includes 11 for the `homeassistant` account |
| Scenario `clock_unsynced` | 10 of 10 | was 4 of 5: at `--time-scale 3600` the hold lasts milliseconds of real time and the poll could miss it; the scenario now asserts the recorded hold and waits for a new telemetry batch |

## Open work and limits

- No new hardware prerequisites. Undelivered water (`watering.not_delivered`)
  is now detected where a calibrated scale witnesses the dose (M16, see
  [M16 scales](M16-scales.md)); without one it stays undetected. Alerts for
  actuator permit and low or contradictory tank contacts remain open: no
  source exists. No alerts for unsupported biology, inferred failures, backup jobs or
  AI. pump.timer and pump.supply_cut need a command result that names them.
- Only the transitions listed under "Recording guarantees" are queued at
  write time; other states still come from the two second pass. An observed
  clear requires evidence, but an outbox quarantine is outside the sync rule.
  Critical incidents stay critical until cleared. Escalation is delivery only.
- Browser push, mobile push and ntfy stay deferred, as do long load runs and
  production hardening. Bench Wiring entries have no instrument access of
  their own; they summarize saved records. Real SMTP providers, real webhook
  receivers, a real Home Assistant instance and the real Telegram API were not
  contacted: only test transports and the throwaway broker.
- Existing records without an arrival timestamp reuse occurrence time or the
  available completion time. Legacy simulation labels use current manifest or
  binding information. Keep separate broker, IDs, Hub and database for tests.
  Do not point a simulator at a real broker. No distinct reservoir entity,
  general causation graph, per-user preferences or several rule sets yet.
- Journal catalog describes families, not a closed list of every legacy
  suffix. Some technical codes remain visible. Dashboard inbox and attempts
  show the latest page. Quiet hours and cooldown apply to every routed channel.
  No external rate-limit certification, delivery-provider outage timing
  benchmark, full MQTT replay matrix or disconnected network endurance run.
- Existing control, policy, camera, update and simulator tests remain useful
  but do not establish end-to-end notification behavior for every producer.
  A database outage can lose observer-only facts. SQLite is shared with
  ingestion. No independent storage guarantee or hard real-time claim.
