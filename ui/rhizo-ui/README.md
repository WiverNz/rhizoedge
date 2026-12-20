# Soil telemetry for M10

This early M12 slice implements a read-only Leptos CSR monitor and a
[desktop feasibility spike](TAURI-SPIKE.md). M12 remains open. This workspace
is independent of the embedded Edge page at `/`, which includes controls.
There is no plant binding requirement, MQTT client, command or configuration
editor in this dashboard.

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
GETs for the device list, latest readings and history. No Edge CORS change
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
device's `measurements/latest` and `measurements/history?minutes=60` under
`/api/v1/devices/{id}/`. The latter accepts 1 to 1440 minutes and flags
truncation beyond the newest 5,000 soil rows across the device. Times are
UTC Edge receipt times. Gaps, invalid values, faults, suspect values,
replay and calibration changes interrupt plotted lines. A missing history
endpoint leaves latest readings available with a fallback stale age of 15 minutes.

Source labels use firmware version, declared capabilities and stream identity.
M10 SEN0601 inference also checks for three concurrent channels when samples
exist. The reference simulator uses soil-0 and ec-0 at default. Fake adapters,
M9 bench data and unknown sources are distinguished. Source is inferred from
current metadata. Historical rows have no definitive producer identity.
Raw moisture is the manufacturer's scaled percentage. After calibration
firmware replaces it with VWC. The original register value cannot be recovered.
The chart uses the reported values. Calibration references appear when the
latest sample is also in the history response.

## Focused checks

```bash
cargo test --locked -p edge-controller --lib api::devices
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

On fetch failure, a credential-free GET to `/health/live` checks whether
the host responds. The browser hides the cause of blocked requests, so
a reachable host is a cue to check CORS in DevTools. The dashboard never
uses this probe to read telemetry.
