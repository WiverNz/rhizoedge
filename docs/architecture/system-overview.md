# System Overview

> **Prototype priority (2026-11-22):** [ROADMAP](../../ROADMAP.md) defines current scope. Reuse existing functionality; M10 starts without full M9 closure. Run focused tests and one relevant smoke, not every command in this reference. Preserve essential pre-power and watering safety.


## 1. What Rhizo Edge is

Rhizo Edge is an **offline-first soil monitoring and fail-safe irrigation platform**.

It measures soil conditions, decides whether a plant needs water, and delivers a
bounded dose through a pump - while guaranteeing that a loss of Internet, cloud,
broker, or power never results in unsafe watering.

The first target is indoor houseplants. The architecture is deliberately shaped so
that greenhouse and field deployments are an extension of the same system rather
than a rewrite.

## 2. The governing principle

> A plant must remain safely monitored and controllable locally even when
> Internet/cloud connectivity is unavailable.

Two corollaries drive nearly every design decision in this repository:

1. **The Edge Controller owns irrigation decisions whenever it is reachable.**
   Neither the cloud nor the UI may command hardware directly.
2. **The Node is the final safety boundary.** Even a correct-looking command
   from a trusted Edge Controller is re-validated on the ESP32 against limits
   compiled into firmware.
3. **An isolated Node is not a useless Node.** A plant-side node explicitly
   provisioned with a validated offline policy keeps that plant alive when it
   cannot reach the Hub - from that policy only, never by improvising
   ([ADR-015](../adr/015-device-offline-autonomy.md)).

"Offline" therefore means three distinct things in this system, and they degrade
different capabilities: **cloud offline**, **site offline**, and **Node
isolated**. See [connectivity-modes.md](connectivity-modes.md); the bare word is
avoided in new documentation.

## 3. System map

One **Rhizo Hub** serves many **Rhizo Nodes**. Sensors, pumps and lamps on a Node
are its **Components**. **Rhizo Cloud** is optional. Words: [glossary](../glossary.md).

```mermaid
flowchart TB
  subgraph HOME[Home network]
    UI[Rhizo UI]
    subgraph HUB[Rhizo Hub]
      EC[Edge Controller<br/>registry, plants, decisions,<br/>safety, commands, REST API]
      MQ[Mosquitto<br/>QoS 1, retained status, Last Will]
      DB[(SQLite<br/>local source of truth)]
      EC --- DB
      EC --- MQ
    end
    subgraph NODES[Rhizo Nodes]
      N1[ESP32 Node<br/>HARD SAFETY LIMITS]
      N2[RP2350 Node<br/>HARD SAFETY LIMITS]
      S[Device Simulator<br/>same protocol and limits]
    end
    C1[Components:<br/>soil probe, tank, leak, pump, lamp]
    UI -->|HTTP| EC
    MQ --- N1
    MQ --- N2
    MQ --- S
    N1 --- C1
  end
  EC -.->|optional, history only| CL[Rhizo Cloud<br/>idempotent ingest, PostgreSQL]
```

### Does the code match this model?

| Goal | State |
|---|---|
| One Hub, many Nodes | Yes. Registry, topics, ACL and commands are per Node |
| Independent of the Hub's hardware | Mostly. Linux containers and one data volume. Installation as a service is M13-009, backup is M13-008 |
| Move from WSL without new firmware | Yes, if the broker keeps its name, or each Node gets the new address over USB |
| Works without the Cloud | Yes, tested since M8 |
| Several Hubs | Prepared. `edge_id` is in the configuration and in the Cloud keys. No common interface yet (M14-015) |

A Hub is a role, not a machine ([ADR-024](../adr/024-hubs-nodes-and-names.md)).
Device management is specified in [PRD 131](../prd/131-device-management.md).

## 4. Trust and authority

| Concern | Authoritative component | Notes |
|---|---|---|
| Irrigation decision while isolated | Node, from a persisted validated policy | bounded subset only; ADR-015 |
| Node capabilities | Node declares; Hub never assumes | ADR-016 |
| Raw measurement truth | Node | Hub may reject, never invent |
| Measurement history | Hub SQLite | Cloud is a replica |
| Plant / irrigation state | Hub | Persisted; survives restart |
| Watering decision | Hub | Cloud and UI have no vote |
| Final actuation veto | Node firmware | Hard limits are compiled in |
| Plant profiles / config | Hub | Cloud does not push config in V1 |
| Long-term history, cross-site view | Cloud | Never required for safety |

