# HTTP API Boundaries

Two HTTP surfaces exist: the **Hub REST API** (local operations, consumed by
the UI) and the **Cloud API** (event ingestion and historical reads). This
document defines both, and - more importantly - what neither is allowed to do.

---

## 1. The boundary rule

```text
UI → Hub REST API → domain safety gate → MQTT command → node veto → pump
```

**Every actuation request MUST pass through the domain safety gate.** There is
no endpoint, parameter, header, or debug mode that bypasses it. An HTTP handler
that publishes MQTT directly is a defect against
[ADR-006](../adr/006-irrigation-state-machine-ownership.md).

The UI has no MQTT client dependency, so the shortcut does not compile
([ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md)).

---

## 2. Hub REST API

Base: `http://{hub}:8080/api/v1`
Bind: `127.0.0.1:8080` by default; a LAN address is an explicit configuration
choice. No authentication in V1 - the network is the boundary
([ADR-011](../adr/011-configuration-and-secrets-model.md) §5).

Content type `application/json`. Timestamps are RFC 3339 with `Z`.

### 2.1 Conventions

**Errors** use a consistent envelope:

```json
{
  "error": {
    "code": "safety_lockout",
    "message": "Watering is blocked: leak detected",
    "details": { "reason": "leak", "since": "2026-08-25T09:12:00Z" }
  }
}
```

| Status | Meaning |
| --- | --- |
| 200 | success |
| 201 | resource created |
| 202 | command accepted and published; the result is asynchronous |
| 400 | malformed request |
| 404 | unknown resource |
| **409** | **refused by a safety rule or a state conflict** |
| 422 | semantically invalid (e.g. a profile that fails validation) |
| 503 | the controller is not ready (see `/health/ready`) |

**409 is the safety response.** It carries the structured lockout reason so the
UI can explain *why* rather than showing a generic failure. It is not an error
in the system; it is the system working.

### 2.2 Health and metrics

```text
GET /health/live       200 while the process is running and no task has panicked
GET /health/ready      200 only when migrations applied, MQTT connected, and the
                       control loop ticked within 3 intervals; body lists checks
GET /metrics           Prometheus text format
```

Cloud reachability is deliberately **not** a readiness input (SAFETY-008).

### 2.3 Nodes

```text
GET  /api/v1/hub
PATCH /api/v1/hub                            { "name": "Home" }
GET  /api/v1/nodes
GET  /api/v1/nodes/{node_id}
PATCH /api/v1/nodes/{node_id}            { "name": "Window sill node" }
PATCH /api/v1/nodes/{node_id}/components/{component_id}   { "name": "Basil probe" }
GET  /api/v1/nodes/{node_id}/events?since=&limit=
PUT  /api/v1/nodes/{node_id}/config      → 202, bumps config_version
POST /api/v1/nodes/{node_id}/commands/tare       → 202
POST /api/v1/nodes/{node_id}/commands/calibrate  { "run_seconds": 10 } → 202
```

`GET /api/v1/nodes/{id}`:

```json
{
  "node_id": "node-01",
  "name": "Window sill node",
  "status": "online",
  "firmware_version": "0.1.0",
  "clock_synced": true,
  "last_seen_at": "2026-08-25T11:30:00Z",
  "sample_age_seconds": 42,
  "connectivity": "connected",
  "power_mode": "battery",
  "wake_interval_seconds": 900,
  "expected_wake_at": "2026-08-25T11:45:00Z",
  "missed_wake_count": 0,
  "config": {
    "desired_version": 7,
    "applied_version": 7,
    "drift": false
  },
  "limits": { "max_run_seconds": 20, "max_ml_per_run": 80.0, "max_daily_ml": 500.0 },
  "sensors": {
    "soil":  { "present": true, "healthy": true },
    "tank":  { "present": true, "healthy": true },
    "leak":  { "present": true, "healthy": true },
    "weight":{ "present": false, "healthy": true }
  }
}
```

