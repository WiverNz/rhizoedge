#!/usr/bin/env bash
# Run from WSL with Docker, Cargo and Trunk. All state belongs to this demo.
set -euo pipefail
cd "$(dirname "$0")/../.."
export PATH="$PATH:$PWD/ui/rhizo-ui/target/tools"
command -v curl >/dev/null || { echo "Install curl for demo readiness checks" >&2; exit 1; }
command -v trunk >/dev/null || { echo "Install Trunk first (see README.md)" >&2; exit 1; }
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p rhizo-hub -p node-simulator
bin="${CARGO_TARGET_DIR:-target}/debug"
state=$(mktemp -d)
cat > "$state/hub.toml" <<CONFIG
[mqtt]
broker_url = "mqtt://127.0.0.1:19883"
[storage]
path = "$state/hub.sqlite"
[api]
bind = "127.0.0.1:18080"
cors_allowed_origins = ["http://localhost:18081", "http://127.0.0.1:18081", "http://tauri.localhost"]
CONFIG

broker=$(docker run --rm -d -p 127.0.0.1:19883:1883 eclipse-mosquitto:2 mosquitto -c /mosquitto-no-auth.conf)
cleanup() {
    if [[ -n ${sim:-} ]]; then kill "$sim" 2>/dev/null || true; fi
    if [[ -n ${hub:-} ]]; then kill "$hub" 2>/dev/null || true; fi
    docker stop "$broker" >/dev/null
}
trap cleanup EXIT
echo "Demo data in $state"
"$bin/rhizo-hub" --config "$state/hub.toml" &
hub=$!
"$bin/node-simulator" --node-id monitor-sim --broker mqtt://127.0.0.1:19883 \
    --actuators '' --sensors soil --telemetry-interval 10 --control-port 19090 \
    --state-file "$state/sim.json" &
sim=$!
# A live process may still be migrating, subscribing or awaiting its first batch.
api=http://127.0.0.1:18080
demo_get() {
    curl --noproxy '*' -fs --max-time 2 "$api/$1"
}
echo "Waiting for Hub, MQTT and the first simulator sample..."
deadline=$((SECONDS + 45))
until demo_get health/ready >/dev/null &&
      demo_get api/v1/nodes | grep -q '"monitor-sim"' &&
      demo_get 'api/v1/nodes/monitor-sim/measurements/history?minutes=1' | grep -q '"soil_moisture"'; do
    if ! kill -0 "$hub" "$sim" 2>/dev/null || (( SECONDS >= deadline )); then
        echo "Demo startup failed. Check Hub at $api/health/ready and the simulator logs above." >&2
        exit 1
    fi
    sleep 1
done
echo "Demo API ready. Wait for Trunk to report that it is listening before opening the dashboard."
cd ui/rhizo-ui
unset NO_COLOR
RHIZO_UI_HUB=http://127.0.0.1:18080 trunk serve --address 127.0.0.1 --port 18081