The chain of authority is strictly one-directional for actuation:

```text
UI → Hub REST API → Hub domain/state machine → MQTT command → Node veto → pump
```

Any path that shortcuts this chain is a defect, not a feature.

## 5. Data flow in one sentence

Nodes publish telemetry over MQTT QoS 1; the Edge Controller validates,
transport-deduplicates by `message_id`, durably deduplicates/orders logical
effects by stable identities, and persists them transactionally. M4-M7 extend
that delivered M3 pipeline with registry/plant projections, connected safety and
irrigation evaluation, persisted command publication, and an opportunistic cloud
outbox; none of those future stages is implied to exist in M3.

See [data-flow.md](data-flow.md) for the detailed pipeline.

## 6. Why edge-first rather than cloud-first

A cloud-first design fails the core requirement in three ways:

- **Latency of safety.** A leak must lock the pump in the next control cycle,
  not after a round trip that may not complete.
- **Availability.** Home Internet is not reliable enough to gate a pump that
  can flood a floor.
- **Failure blast radius.** A cloud bug should never be able to over-water a
  plant. Making the cloud an append-only sink means it structurally cannot.

The cost is that the Hub must implement persistence, idempotency, and state
recovery itself. That cost is accepted deliberately and is the substance of
milestones M3-M6.

## 7. Development strategy: simulator before hardware

The Device Simulator implements the *same* MQTT protocol as the ESP32 firmware
and is the primary development target for M0-M8. This makes roughly the entire
control plane buildable and testable before any electronics exist.

The hard requirement that follows:

> Replacing the simulator with a real ESP32 changes the Node implementation -
> never the MQTT protocol or the Edge Controller architecture.

Milestones M0-M8 must therefore pass with **no hardware attached**.

## 8. Technology summary

| Layer | Choice | ADR |
|---|---|---|
| All software and firmware | Rust **1.100.1** (host); see ADR-007 for firmware | [ADR-001](../adr/001-rust-workspace-and-crate-boundaries.md) |
| Async runtime (host) | Tokio | ADR-001 |
| Broker | Eclipse Mosquitto | [ADR-002](../adr/002-mqtt-topic-versioning-and-qos.md) |
| MQTT client (host) | `rumqttc` | ADR-002 |
| Hub storage | SQLite via `sqlx` | [ADR-004](../adr/004-sqlite-edge-persistence-model.md) |
| Cloud storage | PostgreSQL via `sqlx` | [ADR-005](../adr/005-cloud-event-model-and-idempotency.md) |
| HTTP | Axum | ADR-001 |
| Serialization | `serde` / `serde_json` | ADR-002 |
| Observability | `tracing` + Prometheus text format | [ADR-010](../adr/010-observability-strategy.md) |
| ESP32 | `esp-idf-svc` (std), ESP32-C3 | [ADR-007](../adr/007-esp32-rust-framework-and-toolchain.md) |
| UI | Tauri 2 + Leptos (CSR) + Trunk | [ADR-009](../adr/009-ui-architecture-and-rust-web-stack.md) |

There is **no Go, Node.js, or TypeScript** anywhere in this project. This is a
hard constraint, not a preference.

## 9. Related documents

- [component-model.md](component-model.md) - responsibilities and interfaces per component
- [data-flow.md](data-flow.md) - ingestion and control pipelines
- [deployment-model.md](deployment-model.md) - dev, home, and future topologies
- [safety-invariants.md](safety-invariants.md) - the SAFETY-nnn registry
- [failure-model.md](failure-model.md) - enumerated failures and expected behavior
- [dependency-graph.md](dependency-graph.md) - milestone and issue ordering
- [connectivity-modes.md](connectivity-modes.md) - cloud offline vs site offline vs Node isolated
- [offline-autonomy.md](offline-autonomy.md) - the offline policy model and reconciliation
- [hardware-manifest.md](hardware-manifest.md) - discovery, manifest and capabilities (proposed)
- [node-ota.md](node-ota.md) - signed firmware updates (proposed)
- [threat-model.md](threat-model.md) - trust boundaries and what survives a compromise
- [time-model.md](time-model.md) - clock semantics (safety-relevant)
- [configuration-model.md](configuration-model.md) - configuration ownership layers
