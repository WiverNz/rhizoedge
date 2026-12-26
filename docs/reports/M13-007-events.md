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
| Commands and irrigation | command.request, command.<status>, watering.<status> | Command ID links issue, settlement and watering. Known refusal codes only. Reported ml have no guarantee of physical measurement |
| Lights | lighting.command | Commanded percentage from light_switch_log. No inference of measured output |
| M13-057 | config.sent, applied, rejected, failed, replaced, calibration.started, accepted, discarded | Existing configuration history (last 200 per Node), physical unit and calibration lifecycle. No raw plans |
| Firmware | ota.published, ota.request, ota.<phase> | Release import, update command, observed intermediate phases once per command, final state. Existing progress remains separate |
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
| GET /notifications/deliveries | Last 50 Telegram jobs with attempts, before for older IDs |
| GET and POST /notifications/settings | Settings object under settings, optional write-only token alongside. GET returns configured flag |
| POST /notifications/test | Queue a test for saved, enabled chats. One per minute per chat |
| GET /notifications/preview | Recipients the saved rules pick for kind, object, severity and stage. Never queues |
| POST /hardware/bench-history | Bench Wiring bridge only: closed entry, refused with an Origin header, not routed by the dashboard. Idempotent by entry key |

Journal pages descend by occurrence and ID. Pass the last occurred_at as
before and last id as cursor together. Default 50, maximum 500. JSON and
format=csv export the filtered page. Refresh the first page for late arrivals.
Search excludes secret-bearing details. Dashboard reuses Live polling.

## Storage and delivery

The prototype baseline adds event_journal, observer_nodes and observer_plants
views, observer_events, observer_streams, alert_episodes, notifications,
notification_settings and notification_log tables, then observer_changes,
observer_exports, observer_escalations and observer_diagnostics with their
triggers. Apply through the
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
| Telegram | Outbound only, tested with a fake provider and API response fixtures | Off by default. No simulated episodes. Numeric chat IDs, categories, object IDs, optional critical-only and recovery filters |
| SMTP, webhook, ntfy, Web Push, Home Assistant, mobile | Deferred | Add a provider and per-channel policy. Require controlled destinations, timeouts, redirect and address checks for webhooks, permission and HTTPS for browser push |

Use Notifications, Delivery settings on a trusted local dashboard. Supply
a new bot token, comma-separated numeric chat IDs and enable Telegram.
Re-enter the token to change recipients. Set language en, de, ru or es.
Optional categories include safety, tank, node and plant. Empty lists match
all. Optional link is a bare HTTPS origin. Save, then explicitly send a test
only to intended recipients. Inspect the attempt history below the form.
Token lives in local/secrets/telegram relative to the Hub working directory
(in the Hub data volume on Docker), separate from SQLite, never in sync,
events or exports. The [bench backup](../operations/local-bench.md#back-up)
copies it unread next to the database backup.
Audit excludes notification bodies. There is no inbound Telegram command path.

Quiet hours use whole hours and an IANA zone. Equal endpoints disable silence.
Critical and explicit tests bypass silence. Default warning cooldown 300 s
after successful delivery per recipient, kind and object. Optional reminders
at least 60 s apart, at most three. Queue maximum 1000 automatic pending jobs.
One external worker, one request per iteration, eight second timeout, 64 KiB
response limit, no redirects. Up to eight attempts, exponential delay from
30 s respecting retry_after. Permanent 4xx except 429 fail immediately.
Delivery is at least once within retry limits. A crash after external success
can duplicate a send. Resolution cancels pending onset and reminder jobs.
Recovery goes only to recipients with recorded success. Disabling or rotating
the channel cancels waiting jobs. An already in-flight request may finish.

## Developer workflow

1. Reuse an existing domain record by projecting a safe subset into
   event_journal. Otherwise extend notify::Fact and record with a stable
   upstream identity and structured parameters. Never pass unrestricted
   payloads or diagnostic text. Add the family to the catalog and locale keys.
2. For a condition, register Rule and RULES, feed observe from the background
   pass with the correct object and simulation flag. Skip unknown evidence,
   supply explicit recovery, test late data, recurrence and restart.
3. For a channel implement delivery::Provider, route a distinct channel in
   notify and select only its jobs. Keep credentials outside JSON, cap retries,
   and test through a fake transport. No publisher or Commander belongs here.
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

The simulator scenarios use existing controls and MQTT contracts. No new firmware
or simulator binary behavior. No fault injection on the bench, instrument work,
wiring change, reset, reconfiguration, physical watering or real Telegram test.
To roll back, stop the Hub and follow the [restore procedure](../operations/local-bench.md#restore)
with the stopped pre-upgrade SQLite backup and before-deploy images together.
Preserve newer data separately before restoring an older snapshot.
Cloud schema was unchanged; Cloud reads observer.event from synced_events.

## Open work and limits

- No new hardware prerequisites. Alerts for undelivered water, actuator
  permit and low or contradictory tank contacts remain open: no source
  exists. No alerts for unsupported biology, inferred failures, backup jobs or
  AI. pump.timer and pump.supply_cut need a command result that names them.
- Only the transitions listed under "Recording guarantees" are queued at
  write time; other states still come from the two second pass. An observed
  clear requires evidence, but an outbox quarantine is outside the sync rule.
  Critical incidents stay critical until cleared. Escalation is delivery only.
- SMTP, webhooks, Home Assistant and push stay deferred. Bench Wiring entries
  have no instrument access of their own; they summarize saved records.
- Existing records without an arrival timestamp reuse occurrence time or the
  available completion time. Legacy simulation labels use current manifest or
  binding information. Keep separate broker, IDs, Hub and database for tests.
  Do not point a simulator at a real broker. No distinct reservoir entity,
  general causation graph, per-user preferences or several rule sets yet.
- Journal catalog describes families, not a closed list of every legacy
  suffix. Some technical codes remain visible. Dashboard inbox and attempts
  show the latest page. Quiet hours and cooldown apply to Telegram.
  No external rate-limit certification, delivery-provider outage timing
  benchmark, full MQTT replay matrix or disconnected network endurance run.
- Existing control, policy, camera, update and simulator tests remain useful
  but do not establish end-to-end notification behavior for every producer.
  A database outage can lose observer-only facts. SQLite is shared with
  ingestion. No independent storage guarantee or hard real-time claim.
