# Issue M0-005 - Implement layered Hub configuration with fail-fast validation

**Milestone:** M0 · **PRD:** [PRD 000](../../prd/000-platform-foundation.md) · **Depends on:** M0-002, M0-004

## Context

ADR-011 specifies configuration layered as defaults -> TOML -> `RHIZO_HUB__*`
env -> flags, with secrets never read from the file. A Hub that starts with a
silently-substituted default is worse than one that refuses to start.

## Goal

Load, validate, and expose the Hub instance configuration (layer L2).

## Scope

- `HubConfig` type covering id, mqtt, storage, control, cloud, api, and log sections
- Layered loading with `__` as the nesting separator
- Validation at startup; invalid configuration exits non-zero with the offending key
- `Debug` impl redacting `password`, `token`, `secret`
- A warning when a password-shaped key appears in the TOML file
- `--config` and `--log-level` flags

## Non-goals

- Node config (L3, M6-013).
- Plant profiles (L4, M5-003).

## Dependencies

- M0-002
- M0-004

## Implementation notes

Choose between `figment` and `config` by comparing the error message for a
malformed key - that is the deciding criterion, since the whole point is a
legible failure. Record the choice in a code comment.

The MQTT password field must exist **only** in the env layer. A password written
into the TOML must be ignored and warned about, not honoured - config files get
pasted into bug reports.

Defaults: `cloud.enabled = false`, `api.bind = 127.0.0.1:8080`,
`control.tick_interval_seconds = 30`, `control.command_ttl_seconds = 120`.

## Acceptance criteria

- [x] Defaults load with no file and no env.
- [x] A TOML file overrides defaults; env overrides the file; flags override env.
- [x] `RHIZO_HUB__MQTT__BROKER_URL` reaches `config.mqtt.broker_url`.
- [x] An invalid value exits non-zero naming the key.
- [x] `format!("{:?}", config)` contains `[redacted]` and no secret.
- [x] A `password` key in the TOML logs a warning and is ignored.
- [x] `cloud.enabled` defaults to `false`.

## Verification

```bash
cargo test -p rhizo-hub config::
cargo run -p rhizo-hub -- --config /nonexistent/bad.toml  # exits non-zero
```

## Tests required

- Layer precedence, one test per layer pair.
- Redaction in `Debug`.
- Invalid value exits with the key named.
- Password-in-file warning.

## Documentation impact

- `.env.example` updated with every variable.

## Files likely affected

```text
crates/hub/src/config.rs
crates/hub/src/main.rs
.env.example
deploy/hub/hub.toml
```
