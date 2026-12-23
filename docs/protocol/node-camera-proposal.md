# Node camera messages and photo ingest (proposal)

**Status:** proposed 2026-12-23 for the one-pass implementation of
[PRD 200](../prd/200-universal-esp32-s3-node-and-node-camera.md). When it is
built, the MQTT parts move into [mqtt-v1](mqtt-v1.md) as §5.17 to §5.19 and
the HTTP part into [http-api-boundaries](http-api-boundaries.md).
**Decision:** [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) §6.

All topics are under `rhizo/v1/nodes/{node_id}/` and use the normal envelope,
expiry and deduplication. Everything is additive: a Node or Hub that does not
know these topics ignores them.

## Manifest: the `camera` Component

A Node with a provisioned camera declares one Component of kind `camera`:

```json
{
  "component_id": "camera-0",
  "kind": "camera",
  "model": "ov5640",
  "evidence": "detected",
  "capabilities": {
    "frame_sizes": ["uxga", "hd", "svga", "vga"],
    "default_frame_size": "uxga",
    "jpeg": "sensor",
    "controls": ["vflip", "hmirror", "white_balance", "exposure", "quality"],
    "storage": "sd",
    "max_jpeg_bytes": 1048576
  }
}
```

`model` is what the driver detected from the sensor ID (`ov2640`, `ov3660`,
`ov5640`, `gc2145`), never what was provisioned. `jpeg` is `sensor` or
`software` (GC2145). `storage` is `none` or `sd`.

## `camera/captured` (Node to Hub, QoS 1, not retained)

```json
{
  "capture_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304061",
  "component_id": "camera-0",
  "taken_at_ms": 1798000000000,
  "trigger": "schedule",
  "command_id": null,
  "bytes": 284113,
  "sha256": "3f1c...e9",
  "width": 1600,
  "height": 1200,
  "frame_size": "uxga",
  "quality": 12,
  "lights_on": ["light-1"],
  "buffered": false
}
```

| Field | Rule |
|---|---|
| `capture_id` | UUIDv7 made by the Node. Unique per picture; the Hub stores a picture once per ID. |
| `trigger` | `schedule`, `manual` (a `commands/camera` command, then `command_id` is set) or `retry` (from the SD buffer). |
| `bytes` | 1 to `max_jpeg_bytes`. |
| `sha256` | Lowercase hex of the JPEG. |
| `lights_on` | Light channels on at the moment of capture, for comparable pictures. |
| `buffered` | True when the picture comes from the SD ring after an outage. |

## `camera/grant` (Hub to Node, QoS 1, never retained)

```json
{
  "capture_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304061",
  "result": "granted",
  "url": "http://192.168.1.10:8091/ingest/v1/captures/018fd7b1-4c2e-7f10-a3b8-9d1e2f304061",
  "token": "base64url 32 bytes",
  "expires_at_ms": 1798000120000
}
```

`result` is `granted`, `duplicate` (already stored: the Node drops its copy),
`refused_disabled`, `refused_quota`, `refused_rate` or `refused_size`. The
Hub keeps only the SHA-256 of the token. A token is bound to the Capture ID,
the Node, the size and the hash, is valid for 120 s and for one stored
picture. A Node with no grant after 60 s keeps the picture (SD) or drops it.

## `commands/camera` (Hub to Node, never retained)

```json
{
  "command_id": "018fd7b1-4c2e-7f10-a3b8-9d1e2f304062",
  "component_id": "camera-0",
  "action": "capture",
  "issued_at_ms": 1798000000000,
  "expires_at_ms": 1798000060000
}
```

`action` is `capture` or `check` (initialise, read the sensor ID, power
down). The Node refuses an expired, repeated or out-of-order command, any
command without a synchronised clock, a capture within its compiled minimum
gap, and any capture during a dose. The outcome is a `command.result` with
`status` `done`, `refused` (with a reason) or `failed`.

## Camera settings in `config` (retained)

```json
"camera": {
  "enabled": true,
  "schedule_minutes": [540],
  "utc_offset_minutes": 60,
  "frame_size": "uxga",
  "quality": 12,
  "vflip": false,
  "hmirror": false,
  "white_balance": "auto",
  "exposure": "auto"
}
```

The Node clamps to its compiled limits: at most 48 entries, at least 10
minutes apart, frame size within its capabilities, quality 4 to 63. Out of
range is refused, not clamped silently: the Node reports the refused key in
its status. `enabled: false` stops every scheduled picture; the owner's
master switch in the Hub sends it.

## Camera status (in the retained `status`)

```json
"camera": {
  "state": "ready",
  "model": "ov5640",
  "last_ok_ms": 1798000000000,
  "last_error": null,
  "failures_in_row": 0,
  "missed_today": 0,
  "buffered": 0,
  "buffer_bytes": 0
}
```

`state`: `off` (not provisioned or disabled), `ready`, `capturing`,
`uploading`, `faulted` (backing off), `disabled_after_faults`.

## Photo ingest listener (HTTP)

A separate listener in the Hub process, its own port (default 8091), its own
router. It serves only:

| Method and path | Purpose |
|---|---|
| `PUT /ingest/v1/captures/{capture_id}` | Upload one granted JPEG |
| `GET /ingest/v1/health` | 204, for the Node's connectivity check |

Request: `Authorization: Bearer <token>`, `Content-Type: image/jpeg`,
`Content-Length` equal to the granted `bytes`, `X-Rhizo-Sha256` equal to the
granted hash. Body streamed to a temporary file with a hard cap.

| Answer | When |
|---|---|
| 201 | Stored. The Node deletes its copy. |
| 200 | Already stored with the same hash (a retry). |
| 401 | No token, an unknown, expired or used token, or one for another ID. |
| 409 | The ID is stored with another hash. |
| 411 / 413 | No length, or a length above the grant or the global cap (2 MiB). |
| 415 | Not `image/jpeg`, or the body does not start with the JPEG signature. |
| 422 | Length or hash mismatch, or the JPEG does not decode. Nothing stored. |
| 429 | More than the per-Node rate (proposed 6 a minute) or global rate. |
| 507 | The storage limit would be exceeded and nothing older may go. |

An interrupted upload leaves nothing: the temporary file is deleted, the
grant stays valid until it expires, and the Node may PUT again from the
start. No partial resume in the first version.

Binding: `127.0.0.1` unless `ingest.trusted_lan = true` names a LAN
address. Plain HTTP only with that setting, and the Hub then logs and shows
"trusted bench, not ready for use". TLS on this listener and MQTT TLS
(M14-011) are required before use outside the trusted bench.
