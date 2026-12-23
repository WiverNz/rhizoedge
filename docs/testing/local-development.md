# Local Development

> **Prototype priority (2026-11-22):** [ROADMAP](../../ROADMAP.md) defines current scope. Reuse existing functionality; M10 starts without full M9 closure. Run focused tests and one relevant smoke, not every command in this reference. Preserve essential pre-power and watering safety.


How to run, test, and debug Rhizo Edge on a developer machine. No hardware
required for anything in this document.

---

## 1. Prerequisites

| Tool | Version | Needed for |
|---|---|---|
| Rust | **1.100.1**, pinned by `rust-toolchain.toml` | everything |
| Docker + Compose v2 | current | the full topology |
| `sqlx-cli` | `cargo install sqlx-cli --no-default-features --features sqlite,postgres` | migrations, offline query cache |
| `mosquitto-clients` | any | manual MQTT inspection |
| `jq` | any | reading JSON logs |

Firmware and UI toolchains are only needed from M9 and M12 respectively; see
[ADR-007](../adr/007-esp32-rust-framework-and-toolchain.md) and
[ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md).

---

## 2. First run

Three steps, and the middle one is the easy one to forget: the broker refuses
to start without a password file, and that file is generated rather than
committed.

```bash
cp .env.example .env               # replace every change-me-* placeholder
./scripts/gen-mosquitto-passwd.sh  # generates deploy/mosquitto/passwd
docker compose -f deploy/docker-compose.yml up --build -d
```

For a throwaway topology - a development machine, or CI - the first step has a
shortcut that fills every placeholder with random bytes:

```bash
./scripts/gen-dev-env.sh           # writes .env; refuses to clobber an existing one
```

There are **seven** placeholders, not one: the Hub's broker password, the same
value again under `RHIZO_HUB__MQTT__PASSWORD`, and one per entry in
`NODE_IDS`. The two Hub values have to match - one is the account the broker
knows, the other is what the Hub connects with, and when they disagree the
broker answers `NotAuthorized` and nothing else explains why. The script
generates one value and writes it to both, and checks that every id in
`NODE_IDS` has the variable the simulator will look for. CI runs the same
script, so the two paths cannot drift.

`gen-mosquitto-passwd.sh` creates one broker account per entry in `NODE_IDS`
plus the Hub's own, and refuses to run while any password is still a
placeholder. It runs `mosquitto_passwd` inside the same `eclipse-mosquitto:2`
image the broker uses, so nothing needs to be installed locally. Re-running it
is safe - the file is rebuilt from `.env` each time.

Check the broker is up, authenticating, and enforcing its ACLs:

```bash
docker compose -f deploy/docker-compose.yml ps        # expect (healthy)
./scripts/verify-mosquitto-acls.sh                    # expect 8 passed, 0 failed
```

`verify-mosquitto-acls.sh` asserts what
[ADR-012](../adr/012-node-identity-and-provisioning.md) promises: anonymous
and wrong-password connections are refused, a Node can use its own
`rhizo/v1/nodes/{node_id}/#` subtree, and it is denied every other
Node's. Configuring an ACL and enforcing one are different things, and a
typo in the pattern leaves a broker that starts cleanly and protects nothing.

The base Compose file starts the complete software topology: Mosquitto, the
Node simulator, Hub, cloud API, and PostgreSQL. Startup is health
gated, and SQLite, simulator state, broker state, and PostgreSQL use named
volumes. A normal `down` preserves them; the explicit reset is:

```bash
docker compose -f deploy/docker-compose.yml down -v
```

This removes all Rhizo Compose volumes and is destructive. The next `up
--build -d` recreates both databases from their migrations.

To run the Hub on the host against the broker instead:

```bash
RHIZO_HUB__MQTT__BROKER_URL=mqtt://localhost:1883 \
RHIZO_HUB__LOG__FORMAT=compact \
cargo run -p rhizo-hub
```

The complete topology exposes the Hub on 8080, cloud API on 8081, and the
development broker on 1883:

```bash
curl -s localhost:8080/api/v1/overview | jq
curl -s localhost:8080/api/v1/nodes  | jq
curl -s localhost:8080/metrics | grep -E 'nodes_online|pending_cloud_events'
```

### The local bench with its Cloud

The bench Hub that serves a real Node runs with its own Rhizo Cloud on the same
computer ([PRD 132](../prd/132-owner-added-plants-and-hardware.md)). Once:

```bash
python scripts/cloud_token.py      # random token in local/secrets/cloud.env, never printed
```

Then, from WSL:

```bash
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.bench.yml up -d hub
```

`up hub` starts the broker, PostgreSQL and the Cloud API with it, and Docker
brings all of them back after a restart (`restart: unless-stopped`). Do not add
`--no-deps`, or the Cloud stays down. The Hub waits only for the broker: a Cloud
that does not start delays history and photos, never the Hub. The token file
reaches the Hub and the Cloud API only, as `RHIZO_HUB__CLOUD__TOKEN` and
`RHIZO_CLOUD__API_TOKEN`; the Cloud asks for it with every photo request. The
Cloud API (8081) and PostgreSQL (5432) listen on 127.0.0.1 only and are not for
access from outside. After `cloud_token.py --rotate`, recreate both with
`up -d --force-recreate hub cloud-api`.

