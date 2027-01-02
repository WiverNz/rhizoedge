# PRD 120 - Rust UI (Tauri + Leptos Desktop Application)

## Prototype scope - supersession, 2026-11-22

M12 is **READY** against the existing M6 REST API, independently of full
M11 completion. Build a minimal single-plant interface on the development host
using the existing Rust UI decision. Show measurements and age/health, configure
bindings/thresholds and watering limits, manually water or stop, and display
refusals/faults and connection loss. Enable automation only with the limits visible.
The UI never bypasses Hub or talks directly to MQTT/hardware.

M12-001/002/003/004/006/008/010/013/014/019 form the prototype slice. Keep editors
and views minimal. Rich Node views, charts, cloud/offline history, fleet/sleep
presentation, installers and multi-platform UI CI (other issues) are deferred,
not passed. Detailed full-UI requirements below remain backlog reference; they
do not gate the minimal exit.

See [ROADMAP](../../ROADMAP.md) and [testing policy](../testing/strategy.md).

**Milestone:** M12 · **Status:** READY · **Depends on:** Existing M6 REST API

> **Revised 2026-08-26.** The UI must now let an operator understand and edit
> **per-plant configuration** and see **offline autonomy** honestly. Issues
> M12-013…M12-016 were added.
>
> New surfaces: sensor bindings and their roles; per-measurement target, warning,
> and critical bands; stale limits; offline automation enable/disable with its
> bounds; policy version and applied version with drift; connectivity mode;
> last-known sensor state; and reconciled offline events including gaps.
>
> Two presentation rules are safety-relevant rather than cosmetic:
>
> - **Charts render gaps as gaps.** Interpolating across four missing hours tells
>   the operator the plant was fine when the truth is that nobody knows.
> - **A monitoring-only plant shows no watering UI at all** - not disabled
>   controls, which suggest water is possible (SAFETY-018).
>
> Unchanged: the UI sends every change through the Hub API, has no MQTT
> dependency, duplicates no safety evaluation, and offers no override control.
> **Grafana does not replace this UI** - it is an optional engineering dashboard
> ([ADR-010](../adr/010-observability-strategy.md)), and a chart cannot express a
> safety refusal or what will clear it.

## Summary

A native desktop application - Tauri 2 shell, Leptos CSR frontend, no Node.js -
that shows plant state, history, recommendations, and safety lockouts, and lets
the operator water manually and toggle automation. It is a thin HTTP client of
the Hub.

## Problem

Until M12 the system is operated with `curl` and `sqlite3`. That is fine for
development and useless for the actual goal: a person deciding whether to trust
this thing with a plant. Trust comes from seeing what the system believes and
why - particularly why it refused to do something.

## Goals

1. A native desktop app with no JavaScript toolchain anywhere.
2. Current state and history for every plant and Node.
3. Recommendations with their reasons rendered legibly.
4. Manual watering and automation toggles that cannot bypass safety.
5. Lockouts shown prominently with their reason and what clears them.
6. Hub and cloud health, including pending sync.

## Non-goals

- **A web frontend.** The API is kept CORS-capable so one could be added later,
  but building it is out of V1 scope
  ([ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md)).
- Remote access. The app talks to a LAN address; there is no auth and no
  Internet path. Stated as a known limitation.
- Any business logic in the UI. If the UI is deleted, the system behaves
  identically - that is the correctness test for "thin".
- Mobile.
- Editing anything the API does not expose.

## User/system flows

**Daily check:**

```text
open app → overview: every plant, state, moisture, next estimate,
           any lockout, cloud sync status
        → click a plant → charts, history, recommendation with reasons
```

**Manual watering:**

```text
click "Water 30 ml" → POST /plants/{id}/water
   200/202 → "Command sent" → poll → "Delivered 30 ml"
   409     → render the lockout reason and what clears it
             - there is NO override control
```

**Enabling automation:**

```text
toggle → confirmation dialog showing the profile's dose, daily cap,
         and cooldown → POST /auto-watering/enable
```

The confirmation is deliberate: enabling automation is the moment a person hands
a pump to a program, and the limits should be visible at that moment.

## Functional requirements

### Stack

| ID | Requirement |
| --- | --- |
| F-120-01 | Tauri 2, Cargo workflow (`cargo tauri dev` / `build`) - **no `npm`, no `package.json`** |
| F-120-02 | Leptos CSR compiled to `wasm32-unknown-unknown`, bundled by Trunk |
| F-120-03 | No SSR - there is no server to render on |
| F-120-04 | WebView2 on Windows via Tauri's standard integration; no custom host |
| F-120-05 | Own Cargo workspace, excluded from the root |
| F-120-06 | The Tauri Rust side depends on **no** Rhizo crate except a shared API DTO crate |

### Views

