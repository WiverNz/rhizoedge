# Node camera messages and photo ingest

**Status:** implemented 2026-12-23 in the contract, the Hub, the simulator and
the ESP32-C3/C6 firmware (`spi-camera` images); normative summary in
[mqtt-v1 §5.17](mqtt-v1.md#517-node-cameras-cameraconfig-commandscamera-cameracaptured-cameragrant).
**Decision:** [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) §6 and §7 ·
**PRD:** [PRD 200](../prd/200-universal-esp32-s3-node-and-node-camera.md).
Types: `crates/mqtt-contract/src/payload/camera.rs`. Shared Node logic:
`crates/policy/src/camera.rs`, `firmware/node-app/src/camera_task.rs`. Hub:
`crates/hub/src/ingest.rs`.

All topics are under `rhizo/v1/nodes/{node_id}/` and use the normal envelope.

## Manifest and status

`capabilities.cameras[]` (`CameraCapability`): `camera_id`, `transport`
(`dvp`, `spi_fifo`, `simulated`), `model` as **read from the camera**, never
as provisioned, `healthy`, `jpeg` (`sensor` or `software`), `frame_sizes`,
`default_frame_size`, `controls`, `storage` (`none` or `sd`),
`max_jpeg_bytes`.

`cameras[]` in the retained status (`CameraStatus`): `state` (`off`, `ready`,
`capturing`, `uploading`, `faulted`, `disabled`), `applied_config_version`,
`settings_refused`, `last_ok_ms`, `last_error` (fixed words), `failures_in_row`,
`missed_today`, `taken_24h`, `buffered`.

## `camera/config` (Hub to Node, retained)

```json
{"config_version": 3, "camera_id": "camera-0", "enabled": true,
 "schedule_utc_minutes": [480, 1080], "frame_size": "uxga", "quality": 12,
 "vflip": false, "hmirror": false}
```

- **Its own topic and version**, not part of `node.config`: every Hub-built
  `node.config` other than a person's full PUT carries the pump disabled, so a
  camera setting there would stop watering.
- **Times are UTC minutes.** The Hub converts the owner's local times with the
  camera's IANA `timezone` (or a fixed offset) and republishes when a
  daylight-saving change moves them (checked every minute; a changed
  fingerprint means a new version).
- **Applied settings are acknowledged** by `applied_config_version` in the
  status. Settings outside the compiled limits (more than 48 times, closer
  than 10 minutes also across midnight, quality outside 4-63) are refused:
  the Node keeps the old ones and reports `settings_refused`.
- **Master switch.** `enabled: false` stops scheduled and manual pictures and
  drops a frame waiting for upload. Being retained, it reaches a Node that is
  offline now when it returns; until then the Hub refuses that Node's grants
  with `refused_disabled`, and the Node drops the copy.

## `commands/camera` (Hub to Node, never retained)

`{command_id, camera_id, action: capture|check, issued_at_ms, expires_at_ms}`,
at most two minutes. Refused without a synchronised clock, after expiry,
issued more than a minute in the future, repeated (last 16 IDs), for another
camera, during a dose, and within the compiled limits. No `command.result`; the
outcome is the picture or the status.

## `camera/captured` (Node to Hub)

```json
{"capture_id": "018f...", "camera_id": "camera-0", "taken_at_ms": 1798000000000,
 "trigger": "schedule", "command_id": null, "bytes": 284113,
 "sha256": "3f1c...", "frame_size": "uxga", "lights_on": ["light-1"],
 "light": [{"sensor_id": "lux-0", "kind": "illuminance", "value": 812.5, "at_ms": 1797999990000}]}
```

- `capture_id` is a UUID made by the Node from 16 random bytes; one picture,
  one ID.
- `sha256` is sent when the camera can read the frame twice (DVP frame
  buffer, Arducam Mini, simulator). The Arducam Mega cannot, so it sends none;
  the Hub then keeps its own hash of what it received.
- `light` carries readings with **their own times**, never the capture time;
  `lights_on` the lamps lit at capture.
- `trigger: retry` repeats a notice that got no grant, every 60 s, at most
  five times; then the frame is given up and counted as missed.

## `camera/grant` (Hub to Node, never retained)

`result`: `granted` (with `url`, `token`, `expires_at_ms`), `duplicate`,
`refused_disabled`, `refused_invalid` (drop the copy), `refused_quota`,
`refused_rate` (keep it and try later).

- **Idempotent.** The token is an HMAC-SHA-256 of Capture ID, Node, size,
  hash and expiry with a key only this Hub holds (`hub_secrets`, made once,
  survives restarts). The same notice repeated while the grant lasts gets
  the same grant; an expired one is renewed. Nothing secret is stored.
- Grants last 120 s. At most `ingest.per_node_per_minute` new captures per
  Node per minute (default 6), counted in the database.

## The ingest listener

Its own port (`[ingest]`, default `127.0.0.1:8091`), its own router:

| Method and path | Purpose |
| --- | --- |
| `PUT /ingest/v1/captures/{capture_id}` | One granted JPEG |
| `GET /ingest/v1/health` | 204 |

| Answer | When |
| --- | --- |
| 201 | Stored. |
| 200 | Already stored with the same bytes: the answer to the first upload was lost. |
| 401 | No token, unknown capture, wrong or expired token. |
| 409 | Stored with other bytes; or another upload of this capture is running. |
| 411 | No `Content-Length`. |
| 413 | Longer than granted or than 2 MiB. |
| 415 | Not `image/jpeg`, or no JPEG signature. |
| 422 | Shorter than declared (cut off), hash mismatch, or a JPEG that does not decode within the limits. |
| 429 | More attempts than the per-Node rate. |
| 503 | Storage failure. |
| 507 | No room after retention. |

- **No temporary files.** The body is read into memory up to the granted
  length only; a crash leaves nothing to clean up.
- **One upload per capture at a time**; a concurrent one gets 409.
- **Decode limits:** at most 4096 px a side, 16.8 megapixels and 128 MB of
  decoder memory, one decode at a time, off the async workers.
- **Atomic storage.** Every plant region, its quality check, the capture's
  state and the camera's last picture are one transaction; photo IDs derive
  from Capture ID and plant, so a retry after a crash cannot store twice.
- **Binding:** loopback unless `ingest.trusted_lan = true`; plain HTTP is
  accepted only then, logged as a trusted bench, not ready for use. The admin
  API never listens here. TLS on this listener and on MQTT (M14-011) come
  before any use outside the trusted bench.

## Node behaviour that the messages rely on

- **No clock, no picture.** Nothing scheduled, no command accepted.
- **Each scheduled time once.** The persisted ledger keeps the last slot (UTC
  day and minute); a reboot or the clock moving back cannot repeat it. A slot
  found more than 30 minutes late is recorded missed, not taken late.
- **One budget.** Scheduled and manual pictures share 48 in any 24 hours,
  counted from the persisted ledger, so a clock jump cannot free budget.
  Manual pictures are at least a minute apart.
- **Watering first.** A slot waits while a dose runs and for 30 s after it; a
  dose starting during an exposure stops the picture.