The Hub page shows the state under "Rhizo Cloud", the same as
`GET /api/v1/sync/status`. Stopping the Cloud (`docker stop rhizo-edge-cloud-api-1`)
turns it to "not reachable"; history and photos wait in the Hub, and both are
sent by themselves once it is started again, within about two minutes of
back-off. Plant photos go without asking the owner in this prototype; asking
first is [M14-017](../issues/M14/017-ask-before-photos-leave-the-hub.md), required
before a public release. The Cloud schema is one baseline,
`migrations/cloud/0001_initial.sql`; after a change to it, recreate the volume:
`docker compose ... rm -sf postgres cloud-api`, `docker volume rm
rhizo-edge_postgres-data`, then `up -d hub` again.

---

## 3. VS Code launch and simulation presets

The normal interactive workflow needs no platform-specific HTTP commands:

1. Run `Mosquitto: up` from **Tasks: Run Task**.
2. Select `Hub + one Node` (or a battery/two-node compound) in **Run and
   Debug**, then press F5.
3. Run any `Rhizo:` task from **Tasks: Run Task**.

The launch compounds remain in `.vscode/launch.json`; the development controls
are Cargo process tasks in `.vscode/tasks.json`, so VS Code starts the same Rust
binary with the same argument boundaries on Windows, Linux, and WSL2. The most
useful tasks are:

- `Rhizo: Hub readiness`
- `Rhizo: show Hub node state...`
- `Rhizo: show plant recommendation...` - after the next simulator sample and
  Hub control tick, inspect the latest decision for a configured plant
- `Rhizo: show latest measurements...` - inspect the latest value the Hub actually
  persisted for every sensor/point/kind stream of the selected Node
- `Rhizo: simulator state`
- `Rhizo: set soil moisture...`
- `Rhizo: simulate event...` (leak, tank, restart, missed wake, disconnect, and
  recovery)
- `Rhizo scenario: dry plant`
- `Rhizo scenario: leak while dry`
- `Rhizo scenario: battery missed wake`
- `Rhizo scenario: recover normal`
- `⚠ Rhizo maintenance: RESET local dev state` - a deliberately separate,
  destructive maintenance task. After stopping the debug session, type `RESET`
  exactly when prompted to remove the configured local SQLite database and the
  simulator state files named by `NODE_IDS`. `rhizo-devctl` validates the
  typed value; the VS Code prompt is not the safety boundary.

VS Code launches use `compact` logging: one event per line, with the component
and the most useful correlation identifier before the message. Levels are
coloured only when stdout is an interactive terminal, so CI logs and redirected
files contain no escape sequences. Set the format to `pretty` when expanded span
and source context is more useful than scanability; production remains `json`.
The normal compounds apply the Dev filter, which keeps Rhizo application code
at DEBUG while holding SQLx, rumqttc, and other dependencies at WARN. Focused
MQTT, Storage, and Full debug compounds are available in **Run and Debug** and
never prompt during a normal F5 launch.

These tasks call `rhizo-devctl`, a development-only Rust binary. It reads
`.env`, with the process environment taking precedence. The Hub remains governed
by `RHIZO_HUB__API__BIND`; the simulator and the tool share
`RHIZO_SIMULATOR__CONTROL_BIND`. Neither address is embedded in a task. An
unspecified Hub bind such as `0.0.0.0:8080` is converted to the corresponding
loopback address only for the client's connection.

Mutation and scenario tasks confirm success from a fresh `/sim/state` read-back,
for example `✓ dry-plant applied: moisture_vwc=20.0`. A successful POST alone is
not reported as success. Multi-step failures name the step that failed and exit
non-zero, so a green task terminal means the displayed state was actually read
from the running simulator.

Mutation and scenario tasks run without revealing or focusing the shared task
panel, so the visible Hub or simulator debug terminal stays in
place. Inspection tasks reveal their terminal because their read-back output is
the purpose of running them.

To verify a fault without enabling per-message DEBUG logs, run `Rhizo scenario:
leak while dry`, then `Rhizo: show latest measurements...`. Select the same
Node and confirm its separate persisted streams show dry `soil_moisture` and
boolean `leak_state=true`. This is raw M5 inspection only; it does not add an M6
leak lockout or irrigation interpretation.

The simulator bind must stay loopback because its control API is a local test
affordance, not a Node or production API. A second simulator can still use
the existing `--control-port` launch override; the standard presets intentionally
control the primary simulator named by `.env`.

The CLI is also available directly when an editor task is inconvenient:

```text
cargo run -p rhizo-devctl -- simulator state
cargo run -p rhizo-devctl -- simulator set-soil 20
cargo run -p rhizo-devctl -- simulator leak on
cargo run -p rhizo-devctl -- simulator tank empty
cargo run -p rhizo-devctl -- simulator missed-wake 1
cargo run -p rhizo-devctl -- simulator disconnect 900
cargo run -p rhizo-devctl -- simulator reconnect
cargo run -p rhizo-devctl -- hub readiness
cargo run -p rhizo-devctl -- hub node-state node-01
cargo run -p rhizo-devctl -- hub latest-measurements node-01
cargo run -p rhizo-devctl -- hub plant-recommendation monstera-01
cargo run -p rhizo-devctl -- reset-local-state --confirmation RESET
```