| ID | Requirement |
| --- | --- |
| F-120-10 | Overview: plants, states, latest moisture, lockouts, Node online count, cloud sync |
| F-120-11 | Plant detail: current values, state, recommendation with reasons, water budget, last watering |
| F-120-12 | Charts: moisture, EC, weight over selectable ranges, with the target band shaded and watering events marked |
| F-120-13 | Watering history with mode, requested, delivered, and status |
| F-120-47 | [Weekly report](../issues/M12/007-implement-charts.md#daily-averages-and-weekly-report) with total water applied across plants and per plant, average water per day, and daily and weekly summaries of temperature, humidity and soil moisture. Show gaps and distinguish estimates from measurements. |
| F-120-14 | Node page: online state, firmware, sample age, sensor health, config drift, hard limits |
| F-120-15 | Profile editor with **client-side validation mirroring the server's**, and server 422 errors rendered specifically |
| F-120-16 | Events view: Node events with severity |
| F-120-17 | Sync view: pending count, last success, quarantined events |
| F-120-18 | Binding editor supports sensor roles and only declared capabilities; an optional actuator binding makes monitoring-only plants first class |
| F-120-19 | Per-measurement policies expose target, warning, critical, freshness, hysteresis, and confirmation settings without treating alert bands as actuation rules |

### Safety presentation

| ID | Requirement |
| --- | --- |
| F-120-20 | An active lockout is the **most prominent element** on the plant view |
| F-120-21 | The reason is rendered in plain language plus what will clear it |
| F-120-22 | `clearable: false` renders **no** clear button |
| F-120-23 | A 409 from any action renders the specific reason, never a generic failure |
| F-120-24 | **No override, force, or advanced control exists anywhere in the UI** |
| F-120-25 | Automation toggle shows dose, daily cap, and cooldown before enabling |
| F-120-26 | Stale data is shown as stale - a greyed value with its age, never a fresh-looking number |
| F-120-27 | The manual/automatic privilege difference is explained where it matters (manual works with a faulty sensor; nothing works during a leak) |
| F-120-40 | A **sleeping** Node is rendered as a normal operating state - "Sleeping - next wake expected around 14:45" - with no error colour, warning icon, or offline treatment |
| F-120-41 | An **overdue** sleeper is rendered as "Offline unexpectedly" with its missed-wake count and how long it has been overdue; the two treatments are visually distinct, not one treatment with different words |
| F-120-42 | A held dose renders as "Pending until Node wakes" with the expected delivery time - **never a spinner, never "sent"** - and the delay is stated on the control **before** the request, not after |
| F-120-43 | A second water request renders the 409 as "a dose is already waiting for this plant", not as a generic failure; `expired_before_wake` and `refused` appear in history with their reason |
| F-120-44 | Last-known readings for a sleeping Node are shown greyed with their age, since data a few minutes old is normal here rather than suspect (F-120-26's treatment, applied) |
| F-120-45 | **No control wakes a Node, expedites a dose, or cancels an intent.** The first two have no mechanism; the third is an open question in [PRD 060](060-irrigation-control-and-safety.md) |
| F-120-46 | A monitoring-only **battery** plant shows no watering control at all - F-120-24 and SAFETY-018 re-verified for a Node class that makes the case common |

### Technical

| ID | Requirement |
| --- | --- |
| F-120-30 | Polling every 5 s for the open view; no WebSockets |
| F-120-31 | Charts are inline SVG generated in Leptos - **no JS charting library** |
| F-120-32 | Hub base URL configurable and persisted |
| F-120-33 | Connection loss shows a clear banner and stops silently retrying forever |
| F-120-34 | No MQTT client dependency - the shortcut must not compile |
| F-120-35 | Connectivity shows connected/isolated/reconciling, desired/applied offline-policy versions, and whether autonomous control is enabled |
| F-120-36 | Keep offline events and history gaps visible. Only [short telemetry silences](../issues/M12/007-implement-charts.md#implementation-notes) may show dashed, labelled estimates. |
| F-120-37 | A monitoring-only plant renders no watering controls |

### Creating a plant from a species preset (M12-017)

```text
1. Operator starts a new plant and searches a species by name or synonym.
2. Selects one, then "Use recommended settings".
3. A review screen shows every generated value BEFORE anything is written,
   each field editable in place, each labelled with where it came from:
   a figure a source stated, or a starting value Rhizo derived.
   The catalogue version, source, and licence are on the same screen.
4. Operator edits what they disagree with and confirms. One write happens here.
5. Automation is still off. Enabling it stays a separate deliberate act.

"Configure manually" is available at step 1 as an equal path, not as a way out
of the preset flow.
```

The review step is the feature, not a courtesy. Some preset values are Rhizo's
interpretation rather than anything a source stated, and the difference is shown
**in words** - "Rhizo starting value, derived from a moderate moisture
preference" rather than an asterisk. This is the one screen where that
distinction changes what an operator does, and the edit they make is better
informed than the catalogue's guess.

The wording is deliberate: "recommended", never "optimal" or "correct". The
catalogue does not know the pot, the room, the window, or the season.

Nothing in this flow waters anything, and the no-override prohibition is
unchanged by it.

## Interfaces

Consumes the Hub REST API
([http-api-boundaries.md](../protocol/http-api-boundaries.md) §2) exclusively.
`/api/v1/overview` is the one composite endpoint, existing for this app.

Tauri commands (deliberately minimal):

```rust
#[tauri::command] fn get_hub_url() -> String;
#[tauri::command] fn set_hub_url(url: String) -> Result<(), String>;
```

That is the whole Tauri surface. Anything more would be logic in the wrong place.

## Data model

None. The UI holds no authoritative state. In-memory view state only; window
geometry and Hub URL persisted by Tauri.

## State model

```text
Disconnected ──► Connecting ──► Connected ──► Polling
      ▲                                          │
      └────────── request failure ───────────────┘
```

Per view: `Loading → Loaded | Error`. Actions: `Idle → Submitting → Success |
Refused(reason) | Error`.

`Refused` is a **distinct state from `Error`**, because a safety refusal is the
system working correctly and must not be presented as a malfunction. Conflating
them would teach the operator to distrust correct behaviour.

## Failure modes

| Failure | UI behaviour |
| --- | --- |
| Hub unreachable | banner "Cannot reach controller at {url}"; last-known data greyed with its age; **never a blank screen** |
| 409 on an action | specific lockout reason and what clears it |
| 422 on a profile save | the violated rule inline on the field |
| 503 (not ready) | "Controller starting" with the failing readiness checks listed |
| Slow response | spinner after 500 ms; timeout at 10 s |
| Clock skew between app and Hub | timestamps rendered from Hub values, never recomputed locally |
| WebView2 missing on Windows | the installer bootstraps it; documented |

The "never a blank screen" rule matters: an operator checking on a plant during
a network problem needs to see the last known state with its age, not nothing.

## Safety implications

The UI enforces no invariant - it **must be incapable of violating one**.

Structural guarantees:

- **No MQTT dependency** (F-120-34). `UI → MQTT pump command` does not compile.
- **Every action goes through the Hub API**, which runs the domain safety gate
  ([ADR-006](../adr/006-irrigation-state-machine-ownership.md)).
- **No override control exists** (F-120-24). Not hidden, not behind a flag -
  absent.
- **No logic duplication.** The UI renders the API's `lockout`, `reasons`, and
  `blocked_by`; it does not recompute them. A UI that decided independently
  whether a plant needed water would eventually disagree with the system that
  actually waters.

Presentation is itself safety-relevant. F-120-20, -22, -26, and the
`Refused ≠ Error` distinction exist so the operator forms an accurate model of
what the system will do. A UI that shows a stale reading as current, or a
refusal as a bug, produces exactly the wrong human response.

## Observability

The UI consumes observability rather than producing it: pending sync count, last
cloud success, Node online state, control loop health, and Node events are
all rendered from the API.

Local logging to a file for troubleshooting the app itself. No telemetry is sent
anywhere.

## Testing strategy

- Unit (Rust): API response deserialisation including error envelopes; chart
  data transformation; profile validation mirroring; relative-time formatting.
- Component: lockout renders with no clear button when `clearable: false`;
  409 renders as `Refused`, not `Error`; stale values render greyed with age.
- Manual: a checklist against a running system, including the disconnected case,
  the leak-lockout case, and the automation-enable confirmation.
- Cross-platform: Windows (WebView2), Linux (WebKitGTK) at minimum.

Automated browser testing is **not** done - it would require the JS tooling this
project excludes ([strategy.md](../testing/strategy.md) §11).

## Acceptance criteria

- [ ] Minimal single-plant interface runs on the development host through Hub REST only.
- [ ] Current measurements, freshness and faults are visible.
- [ ] Bindings, thresholds and dose/cap/cooldown settings can be configured using existing APIs.
- [ ] Manual water and stop work; refusal and disconnected states are clear.
- [ ] Automation enabling presents current limits; no override/bypass exists.
- [ ] One live local-system smoke demonstrates these actions.

Charts, installers, additional platforms and rich history/fleet/cloud views remain deferred.

## Dependencies

- M6 (there must be state and actions worth showing).
- M4 (Node API), M5 (plant API and recommendations), M7 (sync status).
- M11 is not a hard dependency - the UI works against the simulator - but the
  full picture needs real hardware.

## Open questions

1. **Chart interaction depth.** V1 is static SVG with a selectable range. Zoom
   and hover tooltips are nice; the target-band-plus-events rendering carries
   most of the value. Scope decided in M12-007.
2. **Whether to bundle the Hub inside the Tauri app** for a
   single-binary home deployment. Appealing, but it would blur the boundary that
   keeps the control plane auditable and would make the Hub's lifetime the
   app's lifetime - a closed laptop must not stop watering. Rejected for V1,
   recorded here because it will be asked.
3. **Code signing and distribution.** V1 ships unsigned local builds. Documented,
   not solved.

## Future work

- Browser-hosted Leptos frontend against the same API (the reason CORS exists).
- Notifications on lockouts (M13).
- Multi-plant comparison views (M13).
- Cloud API as an alternate data source for remote viewing (post-V1).
