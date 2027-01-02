# Rhizo Edge dashboard

The Leptos (CSR) interface of Rhizo Edge, with a
[desktop window](TAURI-SPIKE.md) around the same page. M12 remains open. This is
the whole interface: telemetry, [plants](#plants), [devices](#devices) (Nodes,
equipment, lights, rain gauges, catalog and firmware), activity and settings
at one address, <http://127.0.0.1:18081/>. The desktop window opens the same address,
so both always do the same. The page of the Hub itself (port 8089) only
stops all pumps, in case this one is down.

## Language

Choose English, Русский, Deutsch or Español under **Settings > Display**. On first use the
dashboard follows the primary browser or WebView2 language, including regional
variants. Unsupported languages fall back to English. An explicit selection
takes precedence and stays in local storage under `rhizo-ui-language` for that
origin and browser profile. Clearing the key restores detection on reload.

Dates and decimal separators follow the selection. Times use a 24-hour clock
in the selected time zone. Native date pickers follow the browser or OS.
Measurement units, Node names, notes, free-text details and CSV data stay
unchanged. New labels from a newer Hub are shown as received.

To add a language, copy `src/locales/en.json` to a new language code, translate
its values and register the code and native name in `LANGUAGES` in
`src/i18n.rs`. Keep the order of `{}` arguments, the date directives and the
12 space-separated month names. English supplies missing translations at
runtime. Run `cargo test --locked` in this directory to check catalog parity.
Trunk embeds the catalogs in the WASM bundle for both Docker and desktop builds.

## Events

The timeline under the charts and the markers on them combine three records.
Each entry shows its type, origin and verification separately.

| Category | Origin | Verification | Comes from |
| --- | --- | --- | --- |
| Automatic watering | Hub automation, or the Node while offline | Confirmed by the Node, or interrupted | `watering_events`, `command_results` |
| Manual Node watering | User, through the water action | Confirmed by the Node, or interrupted | `watering_events`, `command_results` |
| Manual external watering | User, or a classified suspicion | Reported by you, or confirmed by you | `annotations` |
| Suspected watering | Moisture detector | Suspected, or dismissed | `annotations`, or `watering_events` with mode `detected` |
| Weather | User | Reported by you | `annotations` |
| Other | User, or the Node event log | Reported by you, or recorded | `annotations`, `node_events` |

- **Add an event** with the button, by clicking a time on a chart, or with the A
  key on a focused chart. Choose the type, time, accuracy, duration, water amount,
  sensor and note. Past and approximate times are fine, future times are not.
- **Types** are manual external watering, plant moved, sensor moved, calibration,
  soil changed, maintenance, storm, snow, unusual weather and custom note. Some have
  optional details, such as wind speed, snow depth, or the old and new location.
- **Edit and delete** your own events. Earlier versions stay in the database.
  Node records have no edit action.
- **Filter** by group (watering, weather, Node, other) or by category within it
  above the charts. A group is the heading of a frame. Its tick box shows whether
  all, some or none of the categories next to it are shown.
  The choice is stored in this browser, per category.
- **Node events** have their own categories: lifecycle (start, restart,
  shutdown, sleep, wake), connectivity and recovery. The events of one restart,
  reconnection or sleep share one marker, with how long the Node was away, the
  restart reason when the Node reported one, and what was reconciled; repeats
  are counted. Click the marker to list each event with its time. The event list
  keeps every record listed for the range. Sleeps that end as announced are left out
  of both, or a node that wakes every 30 s would hide everything else. A late or missed wake
  and a change of the power mode are shown. The export has every sleep and wake.
- **Export events** saves the timeline and Node events as CSV.

A pump run is listed only after the Node reported it. A command that was
refused, expired or never answered is not a run. The Node reports no start
time, so the start is the report time minus the run time, kept inside the period
in which the command was valid. The amount is the Node's estimate.

### Adding an event type

Types live in one place, the registry in
[`event_types.rs`](../../crates/hub/src/event_types.rs). Add an entry
with an id, label, category, icon and details, and rebuild the Hub. Neither the
database nor the dashboard needs a change: the dashboard reads
`GET /api/v1/event-types` for names, form fields and icons. An icon or category it
does not know appears as a plain marker under Other events.

Do not remove a used id, set `recordable: false` instead. Ids that start with
`suspected_` are inferences. The database accepts them only as suspected or
dismissed, so a new type cannot present a guess as a fact.