## 4. Running pieces individually (manual fallback)

Often faster than rebuilding a container:

```bash
# broker only
docker compose -f deploy/docker-compose.yml up mosquitto

# hub on the host, against the containerised broker
RHIZO_HUB__MQTT__BROKER_URL=mqtt://localhost:1883 \
RHIZO_HUB__STORAGE__PATH=./data/hub.sqlite \
RHIZO_HUB__LOG__FORMAT=compact \
RHIZO_HUB__CLOUD__ENABLED=false \
cargo run -p rhizo-hub

# simulator on the host, fast virtual time
cargo run -p node-simulator -- \
  --node-id node-01 \
  --broker mqtt://localhost:1883 \
  --initial-moisture 42 \
  --time-scale 600
```

`RHIZO_HUB__CLOUD__ENABLED=false` is the default and is the normal way to work
on M0-M6: the cloud is genuinely optional
([ADR-003](../adr/003-hub-first-ownership-model.md)).

---

## 5. Watching MQTT directly

The fastest way to understand what is happening:

```bash
# everything
mosquitto_sub -h localhost -u rhizo-hub -P "$MQTT_PASSWORD" -t 'rhizo/v1/#' -v

# commands only - the interesting ones
mosquitto_sub -h localhost -u rhizo-hub -P "$MQTT_PASSWORD" \
  -t 'rhizo/v1/nodes/+/commands/#' -v

# check retained state (should show status and config, and NOTHING on commands)
mosquitto_sub -h localhost -u rhizo-hub -P "$MQTT_PASSWORD" \
  -t 'rhizo/v1/#' -v --retained-only
```

That last command is worth running after any change to the publish paths. A
retained message on a `commands/*` topic is a protocol violation and would cause
repeated watering ([ADR-002](../adr/002-mqtt-topic-versioning-and-qos.md)).

Injecting a command by hand, to test the Node's independent veto:

```bash
mosquitto_pub -h localhost -u rhizo-hub -P "$MQTT_PASSWORD" \
  -t 'rhizo/v1/nodes/node-01/commands/water' -q 1 -m '{
    "v":1,"kind":"command.water","message_id":"018fd7b1-4c2e-7f10-a3b8-9d1e2f304050",
    "node_id":"node-01",
    "data":{"command_id":"018fd7b1-4c2e-7f10-a3b8-9d1e2f304051",
            "requested_ml":10000,"issued_at_ms":1756121500000,
            "expires_at_ms":1756121620000}}'
```

The simulator must clamp or reject this (SAFETY-007). If it delivers 10 000 ml,
that is the most serious class of bug this project has.

---

## 6. Inspecting the database

```bash
sqlite3 ./data/hub.sqlite

.headers on
.mode column

-- latest readings
SELECT node_id, datetime(received_at/1000,'unixepoch') AS t,
       moisture_vwc, tank_level_percent, leak_detected
FROM measurements ORDER BY received_at DESC LIMIT 10;

-- what the machine did
SELECT plant_id, mode, delivered_ml, status,
       datetime(completed_at/1000,'unixepoch') AS done
FROM watering_events ORDER BY completed_at DESC LIMIT 20;

-- rolling 24h total (the SAFETY-006 query)
SELECT plant_id, SUM(delivered_ml)
FROM watering_events
WHERE completed_at > (strftime('%s','now')*1000 - 86400000)
  AND mode IN ('automatic','recommended')
GROUP BY plant_id;

-- current control state
SELECT * FROM irrigation_state;

-- outbox health
SELECT status, COUNT(*) FROM pending_cloud_events GROUP BY status;
```

---

## 7. Accelerated scenarios

Real time makes a watering cycle take an hour. Don't wait:

```bash
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.test.yml \
  up --build --abort-on-container-exit --exit-code-from scenario-runner
```

A single scenario, or the catalogue:

```bash
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.test.yml \
  run --rm scenario-runner --scenario scenario_cloud_outage_recovery
docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.test.yml \
  run --rm scenario-runner --list
```

At `--time-scale 3600` a full multi-dose cycle with two 15-minute absorption
waits finishes in about a second, and the whole catalogue in a few minutes.

**Pass `--build`, or run `build` first.** The overlay's Hub is a *different
binary* from the base topology's: it carries the `e2e-faults` feature, which
compiles in the process-boundary crash hooks SCEN-051 and SCEN-102 arm, and it
is tagged `rhizo-edge-hub:e2e` so it can never be mistaken for an
image anyone might deploy. The runner refuses to start against a build without
them rather than skipping those two scenarios quietly - one of three startup
checks, alongside time-scale agreement across the services and proof that each
Node authenticates as itself rather than as the Hub principal (ADR-012).

The overlay also adds a second simulator in battery mode, `battery-node-01`,
which SCEN-113…SCEN-117 need. It is deliberately not behind a Compose profile:
the command above is the documented way to run the suite, and a default
topology that could not run part of its own suite would make that
documentation false.

---

## 8. Injecting faults (manual fallback)

Prefer `Rhizo: simulate event...` or one of the named scenario tasks in VS
Code. The raw HTTP examples below are useful when inspecting the control API
itself.