`PATCH` changes the **custom name only**. `hub_id`, `node_id` and component IDs
are immutable - changing one would orphan history
([ADR-012](../adr/012-node-identity-and-provisioning.md),
[ADR-024](../adr/024-hubs-nodes-and-names.md)).

- `name` is required. `null` or an empty text removes the name. Spaces at the ends
  are removed. More than 60 characters, control characters and characters that
  change text direction are `422 invalid_name`.
- Only a Component the Node has declared can be named, otherwise
  `404 component_not_found`.
- `GET /hub` returns `hub_id`, `name` and `hub_version`. `GET /nodes` contains the
  same object as `hub`, each entry of `capabilities` has a `name`, and the overview has
  `hub_name`.
- A browser needs an allowed origin, as for annotations.

`connectivity` is one of `connected`, `sleeping`, `isolated`, or `reconciling`
([connectivity-modes.md](../architecture/connectivity-modes.md) §1b). It is
**derived at read time**, never stored, for the same reason `sample_age_seconds`
is.

`expected_wake_at` is present only while `connectivity` is `sleeping`, and is
computed from the **Hub's** `received_at` for the sleep announcement plus the
announced `wake_interval_seconds`. Every other state reports `null`, including a
Node that has just woken and one that went overdue: a wake instant that has
already been missed is not an expectation. A Node past its window derives
`isolated` - never `sleeping` (SAFETY-021).

The deadline is re-checked on **every read**, so an overdue sleeper reports
`isolated` whether or not the liveness timer has run. `missed_wake_count` is the
one stored half, because it counts events rather than describing the present, and
it may therefore still be zero on the first read after a missed wake.

`power_mode` is `always_on` or `battery`. M5-019 added the
`node.config.power` block the Hub will publish, but **nothing publishes Node
configuration yet** - the config publisher is M6's - so the field's source is
still the Node's own `power` declaration on `node.status`: `battery` while the Node declares it, `always_on` on any
other explicit declaration, and unchanged when a status carries no `power` block
at all. `wake_interval_seconds` is the interval of the most recent accepted sleep
announcement and is cleared when the Node stops declaring battery mode. Neither
field is a safety input, and neither widens the freshness threshold the
irrigation gate uses (SAFETY-005).

#### Hardware management

| Route | Purpose |
| --- | --- |
| `GET /hub/status` | Hub state, uptime, broker, database, disk, counts and problems |
| `GET /hardware/nodes?q=&state=&board=&sort=&offset=&limit=` | Every registered Node, filtered on the Hub, in pages |
| `GET /hardware/nodes/{id}` | One Node with its Components, readings, problems and actions |
| `GET /hardware/catalog` | The hardware catalog built into the Hub, with how often each item is set up, detected and drawn |
| `GET /hardware/catalog/{id}` | One item: entry, `details` from Bench Wiring or `null`, what it works with and where it is used |
| `GET /hardware/parts`, `GET` and `PUT /hardware/parts/{type}` | Descriptions of parts by Bench Wiring type, for display only |
| `PUT /hardware/nodes/{id}/wiring` | Replaces the drawing of a Node's wiring, shown as `wiring` in `GET /hardware/nodes/{id}` |
| `POST /hardware/nodes/{id}/wiring/checked` | `{"revision"}`: still current. `{"problem"}`: `drawing_missing` or `drawing_unusable`. `409` without that drawing |
| `GET /hardware/pictures`, `GET` and `PUT /hardware/pictures/{type}` | SVG pictures of parts by Bench Wiring type, up to 512 KiB each |
| `GET /nodes/{id}/commands` | Command history with results |
| `PUT /nodes/{id}/telemetry-interval` | Reporting interval. Like `/power`, it leaves the pump disabled |
| `GET /audit?node=&limit=` | Changes asked for through this API, refused ones included |
| `GET /activity?node=&component=&plant=&kind=&operation=&result=&from=&to=&q=&limit=&before=` | One log of changes, Node events, plant events, commands and rejected messages, newest first. `next` is the `before` of the next page. `kind` is `user`, `hub`, `node` or `error` |

- A drawing and its pictures are for display only. The dashboard can read them and not
  write them. Repeated looks and pictures are not in the change log, a new drawing is.
