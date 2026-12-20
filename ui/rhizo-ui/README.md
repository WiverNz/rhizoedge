# Soil telemetry for M10

This early M12 slice implements a read-only Leptos CSR monitor and a
[desktop feasibility spike](TAURI-SPIKE.md). M12 remains open. This workspace
is independent of the embedded Edge page at `/`, which includes controls.
There is no plant binding requirement, MQTT client, command or configuration
editor in this dashboard.

## Using the dashboard

- **Ranges.** 15 minutes to 30 days, or a custom start and end of up to 90
  days, which is how long Edge keeps measurements. The range stays when you
  switch devices.
- **Reading a chart.** Hover for the value and time. The crosshair moves in all
  charts together. Hatching means no valid sample, red means the sensor
  reported a fault. Lines never cross either.
- **Zoom.** Drag across a chart, or double-click to reset. **Return to live**
  goes back to the last preset.
- **Keyboard.** Focus a chart, then use the left and right arrows (with Shift
  for ten samples), Home, End, `+` and `-`. Space marks a start, Enter zooms to
  the marked range and Esc resets.
- **Theme and time zone.** System theme follows the OS. Both choices are stored
  in this browser only.
- **Export CSV.** Every stored soil sample in the range shown, not the reduced
  points: UTC receipt time, value, unit, quality, calibration reference,
  origin, device time, boot ID and sequence. Faults, suspect samples and replay
  are included, with an empty value where there was none.

Ranges over 24 hours, events and export need an Edge with the `series` and
`export` routes. With an older Edge the dashboard says so, disables those
controls and keeps working for the last 24 hours.

## Persistent local dashboard

With the existing Rhizo Edge stack running, open a WSL terminal at the
repository root. Stop a running demo with Ctrl+C first. Both use port 18081.

```bash
bash scripts/telemetry.sh start
bash scripts/telemetry.sh status
```

Open <http://127.0.0.1:18081/>. The first start builds the release WASM bundle
in Docker on Linux x86-64. Later starts reuse the image. No host Trunk or open
terminal is needed. Run these commands individually as needed.

```bash
bash scripts/telemetry.sh logs     # follow until Ctrl+C
bash scripts/telemetry.sh restart
bash scripts/telemetry.sh rebuild  # after UI or proxy changes
bash scripts/telemetry.sh stop
```

[Compose](../../deploy/docker-compose.telemetry.yml) manages only Caddy and
its static assets in a dedicated project. It connects to the existing
`rhizo-edge_rhizo` network and resolves `edge-controller:8080`. Keep the
existing Edge and MQTT containers on this Docker daemon. Do not start the
whole base Compose stack to run the dashboard. It includes a simulator.
The dashboard starts none. Previously recorded simulator devices may still
appear in the registry. The initial selection prefers online devices.

Only the dashboard port is published on loopback. Caddy proxies same-origin
GETs for the device list, latest readings, history, series and export. No Edge CORS change
or extra host API port is needed. Keep any existing host API mapping on
loopback. Edge owns the `rhizo-edge_edge-data` SQLite volume. The dashboard
neither mounts nor manages it. Its health check covers the static server.
For a separate upstream check, run
`curl -fsS http://127.0.0.1:18081/api/v1/devices`. An HTTP 502 indicates
an unavailable upstream. A 404 for history on a registered device usually
means the running Edge predates the device history route.

### Existing Edge migrations

A dashboard rebuild never rebuilds Edge. Before upgrading Edge separately,
check its deployed SQLx baseline. Commit `1e7c87f` changed a comment in
`migrations/edge/0001_initial.sql`, changing the checksum. For an existing
volume created with the `eb21818` baseline, the compatible local Edge image
`rhizo-edge-edge-controller:telemetry-a61e391` uses the `a61e391` source with
that one file from `eb21818`. Preserve the exact applied migration when
rebuilding. Never clear the volume or edit migration records to fix a mismatch.

To build the current Edge for such a volume, from the repository root in WSL:

```bash
src=$(mktemp -d "$HOME/rhizo-edge-src.XXXX")
git ls-files -co --exclude-standard -z | xargs -0 cp --parents -t "$src"
git show eb21818:migrations/edge/0001_initial.sql > "$src/migrations/edge/0001_initial.sql"
docker build -f "$src/deploy/edge-controller.Dockerfile" -t rhizo-edge-edge-controller:telemetry-series "$src"
```

This changes no container. Back up the volume and keep the previous image tag
before recreating Edge with the new one. The new routes need no migration.

### After reboot

All three services need `restart: unless-stopped` and the same running Docker
daemon. A deliberate stop persists across restarts. Use `start` to re-enable
the dashboard. Use the instructions for the daemon that already owns Edge.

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

After sign-in check `bash scripts/telemetry.sh status` and the upstream URL.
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
check Edge readiness, simulator registration and the first persisted sample
before starting Trunk. It times out after about 45 seconds if these fail.
The demo uses a loopback Mosquitto container on 19883, a fresh
temporary SQLite database, Edge on 18080 and a soil-only simulator with no
actuators on control port 19090. Ctrl+C stops the processes and broker.
The temporary directory printed at startup retains the demo data.