```bash
# at startup
cargo run -p node-simulator -- --node-id node-01 --fault leak

# at runtime
curl -X POST localhost:9090/sim/fault -d '{"fault":"leak","enabled":true}'
curl -X POST localhost:9090/sim/fault -d '{"fault":"tank-empty","enabled":true}'
curl -X POST localhost:9090/sim/fault -d '{"fault":"clock-unsync","enabled":true}'
```

The full catalogue is in
[simulator-strategy.md](simulator-strategy.md) §6.

---

## 9. Tests

Day to day, let `scripts/check.py` pick the tests for what changed
([§16](#16-check-levels-and-build-speed)):

```bash
python scripts/check.py quick       # while working
python scripts/check.py standard    # before a commit
```

By hand:

```bash
cargo test --workspace --all-features           # everything
cargo test -p rhizo-domain                      # fast, pure, the common loop
cargo test safety_                              # the entire safety suite
cargo test --test integration                   # needs a broker

cargo test -p rhizo-domain -- --nocapture prop_  # property tests with output
PROPTEST_CASES=10000 cargo test -p rhizo-domain safety_006   # hammer one invariant
```

Broker tests have no default address, because the broker on 1883 may serve a real
Hub, which would store everything they publish. This starts a throwaway broker
with the repository's accounts and ACLs, runs the command and removes it:

```bash
./scripts/test-broker.sh cargo test -p rhizo-hub --test integration -- --test-threads=1
```

`cargo test safety_` is the command that answers "are the invariants still
enforced?". It should be reflexive before pushing anything that touches the
domain crate.

---

## 9. Working with `sqlx` offline mode

`sqlx::query!` verifies SQL against a real schema at compile time. CI has no
database, so an offline cache is committed.

After changing a query or a migration:

```bash
export DATABASE_URL="sqlite://$PWD/data/hub.sqlite"
sqlx database create
sqlx migrate run --source migrations/hub
cargo sqlx prepare --workspace
cargo sqlx prepare --workspace --check   # CI/staleness check
git add .sqlx
```

A stale `.sqlx/` cache produces confusing compile errors. If a query "should
compile" and does not, regenerate the cache first
([ADR-004](../adr/004-sqlite-hub-persistence-model.md)).

**On Windows, use a relative URL.** `sqlite://$PWD/data/hub.sqlite` expands to
`sqlite://D:/...`, which `sqlx-cli` rejects with `(code: 14) unable to open
database file` - it reads the drive letter as an authority. `DATABASE_URL="sqlite://data/hub.sqlite"`
works, and so does running the whole procedure from WSL2.

The cache is committed on purpose and is **not** gitignored: a build with
`DATABASE_URL` unset - every CI job and every fresh clone - reads `.sqlx/`
instead of connecting, and fails with `set DATABASE_URL to use query macros
online, or run cargo sqlx prepare to update the query cache` if it is missing or
stale. One file per checked query is the expected shape.

### If migrations fail with "previously applied but ..."

Either of these means the same thing:

```text
error: migration 2 was previously applied but is missing in the resolved migrations
error: migration 1 was previously applied but has been modified
```

Your `data/hub.sqlite` is older than the current baseline. A pre-release squash
folds development-only migrations into `0001_initial.sql`
([versioning-policy.md](../protocol/versioning-policy.md) §4), which both removes
the files it absorbed and changes the baseline's own checksum - so depending on
what your database had applied, `sqlx` notices one or the other first. **Neither
is a fault to work around, and both have the same remedy.**

Nothing is corrupted: `sqlx` refused and changed nothing. **Recreate the
database:**

```bash
rm -f data/hub.sqlite data/hub.sqlite-wal data/hub.sqlite-shm
export DATABASE_URL="sqlite://data/hub.sqlite"
sqlx database create
sqlx migrate run --source migrations/hub      # expect: Applied 1/migrate initial
```

**Pre-release migration compatibility is intentionally not preserved.** There is
nothing to keep - local databases hold sample data from simulator runs - and the
alternative would be carrying upgrade paths for schemas no deployment has ever
run. This applies only before the first deployment; after that migrations are
immutable and neither error can arise.

---

## 10. Logs

The VS Code profiles correspond to these `RUST_LOG` filters:

| Profile | Filter |
|---|---|
| Dev (normal F5) | `warn,rhizo_hub=debug,node_simulator=debug,rhizo_storage=info` |
| MQTT debug | `warn,rhizo_hub=debug,node_simulator=debug,rumqttc=debug` |
| Storage debug | `warn,rhizo_hub=debug,node_simulator=debug,rhizo_storage=debug,sqlx=debug` |
| Full debug | `debug` |

The Dev profile is intentionally dependency-quiet: application lifecycle and
per-message DEBUG events remain visible without every SQL statement or MQTT
packet. Select a focused compound only when that subsystem is the investigation.

### Expected scenario logs through M5

Simulator scenarios mutate the physical model; they do not create a Hub
plant, binding, or measurement policy. Plant-level the Hub logs therefore require
a configured plant bound to that simulator sensor. After the next published
sample and 30-second Hub evaluation tick, change-only logging behaves as
follows:

| Scenario | Immediate feedback | Expected Hub application log |
|---|---|---|
| `dry plant` | devctl confirms the read-back moisture | `recommendation changed` and `plant state changed` at INFO, only if the configured plant's decision/state actually changes |
| `leak while dry` | Simulator warns about fault injection; devctl confirms moisture and leak | the same dry-plant transitions if dryness changes the M5 result; **no leak lockout log before M6**, because M5 does not interpret a detected leak as an irrigation lockout |
| `recover normal` | devctl confirms moisture, leak, tank, connectivity, and remaining faults | recommendation/state recovery at INFO, only if those M5 values change |
| `battery missed wake` | devctl confirms the active missed-wake fault | `node missed its expected wake` at WARN when the Hub health timer crosses the announced wake deadline |

Hub also logs Node connectivity/reconciliation events from their persisted
M4 transitions, configuration drift detection/recovery, measurement-threshold
warning/recovery, and stale telemetry. Repeated status, telemetry, replay, and
steady evaluation ticks do not create INFO events. Use
`Rhizo: show plant recommendation...` to distinguish “the value has not changed”
from “this simulator is not bound to that plant.”

```bash
RHIZO_HUB__LOG__FORMAT=compact \
RUST_LOG=warn,rhizo_hub=debug,node_simulator=debug,rhizo_storage=info \
cargo run -p rhizo-hub

# JSON output, filtered
docker compose logs -f hub | jq 'select(.fields.plant_id == "monstera-01")'
docker compose logs -f hub | jq 'select(.level == "ERROR")'

# per-module verbosity beyond a profile
RUST_LOG=warn,rhizo_hub=debug,rhizo_hub::pipeline=trace cargo run -p rhizo-hub
```

INFO should be quiet - a few lines per hour. If INFO is noisy, something is
logging a per-message event at the wrong level
([ADR-010](../adr/010-observability-strategy.md)).

---

## 11. Common problems

| Symptom | Cause | Fix |
|---|---|---|
| Hub starts, no telemetry | broker auth failure | check `.env`; `docker compose logs mosquitto` |
| `SQLITE_BUSY` under load | two writers | all writes go through the pipeline task ([ADR-004](../adr/004-sqlite-hub-persistence-model.md)) |
| `sqlx` compile errors after a schema change | stale offline cache | `cargo sqlx prepare` (§9) |
| Plant never leaves `Lock(StaleData)` | simulator not publishing, or scale mismatch | check `--sensors`; confirm Hub and simulator use the same `--time-scale` |
| Plant never waters despite dry soil | `auto_watering_enabled` is `false` | it defaults to false by design ([ADR-011](../adr/011-configuration-and-secrets-model.md)) |
| Watering cycle never completes in a test | real time, not virtual | set `--time-scale` |
| `pending_cloud_events` grows forever | `cloud.enabled=true` with no cloud running | set it to `false`, or start the cloud |
| Node rejects every command | `clock_synced: false` | confirm the Hub is publishing `hub.time` on the Node's `time` topic; in the simulator, clear the `clock-unsync` fault |

---

## 12. Before opening a change

```bash
cargo fmt --all
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
cargo run -p rhizo-docscheck
docker compose -f deploy/docker-compose.yml config >/dev/null
```

If the change touches either firmware-shared crate, also:

```bash
cargo build -p rhizo-mqtt-contract --no-default-features --target thumbv7em-none-eabi
cargo build -p rhizo-policy --no-default-features --target thumbv7em-none-eabi
```

Those commands stop a `std`-only dependency from silently breaking the firmware
build, which ordinary host tests do not exercise
([ADR-001](../adr/001-rust-workspace-and-crate-boundaries.md)).

---

## 13. The firmware (from M9)

**`cargo test --workspace` from the repository root does not reach it.** The
firmware is two workspaces, both excluded from the root one, and the split
matters:

```bash
# The safety logic. No board, no ESP-IDF, no nightly, no setup at all.
cd firmware/node-app
cargo fmt --all --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features            # 139 tests, seconds
```

This is where SAFETY-001, -002, -007, -011, -012, -013, -015, -016, -019, -020
and -021 are covered for the Node, where the simulator/firmware conformance
suite lives, and where the structural board-isolation checks run. **If you touch
either shared crate, run it** - the conformance suite is what catches the
firmware and the simulator drifting apart, and no type system does that job.

Building the image itself needs the ESP toolchain and is a separate concern:

```bash
cd firmware/esp32-node
cargo build --locked --release
```

Setting that up is documented in [firmware/README.md](../../firmware/README.md)
and, with the findings behind each step, in
[ADR-007](../adr/007-esp32-rust-framework-and-toolchain.md) §Toolchain setup.
Three things bite on Windows and all three are recorded there: `espup` must be
installed with `--targets all --std` or the build fails in bindgen six minutes
in, the export script's `PATH` entry is required as well as `LIBCLANG_PATH`, and
`CARGO_TARGET_DIR` must be 15 characters or fewer.

A cold image build is about six and a half minutes; a warm rebuild is seconds.

---

## 14. Reproducing a CI runner locally

A GitHub runner has **2 vCPUs**. A developer machine may have sixteen times
that, and the difference hides every timing assumption in the scenario suite:
six latent races survived for months and then surfaced one at a time, each
costing a ~30-minute CI round trip, the first time the suite actually ran on a
runner.

**Loading the CPU is not the way to reproduce it.** Busy loops starve
*throughput* but leave `nproc` inside the containers reporting the host's core
count, so their runtimes stay sized for a machine they no longer have. That is
oversubscription a runner never experiences, and it invents failures: it
produced a battery-intent "failure" that the Hub's own log flatly contradicted.

Pin the containers instead, so `nproc` inside them really is 2:

```yaml
# /tmp/cpu2.yml - scratch, not committed
services:
  mosquitto:         { cpuset: "0,1" }
  postgres:          { cpuset: "0,1" }
  cloud-api:         { cpuset: "0,1" }
  rhizo-hub:   { cpuset: "0,1" }
  node-simulator:  { cpuset: "0,1" }
  battery-simulator: { cpuset: "0,1" }
  scenario-runner:   { cpuset: "0,1" }
```

```bash
C=(docker compose -f deploy/docker-compose.yml \
                  -f deploy/docker-compose.test.yml \
                  -f /tmp/cpu2.yml)
"${C[@]}" --profile runner build
"${C[@]}" up -d --wait
docker exec rhizo-edge-hub-1 nproc     # must print 2
"${C[@]}" run --rm --no-deps scenario-runner
"${C[@]}" down --volumes --remove-orphans
```

The suite takes about 570 s under that and 532 s on a real runner - close
enough that a scenario which passes here will pass there.

**Read the script's exit status, never a tally scraped from the log.**
`./scripts/run-scenarios.sh | tail -n` returns *`tail`'s* status, so a piped run
reports success while a scenario has failed, and `grep -c PASSED` over a
truncated tail undercounts. The reliable form is:

```bash
./scripts/run-scenarios.sh > /tmp/scen.log 2>&1; echo "exit=$?"
grep -cE 'PASSED$' /tmp/scen.log        # expect 41
```

**Do not run the scenario suite and `cargo test --workspace` at the same time.**
Both drive the same broker on the same ports, and the result is a scatter of
failures in whichever one you were not thinking about.

---

## 15. Windows and WSL

The same checkout serves both. Everyday work runs from a Windows terminal; the
Docker daemon stays in WSL.

**Set-up.** Windows: the toolchains of the `rust-toolchain.toml` files, Trunk,
`espup` (`--targets all --std`), `ldproxy`, `espflash`, Python with `pyserial`
and Playwright, Git Bash, PowerShell 7, and `docker` as a wrapper that runs
`wsl.exe -d Ubuntu --exec docker`. WSL: add these lines to `~/.zshenv` (zsh) and
`~/.profile` (bash, and `scripts/wsl.py`). They put `scripts/wsl-bin` first in
`PATH`, whose `cargo` builds this checkout in `~/.cache/rhizo-target` on the ext4
disk of WSL, never in `target/`, where Windows builds. The ESP32 image keeps
`firmware/esp32-node/target`, which `esp-flash.sh` flashes.

```sh
export RHIZO_ROOT=/mnt/d/Projects/rhizoedge
[ -f "$RHIZO_ROOT/scripts/wsl-env.sh" ] && . "$RHIZO_ROOT/scripts/wsl-env.sh"
```

`scripts/disk.py` (or `disk.sh`) reports and trims that folder with the same 30 GB limit.

**Windows** (Git Bash or PowerShell, from the repository root):

```bash
cargo test --workspace --all-features --locked
(cd firmware/node-app && cargo test --all-features --locked)
(cd ui/rhizo-ui && trunk build --release)      # browser checks: README "Windows Chrome regression"
cargo run -p rhizo-docscheck
python scripts/assets.py
python scripts/esp-flash.py build             # ESP32-C3 image in D:\rzt-fw, tools in %USERPROFILE%\.espressif
python scripts/esp-flash.py backup NAME       # flash, restore, restore-nvs: as esp-flash.sh
python scripts/wsl.py scripts/test-broker.sh cargo test -p rhizo-hub --test integration
```

Use `python`, not `python3` or `py`, which may start another Python. `bash` in
the Windows `PATH` can be WSL's; Git Bash is `C:\Program Files\Git\bin\bash.exe`.

**WSL** works as before: `./scripts/esp-flash.sh`, `./scripts/esp-status.sh`,
cargo, docscheck. Linux only, started from Windows with `scripts/wsl.py`: the
Docker scenarios and broker tests (`run-scenarios.sh`, `test-broker.sh`,
`verify-mosquitto-acls.sh`, `telemetry.sh`), `disk.sh`, the credential scripts,
`ui/rhizo-ui/tests/hardware.sh`, and the PicoScope and DHO814 tools.
Windows only: `esp-wsl-attach.ps1` and `-detach.ps1`, `picoscope-windows.ps1`,
the WebView2 checks of the desktop build.

Windows reaches the ports of WSL (Hub 8089, Bench Wiring 8765, and the broker
that the Node reaches through `netsh portproxy`) through `wslrelay.exe`, which
`wslservice` starts together with the WSL virtual machine. With no WSL terminal
connected, WSL may stop that machine even while Docker runs in it. Then those
ports and the Node's connection to the broker are gone, and Bench Wiring
(`restart: no`) does not come back by itself. Keep a WSL terminal open, or set
`instanceIdleTimeout=-1` under `[general]` and `vmIdleTimeout=-1` under `[wsl2]`
in `%USERPROFILE%\.wslconfig`; these settings are not yet verified here.

The board belongs to one side at a time. After Windows has opened its COM port,
replug it before `esp-wsl-attach.ps1` (see [firmware/README.md](../../firmware/README.md)).

Measured on 2026-12-23 (i9-13900K, 32 threads, Defender real-time scanning off;
one run each, warm crate cache, sources on NTFS `D:`): a cold workspace build
took 36 s on Windows and 63 s in WSL with the target folder on `/mnt/d`, a
no-op rebuild 4.4 s and 49 s, `git status` 0.05 s and 0.55 s. WSL with its
target folder on its own ext4 disk was fastest for cold builds and tests
(24 s, test run 29 s against 52 s on Windows), hence `~/.cache/rhizo-target`.

## 16. Check levels and build speed

`scripts/check.py` picks the checks from what Git shows as changed
(uncommitted, or `--base REF` for a branch) and runs groups with separate build
folders in parallel. Same commands on Windows (`python`) and in WSL (`python3`):

| Level | When | What |
|---|---|---|
| `quick` | while working | fmt and tests of the changed packages and of every package that uses them; node-app when a crate it builds from changed; the image or app whose own sources changed; Trunk for interface files; docscheck for docs; the test of a changed script |
| `standard` | before a commit | as quick, plus clippy `-D warnings`, doc tests, `--all-features`; node-app with clippy and `no_std`; the ESP32 and RP2350 images when they or a crate they build from changed; Compose config; all script tests |
| `full` | before a release or an architectural change | every component: the above for everything, release Trunk build, browser checks against a local server (`scripts/serve_dist.py`), Tauri, shellcheck, actionlint, the Docker scenarios in three shards, a disk report |
| `hardware` | only for board or Hub page work | read-only board status and `hardware.sh`; flashing, restore and pump checks stay manual ([firmware/README.md](../../firmware/README.md)) |

`--dry-run` prints the plan; `--changed PATH...` plans for those paths instead
of what Git shows. What changed counts staged, unstaged, untracked and deleted
files and both sides of a rename. Reverse dependencies come from `cargo
metadata`; the other workspaces' path dependencies from their `Cargo.toml`;
files a crate reads outside its folder from `EMBEDDED`, which
`scripts/test_check.py` compares with every `include_str!` and test path.
Root configuration (`Cargo.toml`, `Cargo.lock`, `.cargo/`, `.sqlx/`, the
toolchain, `.config/nextest.toml`) selects the whole workspace. A missing tool
(Trunk, Playwright, nextest, Docker) is a SKIP in the summary, not a pass. A
stylesheet or a translation builds the interface only; a firmware edit never
builds Tauri. With [cargo-nextest](https://nexte.st) installed (Windows and
WSL here), runs of three or more packages use it (`.config/nextest.toml`);
otherwise `cargo test`.

**Measurements** (2026-12-23, i9-13900K, 32 threads, Kaspersky exclusions for
the build folders). Before: one run each, the state before these changes.
After: median of three runs, in a separate fresh target folder (Windows) and in
`~/.cache/rhizo-target` (WSL):

| Operation | Before | After, Windows | After, WSL |
|---|---|---|---|
| Clean build, all targets | 63.3 s | 49.5 s (−22%) | – |
| Rebuild without a change | 8.1 s | 0.3 s (−96%) | 0.8 s |
| Rebuild after `git status` | 9.4 s | 0.3 s (−97%) | – |
| Edit in the Hub, rebuild | 11.6 s | 2.9 s (−75%) | 2.9 s |
| Edit in `domain`, rebuild | 11.5 s | 3.1 s (−73%) | 3.2 s |
| Hub edit, `cargo test -p rhizo-hub` | 15.3 s | 7.2 s (−53%) | 6.9 s |
| `cargo test --workspace` | 51.9 s | 26.1 s (−50%) | 16.4 s |
| `cargo nextest run --workspace` | 22.3 s | 14.2 s (−36%) | 8.4 s (−49% against `cargo test`) |
| `check.py quick`, CSS edit | – | 2.6 s | 5.4 s |
| `check.py quick`, Hub edit | – | 6.5 s | 8.2 s |
| `check.py quick`, `domain` edit (Hub tested too) | – | 8.2 s | 7.8 s |
| Debug folder after a clean build | 11 GB | 4.3 GB (−61%) | – |
| `trunk build`, no change / CSS / Rust edit | 6.9 / 6.9 / 7.0 s | 2.5 / 2.4 / 4.6 s | – |
| node-app rebuild / tests | 2.1 / 4.1 s | 0.2 / 1.9 s | – |
| ESP32-C3 image, no change | 4.8 s | 0.3 s | – |
| Docker images, after a doc edit | 30.0 s | 2.6 s (−91%) | – |
| Docker scenario suite, 42 scenarios | 672 s | – | 236 s (−65%), three runs: 263 (with an image rebuild), 236, 236 |

The first of three runs is often slower (a test binary or Trunk built once),
which is why the medians are given.

**Baseline for regressions.** The "After" columns are the baseline. When a loop
feels slow, measure the same operation three times on a warm folder and compare
the median: well over 1.5 times the baseline (a noop above 2 s, a Hub edit above
5 s, `check.py quick` above 15 s, the sharded scenarios above 6 minutes) is a
regression to find, usually something that rebuilds without a changed input.
`cargo build -v` names the reason for each rebuilt crate
(`Dirty ...: the file ... has changed`). Record a new baseline here only when a
change makes a row deliberately slower or faster.

**CI.** CI runs every job on every push, a superset of `standard`, and selects
by path in two places only: the End-to-end workflow runs for everything
`.dockerignore` lets into the images plus the scripts it runs, and the ESP32
images build when `firmware/` or a host crate they build from (`mqtt-contract`,
`policy`, `build-info`) changed. `scripts/test_check.py` fails when either list
falls behind. Script tests are all `scripts/test_*.py` on Linux and Windows,
shellcheck fails on warnings (`-S warning`, as `check.py`), and the interface
workspace has its own job (tests and the release Trunk build).

- `crates/build-info` watched `.git/index`, which its own `git status`
  rewrote, and `.git/packed-refs`, which does not exist here: every build
  rebuilt the Hub, the simulator, the cloud API, the interface and node-app,
  and any edit anywhere did it again. Debug builds now follow only the commit
  ([README](../../README.md)); release builds keep the exact label, including
  a new untracked file in `crates/`, `migrations/` or `tools/` and its removal.
- SQLite counted memory under one process-wide lock: the Hub's 384 unit tests
  took 9 s on 32 threads and 2.7 s on 4. `.cargo/config.toml` builds it without
  that (`SQLITE_DEFAULT_MEMSTATUS=0`), and the dev profile optimises it.
- The dev profile keeps line tables only (file and line in backtraces).
- The Docker context is an allow-list (`.dockerignore`), so documents, scripts
  and firmware no longer rebuild the images. Its 337 files are exactly the
  tracked inputs, `docs/hardware/catalog.json` among them (the Hub embeds it;
  `rhizo-wiring` mounts it at run time).
- rust-analyzer checks in `target/rust-analyzer` (`rust-analyzer.toml`): in
  `target/` it held the build lock and kept proc-macro DLLs open.

**Docker scenarios.** `RHIZO_SCENARIO_SHARDS=3 ./scripts/run-scenarios.sh`
(what `check.py full` runs) starts three topologies at once, projects
`rhizo-e2e`, `rhizo-e2e-2` and `rhizo-e2e-3` with their own network, volumes,
broker, Hub database and PostgreSQL (`deploy/docker-compose.shard.yml`), and
gives each scenario to the shard with the least measured time so far. Every
scenario still resets to its own clean state, all 42 must pass, and nothing is
retried. The images are built once; with no change that takes 5 s, the three
topologies start in 17 s. The floor is SCEN-115 (`scenario_sleep_budget_cooldown`,
214 s alone): 190 sleep cycles of the battery Node in virtual time, so only a
faster clock would shorten it, and that clock's margins are part of what the
scenarios check. Without the variable the script runs one topology, as CI does.
Running in parallel showed one test race, not a product fault:
`scenario_queued_command_expiry` went on when the restarted Node had not yet
synced its clock, and the Node then rightly refused the command as
`clock_unsynced`. The scenario now requires the synced clock before it goes on.

Tried and not adopted: `rust-lld` on Windows (48.1 against 49.6 s clean, 2.8
against 2.9 s after an edit, within noise); all dependencies at `opt-level = 2`
(clean build 102 s, tests no faster with nextest). Considered and not adopted,
as none speeds up the edit-test loop, now 3–8 s: sccache (it cannot cache the
incremental workspace crates that an edit recompiles; it would only help clean
builds, which the cache limits below no longer force), mold (Linux already links
with `rust-lld`; a Hub edit takes the same 2.9 s in WSL as on Windows), BuildKit
cache mounts (only a code change rebuilds the images, cargo-chef layers keep the
dependencies, and the daemon keeps cache mounts under 1.4 GB, less than one
release target, so they would be evicted and refilled).

**Caches.** Build folders are limited to 30 GB each and the Docker build cache
to 30 GB (`builder.gc` in WSL's `/etc/docker/daemon.json`, plus
`scripts/disk.py`). `check.py` runs `disk.py --auto` once a day. Above the limit
it removes, oldest first, the units of abandoned build configurations: a unit
whose crate has a newer build made another way (compiler, profile, flags,
Cargo configuration), where that way is the newest for no crate at all. Build
scripts and proc macros, built another way than the rest, and a crate built
against two variants of a dependency therefore stay. Then incremental data not
touched for two days. It stops at three quarters of the limit and never removes
a current unit: a dependency is built once and looks old for ever, yet the next
build needs it. Tested: a folder with an abandoned and a current profile lost
5.7 GB, and afterwards a rebuild took 0.3 s and a Hub edit 2.9 s. When what is in
use is above the limit, it says so; `disk.py --clean` then also drops
incremental data and the compose projects' old images. `scripts/test_disk.py`
covers these rules.