- `state` is `online`, `sleeping` or `offline`, and `faulted` is separate, so counts may
  add up to more than the total. A silent Node stays in the list.
- Each entry of `actions` has `available` and a `reason` code when it is not. Clients
  offer nothing else. The Hub refuses an undeclared command with
  `409 command_unsupported`.
- A command is `pending`, `queued`, `executing`, `completed`, `rejected`, `expired` or
  `failed`. A Node answers once, so there is no separate "acknowledged". `expired` with
  `no_answer` means that the result is late and the volume unknown. The command stays
  open inside the Hub, which sends no further dose to that plant.
- `Idempotency-Key` works on every write. A repeat gets the first answer. If that is
  not known, `409 outcome_unknown`, and nothing runs again. Keys live 7 days.
- A change that cannot be recorded is refused, except a pump stop. The record names the
  page or program, not a person, because there are no accounts (M14-012). The last
  20,000 entries stay. Annotations keep their own history.

#### Measurement series and event timeline

`series` covers its whole window or says what is missing. It reads samples, 1 minute or
15 minute summaries, whichever fits the window, and returns at most about 720 points per
stream with mean, minimum and maximum. `complete_from` is set only if retention deleted
history inside the window. `coarser` lists parts where only summaries are left.
`first_sample_at` tells time without data from lost data. The export writes summaries for
expired samples, with `resolution_seconds`, `samples`, `min` and `max` in the last columns.

Both contain every numeric quantity the Node has sent, also one this version does not
know. Each stream names its `kind` and `unit`. Yes-or-no kinds such as `leak_state` have
no line and are left out.

`measurements/history` still returns raw rows for at most 24 hours. Its limit counts rows
of all quantities together and is now 30,000, enough for a day of one sensor at 10
seconds. A longer answer is cut at a whole reading and `complete_from` gives its start.

| Route | Purpose |
| --- | --- |
| `GET /nodes/{id}/measurements/series` | Reduced series of every numeric quantity with gaps, faults and Node events |
| `GET /nodes/{id}/measurements/export` | Every stored numeric sample as CSV |
| `GET /nodes/{id}/timeline` | Annotations and reported pump runs, at most 500 of each |
| `GET /nodes/{id}/timeline/export` | The same and Node events as CSV |
| `GET /storage` | Database size, retention, progress and expected growth |
| `GET /event-types` | Registry of event types with labels, categories, groups, icons and details |
| `POST /nodes/{id}/annotations` | Record an event by hand |
| `GET`, `PUT`, `DELETE /nodes/{id}/annotations/{annotation_id}` | Read with history, replace, delete |

The four series and timeline routes take `minutes`, or RFC 3339 `start` and `end`,
for at most 3600 days. `PUT` and `DELETE` name the `revision` they replace and get
`409 revision_conflict` if it is no longer current. A client may choose the UUID
in `POST`, so a retry stores one event.

`type` must be a recordable entry of the registry, and `details` an object with the
optional details of that type. An unknown type or detail is `422 invalid_annotation`.
Clients show a type they do not know by its `label` and treat an unknown `category` or
`icon` as a plain one.

Node events in `series` keep their stored `kind` and add `type`, `category` and
`icon` from the registry. Categories are `node_lifecycle` (start, restart,
shutdown, sleep, wake), `connectivity` (connected, connection lost, stale,
isolated) and `recovery` (history reconciled or unavailable). `offline` is a lost
connection, never lost power; only an offline status the Node sent with reason
`shutdown` is typed `node_shutdown`. A restart's `detail.reason` is the Node's
own wake reason (`cold_boot`, `watchdog`, `timer`, `external`) when it reported
one. `GET /event-types` also lists `groups`, each naming its categories, for
coarser filters. Hourly `reconciling` rows are not timeline events and stay out.

In SQL, the view `events_by_category` lists Node events, annotations and pump
runs with `type`, `category` and `category_group`; the Hub rewrites the table
`event_types` from the registry at every start, so it never drifts from the code.

