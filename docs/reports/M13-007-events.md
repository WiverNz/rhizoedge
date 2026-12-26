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
| Hub | hub.started, notification.failed | Best effort startup and terminal failure. No recursive delivery |
| Bench Wiring | bench.compared | Typed integration hook only. A collector must bind a saved measurement, verdict and limits to the exact walkthrough revision and step. No instrument access or automatic confirmation |

The SQLite view is a live projection. Original retention and edits of domain
records still apply. Existing audit, annotation timeline, diagnostic logs,
MQTT v1, Cloud outbox and PostgreSQL projections keep their responsibilities.
No schema or memory changes on a Node. Cloud receives the previously supported
domain history only. Hub owns all new delivery, read and acknowledgement state.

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

Journal pages descend by occurrence and ID. Pass the last occurred_at as
before and last id as cursor together. Default 50, maximum 500. JSON and
format=csv export the filtered page. Refresh the first page for late arrivals.
Search excludes secret-bearing details. Dashboard reuses Live polling.

## Storage and delivery

The prototype baseline adds event_journal, observer_nodes and observer_plants
views, observer_events, observer_streams, alert_episodes, notifications,
notification_settings and notification_log tables. Apply through the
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
(in the Hub data volume on Docker), separate from SQLite. Back it up privately.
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
Cloud schema was unchanged.

## Open work and limits

- No new hardware prerequisites. Dedicated alerts for pump delivery, power,
  actuator permit, watchdog, per-interface diagnostics and low or contradictory
  tank contacts remain open. No alerts for unsupported biology, inferred
  failures, backup jobs or AI. Bench procedure marks have no automatic importer.
- Polls can miss short states between passes. Event history can still show
  domain transitions. An observed clear requires evidence, but an outbox
  quarantine is outside the sync rule. Critical incidents stay critical until
  cleared. Reminders are bounded, without time-based severity escalation.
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
