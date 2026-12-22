#!/usr/bin/env bash
# Checks the hardware pages against a real Hub, a real broker and simulated
# Nodes, through the dashboard's own proxy rules. Everything is started here on
# ports of its own and removed at the end. No real Hub or Node is involved.
#
# Run from WSL: bash ui/rhizo-ui/tests/hardware.sh [screenshot folder] [check]
# With the name of one check only that one runs, for work on a page.
# Needs Docker, Trunk (see README.md) and Python with Playwright on Windows.
set -euo pipefail
cd "$(dirname "$0")/../../.."
export PATH="$HOME/.cargo/bin:$PATH:$PWD/ui/rhizo-ui/target/tools"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/wsl}"
unset NO_COLOR
shots=${1:-$PWD/ui/rhizo-ui/target/screenshots}
mkdir -p "$shots"
# One check while working on a page needs no optimized build.
release=(--release) dist=target/hardware-dist
if [[ -n "${2:-}" ]]; then release=() dist=target/hardware-dev-dist; fi
cargo build --locked -q -p rhizo-hub -p node-simulator &
(cd ui/rhizo-ui && env -u CARGO_TARGET_DIR RHIZO_UI_HUB="" trunk build "${release[@]}" --locked --dist "$dist" >/dev/null) &
wait %1
wait %2
bin="$CARGO_TARGET_DIR/debug"
state=$(mktemp -d)
cat > "$state/hub.toml" <<CONFIG
[mqtt]
broker_url = "mqtt://127.0.0.1:19883"
[storage]
path = "$state/hub.sqlite"
[api]
bind = "127.0.0.1:18080"
[control]
pump_nodes = ["node-pump"]
CONFIG
sed 's/hub:8080/127.0.0.1:18080/; s/^:8080/:18082/' ui/rhizo-ui/Caddyfile > "$state/Caddyfile"
# The real export under the names of simulated Nodes. node-pump reports another
# board than the one drawn.
mkdir -p "$state/drawings/nodes"
cp docs/wiring/current-bench-state.json "$state/drawings/"
for id in node-soil node-pump; do
    sed "s/node-579814/$id/; s/\"soil-1\"/\"soil-0\"/" docs/wiring/nodes/node-579814.json > "$state/drawings/nodes/$id.json"
done
chmod -R a+rX "$state"

broker=rhizo-hardware-test-broker web=rhizo-hardware-test-web
declare -A nodes
hub_start() { "$bin/rhizo-hub" --config "$state/hub.toml" >>"$state/hub.log" 2>&1 & hub=$!; }
node() { # id, then simulator options
    local id=$1; shift
    "$bin/node-simulator" --node-id "$id" --broker mqtt://127.0.0.1:19883 --no-control-api \
        --state-file "$state/$id.json" "$@" >"$state/$id.log" 2>&1 &
    nodes[$id]=$!
}
stop() { kill "$@" 2>/dev/null || true; wait "$@" 2>/dev/null || true; }
cleanup() {
    # A sleeping simulator does not act on a polite signal.
    kill -KILL "${nodes[@]}" "$hub" 2>/dev/null || true
    wait 2>/dev/null || true
    docker rm -f "$broker" "$web" >/dev/null 2>&1 || true
    rm -rf "$state"
}
trap cleanup EXIT
docker run -d --name "$broker" -p 127.0.0.1:19883:1883 eclipse-mosquitto:2 mosquitto -c /mosquitto-no-auth.conf >/dev/null
docker run -d --name "$web" --network host -v "$state/Caddyfile:/etc/caddy/Caddyfile:ro" \
    -v "$state/drawings:/drawings:ro" -v "$PWD/ui/rhizo-ui/$dist:/srv:ro" caddy:2-alpine >/dev/null
hub_start

act() {
    case $1 in
        nodes)
            node node-soil --board devkitm1 --sensors soil,future --actuators '' --telemetry-interval 10
            node node-pump --board xiao-esp32c6 --sensors soil,weight,tank,leak --actuators pump-0,light-1:grow_light --telemetry-interval 10
            node node-twins --board devkitm1 --sensors soil,soil2,tank,leak --actuators pump-0 --telemetry-interval 10
            node node-old --no-manifest --sensors soil --actuators '' --telemetry-interval 10
            node node-pico --board pico2w --sensors soil --actuators '' --fault unplugged-soil --telemetry-interval 10
            node node-sleepy --board devkitm1 --sensors soil,battery --actuators '' --power-mode battery --wake-interval-seconds 600 --awake-budget-seconds 5 --no-service-window
            node node-gone --board devkitm1 --sensors soil --actuators '' --telemetry-interval 10 ;;
        gone) kill -KILL "${nodes[node-gone]}" ;;
        change)
            stop "${nodes[node-soil]}"
            node node-soil --board devkitm1 --sensors soil,air --actuators '' --telemetry-interval 10 ;;
        freeze) kill -STOP "${nodes[node-pump]}" ;;
        kill-pump) kill -KILL "${nodes[node-pump]}" ;;
        start-pump)
            node node-pump --board xiao-esp32c6 --sensors soil,weight,tank,leak --actuators pump-0,light-1:grow_light --telemetry-interval 10 ;;
        redraw) sed -i 's/"updatedAt": *"[^"]*"/"updatedAt": "2026-12-23T00:00:00.000Z"/' "$state/drawings/current-bench-state.json" ;;
        thaw) kill -CONT "${nodes[node-pump]}" ;;
        hub-stop) stop "$hub" ;;
        hub-start) hub_start ;;
        broker-stop) docker stop -t 1 "$broker" >/dev/null ;;
        broker-start) docker start "$broker" >/dev/null ;;
        ten) for i in $(seq 1 4); do node "many-00$i" --sensors soil --actuators '' --telemetry-interval 60; done ;;
        hundred) for i in $(seq 5 93); do node "$(printf 'many-%03d' "$i")" --sensors soil --actuators '' --telemetry-interval 60; done ;;
        *) echo "unknown step $1" >&2; return 1 ;;
    esac
}
script=$(wslpath -w ui/rhizo-ui/tests/windows_hardware.py)
export PYTHONPATH="$PWD/ui/rhizo-ui/target/browser-test" WSLENV="${WSLENV:+$WSLENV:}PYTHONPATH/p"
result=1
# The browser script names each step it needs, because Nodes, broker and Hub
# live on this side.
while IFS= read -r line; do
    line=${line%$'\r'}
    case $line in
        "do: "*) act "${line#do: }" ;;
        "all checks passed") result=0; echo "$line" ;;
        *) echo "$line" ;;
    esac
done < <("${PYTHON_WINDOWS:-python.exe}" -X utf8 -u "$script" --shots "$(wslpath -w "$shots")" ${2:+--only "$2"} 2>&1)
if ((result)); then cp "$state/hub.log" "$shots/failed-hub.log"; fi
exit $result
