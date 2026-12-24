# Node management contracts - proposal

> **Not normative.** Nothing here is implemented unless it says "exists".
> [mqtt-v1.md](mqtt-v1.md) and [http-api-boundaries.md](http-api-boundaries.md)
> stay the contracts. Each issue moves its accepted part there.

Decisions: [ADR-025](../adr/025-hardware-manifest.md),
[ADR-026](../adr/026-node-firmware-updates.md),
[ADR-027](../adr/027-management-authority-and-security.md).

## Manifest fields

Implemented, see [mqtt-v1 §5.5](mqtt-v1.md#manifest---normative). Still proposed,
for signed updates: `firmware.image_sha256` and `firmware.security_epoch`, and the
commands `restart`, `diagnostics` and `update` in `commands`.

## Management command

> **Implemented 2026-12-24** for `update`, `cancel_update`, `rollback`, `diagnostics`
> and `log_level`; normative in [MQTT v1 §5.18](mqtt-v1.md#518-node-management-commandsmanage-and-diagnostics),
> which differs from this proposal in two points: results and progress travel in the
> retained `node.status` (`update`), not on `commands/result`, and diagnostics answer on
> their own topic `diagnostics`. `restart` and `scan` are not built (M13-023).

One new exact topic, `commands/manage`, never retained:

```json
{
  "v": 1, "kind": "command.manage",
  "message_id": "018fd7b1-...", "node_id": "node-01",
  "data": {
    "command_id": "018fd7b1-...",
    "action": "restart",
    "issued_at_ms": 1756121500000,
    "expires_at_ms": 1756121620000
  }
}
```

| Action | Parameters | The Node refuses it when |
| --- | --- | --- |
| `restart` | none | the pump runs, a dose is open, or a restart happened less than 10 min ago |
| `diagnostics` | none | an answer was sent less than 1 min ago |
| `scan` | `bus` | the pump runs |
| `update` | manifest, signature, artifact path | see [Node OTA](../architecture/node-ota.md) |
| `cancel_update` | none | the new image is already selected |

The Node answers on the existing `commands/result` with `completed` or a refusal
reason. An unknown action is refused as `unsupported`. Update progress goes to
`node.status` as `update: { state, version, percent }`.

Why one topic for all of these: a Node subscribes to an exact list, so each new
topic is a protocol change. Watering, calibration and light keep their own
topics. No management action can start an actuator.

Existing paths stay as they are:

| Wish | Path today |
| --- | --- |
| Stop the pump | `POST /nodes/{id}/pump/stop` publishes a configuration with the pump disabled |
| Telemetry interval, power mode | Versioned retained `config`. The newest version wins, so nothing old is replayed |
| Calibration | `command.calibrate`, through the full water gate |

## Command lifecycle

```mermaid
stateDiagram-v2
  [*] --> Requested
  Requested --> Rejected: not allowed or not supported
  Requested --> Held: Node sleeps
  Held --> Cancelled: user cancels or the intent expires
  Held --> Published: Node is awake, checks run again
  Requested --> Published: Node is online
  Published --> Refused: Node says no
  Published --> Running: Node accepts
  Running --> Completed
  Running --> Failed
  Published --> Expired: Node reports it came too late
  Published --> Unknown: no answer in time
  Running --> Unknown: Node vanished
  Unknown --> Completed: late result arrives
  Unknown --> Failed: late result arrives
```

| Rule | How |
| --- | --- |
| Command ID | UUIDv7, created once by the Hub. A retry reuses it |
| Expiry | 120 s, as today. The Node checks it. An unsynchronised clock means refusal |
| Idempotency | The Node keeps recent IDs and results over a restart and repeats the stored result |
| API retries | The client sends `Idempotency-Key`. The Hub returns the first answer (exists) |
| Offline Node | Refused at once with `node_offline`. No queue |
| Sleeping Node | An intent with its own deadline. No command exists until the Node is awake |
| Held `restart`, `update` | Only the newest intent of each action is kept |
| Timeout | `unknown`, never "failed, try again". An open dose counts as delivered |

An expired command cannot run after a reconnect or wake for three independent
reasons: commands are not retained, the session is clean, and the Node checks
the expiry. This holds as long as the Hub's clock is honest; see the
[threat model](../architecture/threat-model.md#what-survives-a-compromised-hub).

```mermaid
sequenceDiagram
  participant U as UI
  participant H as Hub
  participant N as Node (sleeping)
  U->>H: POST restart, Idempotency-Key
  H->>H: role, supported, rate limit, audit
  H-->>U: 202 held for wake
  N->>H: status online
  H->>N: hub.time
  H->>H: check the request again
  H->>N: commands/manage, new command_id, 120 s
  N->>N: check expiry, duplicate, pump off
  N->>H: result completed (stored first)
  H->>N: result ack
  N->>N: restart
```

## REST API

| Route | Purpose | State |
| --- | --- | --- |
| `GET`, `PATCH /api/v1/hub` | Hub ID, name, version | exists |
| `PATCH /api/v1/nodes/{id}` | Node name | exists |
| `PATCH /api/v1/nodes/{id}/components/{component_id}` | Component name | exists |
| `GET /api/v1/hub/status` | Counts, services, versions, problems | exists |
| `GET /api/v1/hardware/nodes` and `/{id}` | Filtered pages, one Node with its Components | exists |
| `GET /api/v1/nodes/{id}/commands` | Command history | exists |
| `POST /api/v1/nodes/{id}/commands/manage` | Restart, diagnostics, scan | M13-023 |
| `GET /api/v1/commands/{id}`, `GET /api/v1/intents/{id}` | State of an action | exists for watering |
| `GET /api/v1/firmware`, `POST /api/v1/firmware`, `DELETE /api/v1/firmware/{id}` | List, import and delete signed releases | exists (M13-025) |
| `GET /api/v1/nodes/{id}/firmware`, `POST .../firmware/update`, `.../firmware/rollback`, `.../firmware/cancel` | Releases that fit, update, rollback, history | exists (M13-027) |
| `GET`, `POST /api/v1/nodes/{id}/diagnostics`, `POST .../log-level`, `PUT .../experimental` | Remote diagnostics, log level, experimental Node | exists |
| `POST /api/v1/rollouts`, `POST /api/v1/rollouts/{id}/stop` | Staged rollout | M13-029 |
| `GET /api/v1/audit` | Which changes were asked for | exists, without accounts |

There is no route for "all Nodes" except a rollout. Stopping pumps is the only
fleet-wide action that needs no extra approval.

## Several Hubs

Local topics stay `rhizo/v1/nodes/...`, because every Hub has its own broker.
Only the Cloud needs to tell Hubs apart, and it already stores history by
`(hub_id, event_id)`. A future Cloud interface addresses a Node as
`(hub_id, node_id)`. A Cloud request becomes an ordinary request at the Hub
and passes the same checks. See [ADR-024](../adr/024-hubs-nodes-and-names.md).