A request never sets `origin` or `verification`. A user's event is
`user_reported`. A detector's event stays `suspected` until a user classifies it
(`user_confirmed`) or dismisses it, and cannot be deleted. Pump runs and Node
events are `403 event_immutable`. Writes from a browser page need an allowlisted
origin, or the origin of this host under an address or `localhost`. No route here
can reach a command, a pump or a measurement.

### 2.4 Plants

```text
GET    /api/v1/plants
POST   /api/v1/plants
GET    /api/v1/plants/{plant_id}
PATCH  /api/v1/plants/{plant_id}
DELETE /api/v1/plants/{plant_id}
GET    /api/v1/plants/{plant_id}/measurements?from=&to=&resolution=
GET    /api/v1/plants/{plant_id}/recommendation
GET    /api/v1/plants/{plant_id}/watering-events?from=&to=&limit=
```

`GET /api/v1/plants/{id}`:

```json
{
  "plant_id": "monstera-01",
  "name": "Monstera",
  "species": "Monstera deliciosa",
  "node_id": "node-01",
  "profile_id": "monstera_default",
  "state": "Healthy",
  "irrigation_state": "Normal",
  "auto_watering_enabled": true,
  "lockout": null,
  "lockouts": [],
  "latest": {
    "measured_at": "2026-08-25T11:30:00Z",
    "age_seconds": 42,
    "moisture_vwc": 34.1,
    "soil_temperature_c": 21.8,
    "ec_us_cm": 920,
    "pot_weight_g": 5312.4,
    "tank_level_percent": 72.0,
    "leak_detected": false
  },
  "water_budget": {
    "delivered_last_24h_ml": 80.0,
    "max_daily_ml": 300.0,
    "remaining_ml": 220.0
  },
  "last_watering": {
    "completed_at": "2026-08-21T08:14:00Z",
    "mode": "automatic",
    "delivered_ml": 40.0
  }
}
```

A locked-out plant carries:

```json
"lockout": {
  "reason": "leak",
  "since": "2026-08-25T09:12:00Z",
  "clearable": false,
  "message": "Leak detected. Watering is disabled until the leak is resolved and reset manually."
}
```

`clearable: false` means the condition must physically resolve first; the UI
renders no clear button in that case.

`lockout` is a **one-reason summary**, kept for existing clients. What actually
refuses watering is every recorded lockout, listed in `lockouts` - also on each
entry of `GET /api/v1/plants` and `GET /api/v1/overview`:

```json
"lockouts": [
  { "reason": "leak", "kind": "latch", "since": "2026-08-25T09:12:00Z",
    "hold_until": null, "operator_clearable": true, "recognised": true },
  { "reason": "flood_v9", "kind": "latch", "since": "2026-08-20T06:00:00Z",
    "hold_until": null, "operator_clearable": true, "recognised": false },
  { "reason": "uncertain", "kind": "hold", "since": "2026-08-25T09:30:00Z",
    "hold_until": "2026-08-25T15:30:00Z", "operator_clearable": false, "recognised": true }
]
```

- **Order is display order**, never write order: latches by rank (`leak`,
  `pump_fault`, `no_delivery_detected`, `unconfirmed_dose`, `max_doses_reached`, then any name the
  Hub does not recognise), then holds; ties by name.
- A **latch** stays until an operator clears that one reason. A **hold** ends
  at `hold_until` and cannot be cleared; an expired hold is not listed.
- `recognised: false` marks a stored name this Hub does not know - typically
  carried over from an older database. It still refuses watering, and is
  cleared by sending that exact name.
- Derived conditions (stale data, tank low, a silent sensor) are never listed:
  they are re-evaluated on every pass and show in `lockout` and in the
  recommendation's `blocked_by`.

### 2.5 Recommendation

```text
GET /api/v1/plants/{plant_id}/recommendation
```

```json
{
  "recommendation": "water",
  "recommended_ml": 40.0,
  "confidence": 0.87,
  "reasons": [
    { "code": "moisture_below_target", "vwc": 24.1, "target_min": 28.0 },
    { "code": "dry_for", "minutes": 42, "required": 30 },
    { "code": "last_watering", "hours_ago": 148.2 }
  ],
  "blocked_by": null,
  "evaluated_at": "2026-08-25T11:30:00Z"
}
```

