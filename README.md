# Rhizo Edge

![Rhizo Edge - a seedling with soil sensor, drip emitter and wireless link, beside the Rhizo Edge wordmark](preview.png)

Rhizo Edge is a modular plant care platform built in Rust. It watches the
conditions of every plant, is built to water and light them by rules you can
read, and is designed to prevent unsafe watering even when a connection is lost. Small
**Nodes** measure and act, a **Hub** near the plants decides, and the
dashboard, the optional Cloud or any other system connects through MQTT and a
REST API. The Internet is optional.

Soil telemetry and firmware updates run on real hardware today. Watering and
lighting are implemented and tested in the simulator; **the pump goes on
hardware only after its signal-loss check**
([M11-001](docs/hardware/dfr0523-signal-loss-test.md)).

[Run locally](#run-it-locally) · [Dashboard guide](ui/rhizo-ui/README.md) · [Roadmap](ROADMAP.md) · [Documentation](docs/README.md)

![Node page of the dashboard: the menu, a connection diagram from node-579814 (ESP32-C3) to the soil sensor soil-1, the Node's status, memory and Wi-Fi signal, and the latest moisture, temperature and EC](docs/assets/prototype/interface.png)

## Key features

| Feature | Status |
| --- | --- |
| Soil moisture, temperature and EC history with events, gaps and CSV export | **Real hardware** (SEN0601, ESP32-C3) |
| Signed firmware updates over Wi-Fi with automatic rollback, remote diagnostics and restart | **Real hardware** ([results](docs/operations/firmware-updates.md#results-on-board-1-2026-12-24)) |
| Hardware catalog of 55 boards, models and parts, each with its support level; connection diagrams drawn in Bench Wiring, our wiring tool | **In use** with the bench |
| Plant catalog of 24 species with care ranges and pet-toxicity notes; one sensor can serve several plants, a plant needs no pump | **In the dashboard**; plant bindings tested in software |
| Automatic and manual watering through a safety gate, with limits compiled into the Node | **Software and simulator**; pump not yet on hardware |
| Watering by a Node cut off from the Hub, within the same daily budget | **Software and simulator** |
| Grow lights, rain-aware watering, plant cameras and a photo diary | **Software and simulator**; no lamp, gauge or camera connected yet |
| A full simulator of Nodes, and an optional Cloud that keeps history | **Software**; the Cloud runs on the bench |

"Software" means covered by tests and the end-to-end simulator, not tried on a
board. The [roadmap](ROADMAP.md) has the status of every milestone.

### Platforms

| Node board | Status |
| --- | --- |
| ESP32-C3 (Espressif DevKitM-1) | Runs on the bench, updated over Wi-Fi |
| ESP32-C6 (FireBeetle 2, XIAO, Olimex DevKit-Lipo) | Firmware and update client build; not yet run on a board |
| RP2350 (Raspberry Pi Pico 2 W) | Firmware builds in CI; not yet run on a board, no updates over Wi-Fi |
| ESP32-S3 | Waiting for an Xtensa Rust toolchain that meets the project's Rust version |

## On the bench

A DFRobot SEN0601 probe in a pot measures soil moisture, temperature and
electrical conductivity every 10 seconds. An ESP32-C3 reads it over RS485 and
publishes the samples over MQTT; the Hub stores them in SQLite.

<!-- An HTML table is the only way to size the two pictures side by side. -->
<!-- markdownlint-disable MD033 -->
<table>
  <tr>
    <td width="27%"><a href="docs/assets/prototype/bench.jpg"><img src="docs/assets/prototype/bench.jpg" alt="SEN0601 probe in a pot beside the DFR0845 RS485 adapter, the ESP32-C3 on a breadboard and an oscilloscope"></a></td>
    <td width="73%"><a href="docs/assets/prototype/wiring.svg"><img src="docs/assets/prototype/wiring.svg" alt="Bench Wiring diagram of the soil probe, RS485 adapter, breadboard, ESP32-C3, display and scope leads"></a></td>
  </tr>
  <tr>
    <td>The bench setup</td>
    <td>Wiring as drawn in Bench Wiring on 22 December 2026; electrical continuity is not verified. <a href="docs/assets/prototype/wiring.svg">Full size</a></td>
  </tr>
</table>
<!-- markdownlint-enable MD033 -->

![Moisture, temperature and EC from 23 December 14:00 to 24 December 11:00, with markers for Node restarts, connection changes and recoveries, and a hatched span without valid samples](docs/assets/prototype/history.png)

Twenty-one hours of the real probe during a day of firmware-update testing:
2-minute means with a min-max band, markers for restarts and reconnections, and
hatching where no valid sample exists. A gap stays a gap. The readings are not
calibrated yet, so moisture is a relative index for this pot.

![Hardware catalog in the dashboard: three microcontroller cards, the ESP32-C3-DevKitM-1 marked checked on real hardware and two ESP32-C6 boards marked driver written](docs/assets/prototype/catalog.png)

## How it is built

**The Hub decides; the Node can still say no.** While connected, the Hub
decides whether a plant gets water and how much. The Node checks every command
again against limits compiled into its firmware, which no message, setting or
API call can raise, and against its own leak and tank sensors. Missing, stale
or contradictory input means *do not water*, never *water anyway*
([safety invariants](docs/architecture/safety-invariants.md)).

**Offline is several different things.** Without the Cloud nothing changes;
without the Internet the Hub runs on; and a Node cut off from the Hub keeps
measuring and, only if given a validated offline policy, keeps watering within
the same daily budget, then reports everything when it returns
([connectivity modes](docs/architecture/connectivity-modes.md),
[offline autonomy](docs/architecture/offline-autonomy.md)).

```text
  ESP32 Nodes  ─┐                         ┌─ SQLite (source of truth)
  Simulator    ─┼─ MQTT ─ Mosquitto ─ Hub ┼─ Dashboard (Leptos/WASM, desktop via Tauri)
                │                         └─ Cloud API, optional, history only
                └ same protocol, same safety code
```

Sensing and watering are not tied to one box per plant: a Node declares what it
has, and the Hub binds measurements and pumps to plants, so one room sensor can
serve several plants and a plant needs no pump at all
([deployment model](docs/architecture/deployment-model.md)).

The simulator speaks the same MQTT protocol and runs the same validator and
offline evaluator as the firmware, so the whole system, offline watering
included, is testable without hardware. The firmware's safety logic lives in a
crate with no ESP-IDF dependency and runs its tests on any machine.

## Run it locally

No hardware needed: one broker, one Hub, one simulated Node.

```bash
cp .env.example .env                    # then replace every placeholder
./scripts/mqtt/gen-mosquitto-passwd.sh
docker compose -f deploy/docker-compose.yml up -d --wait mosquitto
```

Then, in two terminals:

```bash
RHIZO_HUB__MQTT__BROKER_URL=mqtt://localhost:1883 RHIZO_HUB__LOG__FORMAT=compact cargo run -p rhizo-hub
cargo run -p node-simulator -- --node-id node-01 --broker mqtt://localhost:1883 --initial-moisture 42 --time-scale 600
```

The Node dries ten simulated minutes per second, and the Hub answers on
`http://localhost:8080` (`curl -s localhost:8080/api/v1/nodes`). For the
dashboard on top, see the [dashboard guide](ui/rhizo-ui/README.md); for the
whole software system verified in one command, `./scripts/ci/run-scenarios.sh`.

| Guide | For |
| --- | --- |
| [Scripts by task](scripts/README.md) | Find a tool for firmware, the bench, MQTT, testing or releases |
| [Local development](docs/testing/local-development.md) | VS Code presets, faults, MQTT, the database, checks before a change |
| [Local bench](docs/operations/local-bench.md) | The real Node with its Hub, Cloud and dashboard; `scripts/bench/bench-deploy.py` |
| [Firmware updates](docs/operations/firmware-updates.md) | Build, sign and install Node firmware over Wi-Fi |
| [Firmware README](firmware/README.md) | Building and flashing the ESP32 image over USB |
| [Releases](docs/operations/releases.md) | Release numbers and which version runs where |

## Technology

Rust everywhere, at MSRV 1.101.0: Tokio, Axum and SQLite (`sqlx`) in the Hub,
PostgreSQL behind the optional Cloud, Eclipse Mosquitto with MQTT 3.1.1 and
QoS 1, `esp-idf-svc` on the ESP32 (a pinned nightly for that crate only,
[ADR-007](docs/adr/007-esp32-rust-framework-and-toolchain.md)), and Leptos,
WASM and Trunk for the dashboard. No JavaScript toolchain.

## Documentation

Start at the [documentation index](docs/README.md). The most useful entry
points:

- [System overview](docs/architecture/system-overview.md) and [component model](docs/architecture/component-model.md)
- [Safety invariants](docs/architecture/safety-invariants.md) and [failure model](docs/architecture/failure-model.md)
- [MQTT protocol v1](docs/protocol/mqtt-v1.md), the normative wire format
- [Architecture decisions](docs/README.md) (ADRs) and [milestone reports](docs/reports/)
- [Home node hardware guide](docs/hardware/home-node-hardware-guide.md)

## Known limits

Rhizo Edge runs on a trusted local network for now, and says so:

- No accounts on the Hub API or the dashboard: whoever reaches the Hub can
  configure Nodes ([M14-012](docs/issues/M14/012-add-api-accounts-and-protected-actions.md)).
- MQTT and firmware downloads are plain on the local network; signing keys are
  development keys ([M14-011](docs/issues/M14/011-add-broker-tls-and-node-certificates.md)).
- No calibrated measurement yet, and no nutrient values from EC: cheap "NPK"
  probes only reformat conductivity, so Rhizo reports EC as EC.
- No machine learning. Planned adaptive watering
  ([ADR-019](docs/adr/019-per-plant-adaptive-water-model.md)) and verified
  delivery ([ADR-020](docs/adr/020-verified-watering-and-delivery-evidence.md))
  are designed, not built.

## License

Rhizo Edge is **source-visible, not open source**. The repository is public so
that the code and its design documents can be read, reviewed, and evaluated.

Publication grants no licence to use the software. Copyright © 2026 WiverNz;
all rights reserved. Without prior written permission you may not use,
copy, modify, distribute, sublicense, sell, create derivative works from, or
incorporate this code - or any part of it - into another product or project.
Commercial and non-commercial use alike require that permission, and enquiries
are welcome.

Rights granted by GitHub's Terms of Service for viewing and forking through
GitHub are unaffected, and third-party dependencies remain governed by their own
licences.

Pictures, fonts and documents of others are listed with their licences in
[THIRD_PARTY_ASSETS.md](THIRD_PARTY_ASSETS.md).

Full terms: [LICENSE](LICENSE).