## Development with Trunk against an existing Edge

Use the updated Edge binary for history. In the existing Edge configuration,
include the exact Trunk origin you open (`http://127.0.0.1:18081` or
`http://localhost:18081`) in `[api].cors_allowed_origins`.
Preserve existing origins. The Edge API has no authentication and allowed
origins can access other endpoints too. Only allow trusted origins.
Use the running Edge's URL without a trailing slash. For example, for the
local Compose API on port 8089, run from the repository root instead of the demo.

```bash
cd ui/rhizo-ui
export PATH="$PATH:$PWD/target/tools"
unset NO_COLOR
RHIZO_UI_EDGE=http://127.0.0.1:8089 trunk serve --address 127.0.0.1 --port 18081
```

Select the device at <http://127.0.0.1:18081/>. The URL is compiled into
WASM, defaulting to the demo API. Rebuild when changing Edge instances.
Do not start a second Edge on the same broker or reuse simulator identities
for hardware.

## Data and limits

Every 10 seconds the client reads `GET /api/v1/devices` and the selected
device's `measurements/latest`. It also reads `measurements/series` with either
`minutes=60` or RFC 3339 `start` and `end`, all under `/api/v1/devices/{id}/`.
Long ranges refresh less often, at most every 5 minutes, and a finished fixed
range is read once.

Edge reduces a range to at most about 720 points per stream. Up to one hour at
the 10 second interval shows every sample. Longer ranges show the mean of each
period with its minimum to maximum band. Statistics always cover every plotted
sample. A period is never averaged across a calibration change.

A line breaks after 1.5 telemetry intervals of silence, at every fault,
invalid, suspect or replayed sample, and when quality or calibration changes.
Breaks inside a reduced period are counted in its tooltip. Nothing is
interpolated. The limit uses the current interval, so data recorded at a slower
interval appears as separate dots.

Events are the connection, sleep, restart and rejected reading rows that Edge
recorded. At most 200 are listed, from the newest 2 million event rows. The
event list says when older ones were not searched. A request that would read
more than 3 million samples is refused with `range_too_dense`.

`measurements/history` is unchanged: raw rows for 1 to 1440 minutes, with a flag
when more than 5,000 exist. The dashboard uses it when `series` is missing.
Times are when Edge received each sample.

Source labels use firmware version, declared capabilities and stream identity.
M10 SEN0601 inference also checks for three concurrent channels when samples
exist. The reference simulator uses soil-0 and ec-0 at default. Fake adapters,
M9 bench data and unknown sources are distinguished. Source is inferred from
current metadata. Historical rows have no definitive producer identity.
Raw moisture is the manufacturer's scaled percentage. After calibration
firmware replaces it with VWC. The original register value cannot be recovered.
The chart uses the reported values. Calibration references appear when the
latest sample is also in the range shown.

**Uncalibrated** marks values that the device reported without a calibration.
For the SEN0601 these are raw register values, not verified measurements. The
dashboard shows no thresholds and gives no watering advice.

## Focused checks

```bash
cargo test --locked -p edge-controller --lib api::devices
cargo test --locked -p edge-controller --lib api::series
cd ui/rhizo-ui
cargo test --locked
export PATH="$PATH:$PWD/target/tools"
unset NO_COLOR
trunk build
```

In Chromium select each range, check the Simulator labels, then watch the
receipt time advance. The Network panel should show only GETs to Edge.

## Windows Chrome regression

Run from the repository root in Windows PowerShell with Python and Chrome
installed. For the persistent service, check same-origin reads, the static
bundle, proxy restrictions and charts for the selected device.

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
themselves, so they touch no Edge or device. They cover ranges, gaps, hover,
zoom, keyboard, themes, time zones, late answers, reconnects, export and an
older Edge. `--url` selects another address.

```powershell
python -X utf8 ui/rhizo-ui/tests/windows_interaction.py
```

To run the same checks in WebView2, open the desktop build from
[the spike](TAURI-SPIKE.md) with a debugging port, then connect to it.

```powershell
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9333"
cargo run --locked --manifest-path ui/rhizo-ui/src-tauri/Cargo.toml --features custom-protocol
# In a second window with PYTHONPATH set:
python -X utf8 ui/rhizo-ui/tests/windows_interaction.py --cdp http://127.0.0.1:9333
```

On fetch failure, a credential-free GET to `/health/live` checks whether
the host responds. The browser hides the cause of blocked requests, so
a reachable host is a cue to check CORS in DevTools. The dashboard never
uses this probe to read telemetry.

## Not done yet

- A selected range or device is not kept in the URL or across a reload.
- No table of samples in the page. Use the arrow keys or the CSV export.
- The chart does not mark which of several sensors an isolated event concerned,
  except for rejected readings.
- Checked in Chrome and WebView2 on Windows. Not checked with a screen reader,
  on a touch screen, or in Firefox or Safari.