### Suspected waterings

Off by default. Set `RHIZO_HUB__ANNOTATIONS__DETECT_WATERING=true` on the Hub. It
looks every five minutes for a sudden rise in soil moisture that lasts, and only
writes a suspected event. It never waters, and nothing in the control path reads
its events. It compares the 20 minutes before a rise with minutes 10 to 25 after
it, so a finding appears about 25 minutes late. A rise needs at least 1.5 points,
six times the noise, plus 1 point for each degree of temperature change, beyond
the earlier drift. It ignores

- changes across more than 5 minutes without data, or across a calibration
- spikes, slow drift, and readings too erratic to judge
- a rise within 12 hours after a sudden fall, as when a probe is taken out
- a rise near a pump run, a restart, or an event you entered

These limits are for raw readings and say nothing about what a plant needs. Small
waterings will be missed, so record those yourself. Classify or dismiss each
finding. A dismissed one is not suggested again.

Plants with a control sensor also have the older detector of the plant loop. Its
entries start a watering cooldown, so they appear as suspected but cannot be
changed here.

### What may write

The dashboard can edit annotations, names, the reporting interval, the power mode and
grow lights, ask for one bounded dose, stop a pump and zero a scale. Caddy passes only
these routes ([Caddyfile](Caddyfile)), only for a loopback host name, and only when `Origin` is the dashboard
itself. Bodies are limited to 16 KB. The Hub checks the origin again and answers a browser preflight only for
`[api].cors_allowed_origins`. There is no login: anyone who can reach the port on
this computer can do all of this. Do not open it to other networks: it has no TLS,
accounts or roles.

## Using the dashboard

![Telemetry page: Node node-579814 online with a real sensor, and the latest moisture, temperature and EC from soil-1, each marked fresh and uncalibrated](../../docs/assets/prototype/readings.png)

- **Nodes.** All registered nodes stay selectable. The dashboard remembers
  the selected ID in `rhizo-ui-node`. An explicit sleep announcement shows
  Sleeping and the expected wake time when available. Last contact refers to
  the registry. Each measurement has its own timestamp and age. If the Hub is
  unreachable, the open page retains the last response and shows Unknown.
- **Power.** Always on, or sleep with a wake every 30 s to 60 min. The Node changes
  over without a restart: at once when it is awake, at its next wake when it sleeps.
  The list shows what the Node reports, or your choice until then. The change
  also disables the pump, because the Hub does not store its calibration. The page
  asks first if the Node has one.
- **Ranges.** 15 minutes to 1 year, or a custom start and end of up to 3600 days.
  The range stays when you switch Nodes. This browser or desktop profile
  saves the selection in `rhizo-ui-range`. Presets move with the current time.
  A preset always ends at the present, even when it holds no data. If the
  newest soil measurement is older than the preset, a notice gives its time and
  offers the same duration ending at that measurement as a custom range.
  Choose a longer range to see gaps or use custom dates to inspect any stored
  interval.
  Custom ranges keep both UTC timestamps and the last live preset. Zoom is
  temporary. Reloading restores the selected range before zooming.