`recommendation` ∈ `water | no_water | blocked`. When `blocked`, `blocked_by`
carries the lockout. Reasons are structured, not prose, so the UI renders them
and tests assert on them ([ADR-006](../adr/006-irrigation-state-machine-ownership.md)).

### 2.6 Watering actions - the safety-critical endpoints

```text
POST /api/v1/plants/{plant_id}/water
     { "ml": 30.0, "mode": "manual" }        mode ∈ manual | recommended
```

Behaviour:

1. Load plant, profile, and irrigation state.
2. Run the domain safety gate. `manual` skips only the `SensorFault` and
   `StaleData` checks; every other check applies
   ([ADR-006](../adr/006-irrigation-state-machine-ownership.md)).
3. On refusal → **409** with the lockout reason. There is no override parameter.
4. On acceptance → persist the command, publish MQTT, return **202**:

```json
{
  "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304050",
  "status": "issued",
  "requested_ml": 30.0,
  "expires_at": "2026-08-25T11:32:00Z"
}
```

The result is asynchronous. The caller polls the command or the plant.

#### A sleeping Node: `pending_for_node_wake`

A battery Node is reachable for a few seconds per wake interval. Publishing to
it immediately would deliver a command whose TTL expired while it slept, so the
Hub instead persists an **intent** and mints the command at the next wake, after
re-running the full safety gate against current inputs
([ADR-018](../adr/018-battery-and-deep-sleep-node-mode.md) §3).

```json
{
  "intent_id": "018fd7c9-8a11-7003-b21c-5e7f80112233",
  "status": "pending_for_node_wake",
  "requested_ml": 30.0,
  "expected_delivery_after": "2026-08-25T11:45:00Z",
  "intent_expires_at": "2026-08-25T12:15:00Z"
}
```

Still **202**, and deliberately a different shape. **There is no `command_id`**,
because no command exists yet - the field is *absent* rather than null, so a
client that reads it unconditionally fails loudly instead of polling a null id.
`pending_for_node_wake` and `sent` are distinct states and must be presented
distinctly (M12-018); a pending dose is never rendered as sent.

Intent states: `pending_for_node_wake` → `sent` | `refused` |
`expired_before_wake`. On delivery the intent gains the `command_id` that was
allocated at that moment, so a caller can follow the handover.

Two expiries, deliberately separate. `intent_expires_at` is the Hub's clock and
bounds how long it will keep trying; the wire TTL is unchanged at 120 s and is
what the Node validates (SAFETY-002). `intent_expires_at` never reaches a
Node.

**At most one open water intent per plant.** A second request while one is
pending returns **409** naming the pending intent, so an impatient operator
cannot queue several doses that all deliver at one wake. There is no parameter
that wakes a Node, expedites a dose, or overrides any of this.

```text
GET  /api/v1/intents/{intent_id}
GET  /api/v1/commands/{command_id}
POST /api/v1/plants/{plant_id}/auto-watering/enable
POST /api/v1/plants/{plant_id}/auto-watering/disable
POST /api/v1/plants/{plant_id}/lockout/clear     { "reason": "leak" }
```

`lockout/clear` requires the condition to have physically cleared. Attempting to
clear a still-active leak returns 409. This is the explicit reset SAFETY-003
requires.

A plant may carry several recorded lockouts at once - independent latches
(`leak`, `pump_fault`, `no_delivery_detected`, `unconfirmed_dose`, `max_doses_reached`, or an
unrecognised stored name) and time-bounded holds (`uncertain` after a forward
clock step, `clock_unsynced`). One request clears **exactly one latch**, named by
its stored reason; every other latch and hold is untouched and keeps refusing.
For `unconfirmed_dose` the request means that a person looked at the pot: the command is
closed. An automatic dose stays counted in full. For `leak`, the latest reading on the bound leak stream must be `ok`, dry, and
fresh, checked inside the same write transaction that removes the latch. A hold
is never an operator's to clear: naming one returns **409 `hold_not_clearable`**
with its `hold_until`, and it ends at its deadline. Naming a reason the plant is
not locked by - never recorded, already cleared, or a typo - returns **409
`not_locked_out`** with `details.lockouts` listing what is recorded; it clears
nothing in its place. (An earlier `wrong_reason` code is retired.)

