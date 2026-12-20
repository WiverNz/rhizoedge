# Soil telemetry for M10

This early M12 slice implements a read-only Leptos CSR monitor and a
[desktop feasibility spike](TAURI-SPIKE.md). M12 remains open. This workspace
is independent of the embedded Edge page at `/`, which includes controls.
There is no plant binding requirement, MQTT client, command or configuration
editor in this dashboard.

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

## Observe an existing Edge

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

With the WSL demo running, run from the repository root in Windows
PowerShell with Python and Chrome installed. The test drives installed
Chrome against the live WSL services, checks both allowed origins and a
disallowed origin, then simulates blocked and unreachable API requests.

```powershell
python -m pip install --target ui/rhizo-ui/target/browser-test playwright
$env:PYTHONPATH = (Resolve-Path ui/rhizo-ui/target/browser-test).Path
python -X utf8 ui/rhizo-ui/tests/windows_demo.py
```

On fetch failure, a credential-free GET to `/health/live` checks whether
the host responds. The browser hides the cause of blocked requests, so
a reachable host is a cue to check CORS in DevTools. The dashboard never
uses this probe to read telemetry.