- **Refresh.** Every 5, 10, 30 or 60 seconds, stored in this browser. It does not
  change how often a Node measures. See the
  [list of intervals](../../docs/architecture/configuration-model.md#intervals-which-setting-does-what).
- **New sensors.** Every numeric quantity a Node sends gets a card and a chart, for
  example illuminance or PPFD from a light sensor. A quantity the dashboard does not
  know appears under the name and unit the Node sends. To give it a title, a color and
  an axis, add one line to `QUANTITIES` in `src/model.rs` and its title to the locales.
- **Reading a chart.** Hover for the value and time. The crosshair moves in all
  charts together. A dashed line shows a linear estimate between readings.
  Hovering over it shows a hollow dot and "Estimated (interpolated)".
  Hatching marks gaps without an estimate. Red marks sensor faults and
  amber marks suspect readings that are excluded from the plot.
- **Zoom.** Drag across a chart, or double-click to reset. **Return to live**
  goes back to the last preset.
- **Keyboard.** Focus a chart, then use the left and right arrows (with Shift
  for ten samples), Home, End, `+` and `-`. Space marks a start, Enter zooms to
  the marked range and Esc resets.
- **Theme and time zone.** System theme follows the OS. Both choices are stored
  in this browser only.
- **Export CSV.** Every stored numeric sample in the range shown, not the reduced
  points: UTC receipt time, value, unit, quality, calibration reference,
  origin, Node time, boot ID and sequence. Faults, suspect samples and replay
  are included, with an empty value where there was none.

### Plants

**Plants** lists the plants. **Add a plant** opens the plant catalog: 22 species with a photo,
names in four languages and the botanical name, and a way in for a plant that is not there.
Search accepts any of these names. What the catalog says about a species is shown before
anything is stored, only as far as it names a source, and never as advice on watering.

Choosing a species stores its name and nothing else. It sets no moisture limit and does not
turn watering on. The starting values of a species are offered on the plant's page after both
moisture references were saved for this pot, and are applied only after a confirmation.

The photos in `plants/` are listed in the [registry of assets](../../docs/licensing/README.md)
with author, source and license. The page of a plant shows the credit of its photo, the page of
a part that of its drawing, and **Settings > About the system > Licences and attribution** shows
all of them. To add one, register it first, then put a 320 x 320 JPEG named after the preset ID
there: the build stops at a picture that is not registered. Own photos of a plant are not
possible yet.

On the page of one plant:

- **Top:** picture, species, its Nodes, calibration, and whether watering is automatic.

- **Components:** choose any sensor or pump that a Node reports and give a sensor its role.
- **Watering:** one dose, stop, and automatic watering. The Hub refuses all of it except the stop
  until the pump's Node is listed in `control.pump_nodes` (M11-001).
- **Blocks:** each with its reason. After a dose without an answer look at the pot first, then
  confirm. It stays blocked until then, also after a restart of the Hub.
- **Moisture reference:** two saved readings, dry and watered, for this pot.
- **Settings:** name, species, starting values and removal. History stays after a removal.
- **Measurements and events:** the charts of its Nodes, and the last entries of the activity log.

### Devices

The menu has two levels: **Telemetry**, **Plants**, **Devices**, **Activity**, **Settings**,
and under **Devices** the **Hub overview**, **Nodes**, **Diagram**, **Hardware catalog** and
**Firmware**. Language, time zone, refresh and theme are only under **Settings**, together
with **About the system**: versions, commit, build and protocol of this interface and the Hub.

**Diagram** draws the Hub with all Nodes and Components, or the only Node in full. A box opens
its page, and its hint names the model, connection and state. For a Node with a linked Bench
Wiring drawing the page also shows the parts and wires as drawn and compares the
drawing with what the Node reports. See
[connection diagram](../../docs/architecture/hardware-manifest.md#connection-diagram) for the
sources, the marks and what is shown when something is missing. The mouse wheel or `+` and `-`
zoom, dragging moves, `0` fits the drawing to the view, `F` opens the full screen and Esc leaves it.

**Hardware catalog** lists all hardware the project knows, connected or not, with filters for
category, manufacturer, interface and support. Each item has a page. What it says about support
is this project's own record, with a link to the evidence. Specifications, pins, limits,
example wiring and documents come from Bench Wiring. Missing data is named as missing. See
[hardware catalog](../../docs/architecture/hardware-manifest.md#hardware-catalog).

**Firmware** shows for each Node its board, version, both slots as far as the Node reports
them, and why it cannot be updated from here. The steps of an update are listed as planned.
Nothing there can be started before M13-025 and M13-027.

**Activity** tells who did what: the user, the Hub by itself, a Node, or an error. Filter by
who, operation, result, Node, Component, plant and period, or search. The request, the code
and the ID are under **Technical details**. Passwords and tokens are not stored in it.

**Stop all pumps** is on every page. It sends a stop to each Node at once and names those
that did not take it. The Hub's own page does the same and stays, for when this interface
does not run: <http://127.0.0.1:8089/> on the bench.

There is one page for each Node and Component. Their Components and actions come from the
Hub, so a new sensor needs no change here. A part that cannot report whether it is
connected says so, and an unknown one has no controls.

- An unavailable action is listed with its reason. Enabling and calibrating a pump
  wait for the driver check (M11-001), restart and diagnostics are not built (M13-023), sleep needs
  a Node that limits it (M14-016), and updates over the air do not exist.
- A custom name is set on the page of the Hub, Node or Component. The technical ID stays
  visible, and an empty name removes the name.
- The command history shows the state the Hub knows. "No answer" means that the volume
  is unknown.

Ranges over 24 hours, events and export need a Hub with the `series` and
`export` routes. With an older Hub the dashboard says so, disables those
controls and keeps working for the last 24 hours.

## Persistent local dashboard

With the existing Rhizo Edge stack running, open a WSL terminal at the
repository root. Stop a running demo with Ctrl+C first. Both use port 18081.

```bash
bash scripts/ui/telemetry.sh start
bash scripts/ui/telemetry.sh status
```

Open <http://127.0.0.1:18081/>. The first start builds the release WASM bundle
in Docker on Linux x86-64. Later starts reuse the image. No host Trunk or open
terminal is needed. Run these commands individually as needed.

```bash
bash scripts/ui/telemetry.sh logs     # follow until Ctrl+C
bash scripts/ui/telemetry.sh restart
bash scripts/ui/telemetry.sh rebuild  # after UI or proxy changes
bash scripts/ui/telemetry.sh stop
```

[Compose](../../deploy/docker-compose.telemetry.yml) manages only Caddy and
its static assets in a dedicated project. It connects to the existing
`rhizo-edge_rhizo` network and resolves `hub:8080`. Keep the
existing Hub and MQTT containers on this Docker daemon. Do not start the
whole base Compose stack to run the dashboard. It includes a simulator.
The dashboard starts none. Previously recorded simulator Nodes may still
appear in the registry. Without a saved selection, the dashboard prefers a fresh online node, then the most recent contact.

Only the dashboard port is published on loopback. Caddy proxies same-origin
GETs for the Node list, latest readings, history, series, timeline and exports,
and the hardware pages, and only the writes listed above. No Hub CORS change
or extra host API port is needed. Keep any existing host API mapping on
loopback. The Hub owns the `rhizo-edge_hub-data` SQLite volume. The dashboard
neither mounts nor manages it. Its health check covers the static server.
For a separate upstream check, run
`curl -fsS http://127.0.0.1:18081/api/v1/nodes`. An HTTP 502 indicates
an unavailable upstream. A 404 for history on a registered Node usually
means the running Hub predates the Node history route.

### Existing Hub database

A dashboard rebuild never rebuilds the Hub. Events, export and ranges over 24 hours
need the current Hub. While this is a prototype, schema changes go straight into
`migrations/hub/0001_initial.sql`, so the Hub refuses an older database with
`migration 1 was previously applied but has been modified`. Add the missing
tables and indexes to that database and record the new checksum, with Hub
stopped and the volume backed up. Never clear the volume to get past the message.

### After reboot

All three services need `restart: unless-stopped` and the same running Docker
daemon. A deliberate stop persists across restarts. Use `start` to re-enable
the dashboard. Use the instructions for the daemon that already owns Hub.

- **Docker Engine inside WSL2**. With [systemd enabled](https://learn.microsoft.com/en-us/windows/wsl/systemd),
  check `systemctl is-enabled docker` and use `sudo systemctl enable --now docker`
  if needed. To start WSL automatically, create a Windows Task Scheduler task
  for your user at sign-in. Run `wsl.exe` with arguments
  `-d Ubuntu --exec /bin/sleep infinity`, substituting your distro name
  from `wsl.exe -l -v`. Disable the task's execution time limit. This keeps
  the distro running without an open terminal.
- **Docker Desktop with WSL2**. In [Settings > General](https://docs.docker.com/desktop/settings-and-maintenance/settings/)
  enable the WSL 2 engine and automatic startup at sign-in. Under
  [Resources > WSL Integration](https://docs.docker.com/desktop/features/wsl/)
  enable your distribution. Switching Docker engines does not transfer the
  existing network or database.

After sign-in check `bash scripts/ui/telemetry.sh status` and the upstream URL.
To use the isolated demo instead, stop the persistent dashboard first and
start it again after exiting the demo.

## Try it with simulated data

From the repository root in WSL with Docker running, install the build tools
once if missing. The demo also recognizes local tools in the ignored
`ui/rhizo-ui/target/tools/` directory. Trunk downloads the matching wasm-bindgen CLI when needed.

```bash
rustup target add wasm32-unknown-unknown
cargo install trunk --version 0.21.14 --locked
bash ui/rhizo-ui/demo.sh
```

Wait for Trunk to report that it is listening. Open <http://localhost:18081/>
or <http://127.0.0.1:18081/> in Windows Chrome. The launcher uses curl to
check Hub readiness, simulator registration and the first persisted sample
before starting Trunk. It times out after about 45 seconds if these fail.
The demo uses a loopback Mosquitto container on 19883, a fresh
temporary SQLite database, Hub on 18080 and a soil-only simulator with no
actuators on control port 19090. Ctrl+C stops the processes and broker.
The temporary directory printed at startup retains the demo data.

## Development with Trunk against an existing Hub

Use the updated Hub binary for history. In the existing Hub configuration,
include the exact Trunk origin you open (`http://127.0.0.1:18081` or
`http://localhost:18081`) in `[api].cors_allowed_origins`.
Preserve existing origins. The Hub API has no authentication and allowed
origins can access other endpoints too. Only allow trusted origins.
Use the running Hub's URL without a trailing slash. For example, for the
local Compose API on port 8089, run from the repository root instead of the demo.

```bash
cd ui/rhizo-ui
export PATH="$PATH:$PWD/target/tools"
unset NO_COLOR
RHIZO_UI_HUB=http://127.0.0.1:8089 trunk serve --address 127.0.0.1 --port 18081
```

Select the Node at <http://127.0.0.1:18081/>. The URL is compiled into
WASM, defaulting to the demo API. Rebuild when changing Hub instances.
Do not start a second Hub on the same broker or reuse simulator identities
for hardware.

## Data and limits

Every 10 seconds the client reads `GET /api/v1/nodes` and the selected
Node's `measurements/latest`. It also reads `measurements/series` with either
`minutes=60` or RFC 3339 `start` and `end`, all under `/api/v1/nodes/{id}/`.
Long ranges refresh less often, at most every 5 minutes, and a finished fixed
range is read once.

The history is complete for every range. The Hub reduces it to at most about 720 points per stream. Up to one hour at
the 10 second interval shows every sample. Longer ranges show the mean of each
period with its minimum to maximum band. Statistics always cover every plotted
sample. A period is never averaged across a calibration change.

A line runs on through sleep that the Node announced, if it woke within a minute of
the announced time. A note under the chart says so. It breaks after any other silence
of 1.5 telemetry intervals, at every fault,
invalid, suspect or replayed sample, and when quality or calibration changes.
Breaks inside a reduced period, sleep included, are counted in its tooltip.

The chart can bridge a silence between consecutive points on the same scale.
`INTERPOLATION_MINUTES` in `src/plot.rs` sets the inclusive limits: 60 minutes
for soil moisture, soil temperature and EC, 30 for air temperature, 15 for
air humidity and 5 for illuminance and PPFD. Other quantities keep their gaps.
The chart checks watering events even when hidden, and leaves gaps when the
timeline is unavailable or truncated. Faults, rejected readings and breaks
inside either bucket also prevent interpolation. Estimates are calculated on
hover only and never contribute to the range band or statistics.

Events are the connection, sleep, restart and rejected reading rows that Hub
recorded. At most 200 are listed, from the newest 200,000 event rows. The
event list says when older ones were not searched. A request that would read
more than 3 million rows is refused with `range_too_dense`.

Samples are kept for 30 days, 1 minute summaries for a year and 15 minute summaries
for good, by default. Wide ranges read summaries. Zooming in asks for that interval
again, with every sample if it is recent. Where only summaries are left the page says
so. **Partial history** appears only when retention deleted a part of the range, or an
older Hub cut its answer. See [storage](../../docs/architecture/deployment-model.md#4-storage-sizing-and-retention).

`measurements/history` returns raw rows for 1 to 1440 minutes, with a flag when more
than 30,000 exist. The dashboard uses it when `series` is missing.
Times are when the Hub received each sample.

Source labels use firmware version, declared capabilities and stream identity.
M10 SEN0601 inference also checks for three concurrent channels when samples
exist. The reference simulator uses soil-0 and ec-0 at default. Fake adapters,
M9 bench data and unknown sources are distinguished. Source is inferred from
current metadata. Historical rows have no definitive producer identity.
Raw moisture is the manufacturer's scaled percentage. After calibration
firmware replaces it with VWC. The original register value cannot be recovered.
The chart uses the reported values. Calibration references appear when the
latest sample is also in the range shown.

**Uncalibrated** marks values that the Node reported without a calibration.
For the SEN0601 these are raw register values, not verified measurements. The
dashboard shows no thresholds and gives no watering advice.

## Focused checks

```bash
cargo test --locked -p rhizo-hub --lib api::nodes
cargo test --locked -p rhizo-hub --lib api::series
cargo test --locked -p rhizo-hub --lib api::annotations
cargo test --locked -p rhizo-hub --lib watering_detector
cargo test --locked -p rhizo-storage annotation
cd ui/rhizo-ui
cargo test --locked
export PATH="$PATH:$PWD/target/tools"
unset NO_COLOR
trunk build
```

In Chromium select each range, check the Simulator labels, then watch the
receipt time advance. The Network panel should show only GETs to the Hub.

## Windows Chrome regression

Run from the repository root in Windows PowerShell with Python and Chrome
installed. For the persistent service, check same-origin reads, the static
bundle, proxy restrictions and charts for the selected Node.

```powershell
python -m pip install --target ui/rhizo-ui/target/browser-test playwright
$env:PYTHONPATH = (Resolve-Path ui/rhizo-ui/target/browser-test).Path
python -X utf8 ui/rhizo-ui/tests/windows_service.py
```

For the separate WSL demo, stop the dashboard, launch the demo, then run
the following in the same PowerShell session to check both allowed origins,
a disallowed origin, and simulated blocked and unreachable requests.

```powershell
python -X utf8 ui/rhizo-ui/tests/windows_demo.py
```

The interaction checks need only the served page. They answer every API call
themselves, so they touch no Hub or Node. They cover ranges, gaps, hover,
zoom, keyboard, events, themes, time zones, late answers, reconnects, export and an
older Hub. `--url` selects another address.

```powershell
python -X utf8 ui/rhizo-ui/tests/windows_interaction.py
python -X utf8 ui/rhizo-ui/tests/windows_languages.py
```

The hardware pages have their own test. It starts a broker, a Hub, the proxy and simulated
Nodes on other ports, so it touches no real Hub or Node, and takes about 3.5 minutes.
Run it from WSL, or from Windows with `python scripts/dev/wsl.py ui/rhizo-ui/tests/hardware.sh`:

```bash
bash ui/rhizo-ui/tests/hardware.sh
bash ui/rhizo-ui/tests/hardware.sh "$PWD/ui/rhizo-ui/target/screenshots" diagrams  # one check
```

To run the same checks in WebView2, open the desktop build from
[the spike](TAURI-SPIKE.md) with a debugging port, then connect to it.

```powershell
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9333"
cargo run --locked --manifest-path ui/rhizo-ui/src-tauri/Cargo.toml --features custom-protocol
# In a second window with PYTHONPATH set:
python -X utf8 ui/rhizo-ui/tests/windows_interaction.py --cdp http://127.0.0.1:9333
```

For the WebView2 language test, set `$env:WEBVIEW2_USER_DATA_FOLDER` to a fresh
temporary directory before launching the desktop build with the debugging port
above. Run `python -X utf8 ui/rhizo-ui/tests/windows_languages.py --cdp http://127.0.0.1:9333`.
Close and relaunch the app with that same test directory, then repeat the test
with `--restore` to verify Spanish survives a process restart.

On fetch failure, a credential-free GET to `/health/live` checks whether
the host responds. The browser hides the cause of blocked requests, so
a reachable host is a cue to check CORS in DevTools. The dashboard never
uses this probe to read telemetry.

## Not done yet

- **No automatic weather.** Storms, snow and unusual weather are entered by hand. The
  database keeps the origin `external` and the verification `source_reported` free for a
  later import. Nothing writes them yet.
- **One Node per event.** Enter a storm once for each Node it concerns.
- **Plant moved is a record only.** The old and new location are text. It does not change
  a binding, and the plant has no stored location.
- An event can last at most 7 days. Enter a longer one in parts.
- An entry from the plant loop's own detector cannot be dismissed here.
- Real pump runs have not been seen yet. See
  [M11-014](../../docs/issues/M11/014-m11-verification.md#timeline-integration).
- The URL of the telemetry page contains neither Node nor range. Selections are local to the browser profile.
- No table of samples in the page. Use the arrow keys or the CSV export.
- The chart does not mark which of several sensors an isolated event concerned,
  except for rejected readings.
- Checked in Chrome and WebView2 on Windows. Not checked with a screen reader,
  on a touch screen, or in Firefox or Safari.