A successful clear answers with what still refuses watering:

```json
{ "plant_id": "monstera-01", "cleared": "leak", "cleared_at": "2026-08-25T10:02:00Z",
  "remaining": [ { "reason": "uncertain", "kind": "hold", "...": "..." } ] }
```

`remaining: []` is the only answer that means nothing is recorded; watering may
still be refused by a derived condition, which the next `POST /water` reports.

### 2.7 Profiles

```text
GET   /api/v1/profiles
POST  /api/v1/profiles
GET   /api/v1/profiles/{profile_id}
PUT   /api/v1/profiles/{profile_id}
```

Validation failures return **422** with the specific violated rule - for example
`dose_ml (200) exceeds the node hard limit FIRMWARE_MAX_ML_PER_RUN (80)`.
Values are rejected, never silently clamped
([ADR-011](../adr/011-configuration-and-secrets-model.md)).

### 2.8 Overview and sync status

```text
GET /api/v1/overview
```

One composite response for the UI dashboard - the single permitted
UI-shaped endpoint:

```json
{
  "hub_id": "home-01",
  "plants": [ /* summary per plant */ ],
  "nodes_online": 1,
  "nodes_offline": 0,
  "plants_locked_out": 0,
  "cloud": {
    "enabled": true,
    "reachable": false,
    "pending_events": 1423,
    "last_success_at": "2026-08-25T08:02:11Z"
  },
  "control_loop": { "last_tick_at": "2026-08-25T11:30:12Z", "healthy": true }
}
```

```text
GET /api/v1/sync/status
GET /api/v1/sync/quarantined?limit=
GET /api/v1/quarantined-messages?limit=
```

### 2.8a What the owner adds (PRD 132)

```text
GET    /api/v1/photos?subject_kind=&subject_id=        POST (raw image body, up to 15 MB)
PATCH  /api/v1/photos/{id}        DELETE /api/v1/photos/{id}
PUT    /api/v1/photos/{id}/image  GET    /api/v1/photos/{id}/full|thumb
GET|POST /api/v1/species          GET|PATCH|DELETE /api/v1/species/{id}
PATCH  /api/v1/plants/{id}/details
GET|POST /api/v1/hardware/models  GET|PUT|DELETE /api/v1/hardware/models/{id}
GET    /api/v1/equipment/categories
GET|POST /api/v1/equipment        GET|PUT|DELETE /api/v1/equipment/{id}
GET|PUT  /api/v1/hardware/nodes/{id}/layout
GET|PUT  /api/v1/nodes/{id}/components/plan
POST   /api/v1/nodes/{id}/components/plan/apply|rollback|discard
PUT|DELETE /api/v1/nodes/{id}/components/{component_id}/service
```

`GET /api/v1/sync/status` also reports `state` (`off`, `ok`, `syncing`,
`unreachable`), `last_contact_at`, `last_error` and the photo counts.

A photo upload is recorded in the change log by its size only. `apply` refuses
a plan with errors (422) and publishes nothing; it sends only monitoring
peripherals, to a Node that lists `config.peripherals`, with the pump off.
Only sensors can be taken out of service.

`apply`, `rollback` and `discard` take `{"revision": n}`, the plan revision the
request was made against (0 when no plan is stored); a plan saved since answers
409 `plan_changed` with the current revision, and nothing is sent or changed.
A `rollback` is a replacement: when the Node needs nothing to hold the
confirmed setup it withdraws an unapplied hardware change as `discard` does (its
versions are superseded and a newer version without it replaces the retained
message); otherwise the block it sends replaces the pending one, never merged
with it. `PUT .../components/plan` and `POST .../restore` answer with the plan
view and `saved_revision`, the revision that request committed; a client applies
that one, not the view's `revision`, which may already be another save's.

### 2.9 CORS

Disabled by default. `RHIZO_HUB__API__CORS_ALLOWED_ORIGINS` enables specific
origins. This exists so a browser-hosted frontend can be added later without
Hub changes ([ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md));
V1 ships with it off.

---

## 3. Cloud API

Base: `http://{cloud}:8081/api/v1`

### 3.1 Ingestion

```text
POST /api/v1/hubs/{hub_id}/events
```

```json
{ "events": [ { "event_id": "018f…", "kind": "measurement.soil", "occurred_at": "…", "payload": { } } ] }
```

Response - **200 with per-event results, even on partial failure**:

```json
{
  "results": [
    { "event_id": "018f…20", "status": "accepted" },
    { "event_id": "018f…21", "status": "duplicate" },
    { "event_id": "018f…22", "status": "rejected", "error": "unknown kind" }
  ]
}
```

- `duplicate` is a **success**; the Hub marks the event synced.
- `rejected` quarantines that one event; the batch proceeds.
- 4xx only for a malformed request envelope; 5xx for genuine server faults.

Maximum batch size 500 events, 5 MiB. See
[ADR-005](../adr/005-cloud-event-model-and-idempotency.md).

### 3.2 Reads

```text
GET /api/v1/hubs
GET /api/v1/hubs/{hub_id}/nodes
GET /api/v1/hubs/{hub_id}/plants
GET /api/v1/hubs/{hub_id}/plants/{plant_id}/measurements?from=&to=&resolution=
GET /api/v1/hubs/{hub_id}/plants/{plant_id}/watering-events
GET /health/live   /health/ready   /metrics
```

### 3.2a Plant photos (PRD 132)

```text
PUT    /api/v1/hubs/{hub_id}/photos/{photo_id}     JPEG body, x-rhizo-sha256, -plant-id, -taken-at, -size
DELETE /api/v1/hubs/{hub_id}/photos/{photo_id}
GET    /api/v1/hubs/{hub_id}/photos/{photo_id}
GET    /api/v1/hubs/{hub_id}/plants/{plant_id}/photos
```

With `RHIZO_CLOUD__API_TOKEN` set, every route under `/api/v1` (events,
reads and photos) asks for `Authorization: Bearer`; only `/health/*` and
`/metrics` do not ([ADR-028](../adr/028-cryptography-and-post-quantum-readiness.md)). The Cloud stores only a whole JPEG whose SHA-256
matches. The same photo with the same checksum again is a duplicate. A deletion
keeps a tombstone, and a later upload of that photo gets 410. The Hub sends
photos only over HTTPS, or over HTTP inside the local network.

### 3.3 What the Cloud API MUST NOT have

- **No command endpoints.** The cloud cannot water anything.
- **No configuration write endpoints.** The cloud pushes no desired state in V1
  ([ADR-003](../adr/003-hub-first-ownership-model.md)).
- **No endpoint the Hub polls for instructions.** The Hub→cloud relationship
  is write-only plus acknowledgement.

These absences are the architecture. An endpoint added here would move the
system from Hub-first to cloud-influenced, and would require revisiting
SAFETY-008 and SAFETY-009.

---

## 4. Pagination and time ranges

Time-series endpoints accept `from`, `to` (RFC 3339), and `limit` (default 500,
max 5000). `resolution` ∈ `raw | minute | hour | day` selects server-side
downsampling; `raw` is capped at 5000 points so a year-long request cannot
exhaust memory.

List endpoints use cursor pagination:

```json
{ "items": [ ], "next_cursor": "eyJ0IjoxNzU2MTIxNDAwMDAwfQ" }
```

---

## 5. Versioning

The URL carries `/api/v1`. Additive changes (new fields, new endpoints) happen
within v1; clients ignore unknown fields. Removals, renames, and semantic
changes require `/api/v2`. Same discipline as the MQTT contract
([versioning-policy.md](versioning-policy.md)).
