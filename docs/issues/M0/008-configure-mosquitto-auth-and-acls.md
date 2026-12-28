# Issue M0-008 - Configure Mosquitto with authentication and per-Node ACLs

**Milestone:** M0 · **PRD:** [PRD 000](../../prd/000-platform-foundation.md) · **Depends on:** M0-001

## Context

ADR-012 makes Node identity a real boundary using the Mosquitto ACL pattern
`rhizo/v1/nodes/%u/#`, which ties a Node's topic subtree to its
authenticated username. Anonymous access is disabled from the first commit -
retrofitting authentication later means a period where it is absent.

## Goal

Provide a Mosquitto configuration enforcing authentication and per-Node topic isolation.

## Scope

- `mosquitto.conf` with `allow_anonymous false`
- An ACL file: `pattern readwrite rhizo/v1/nodes/%u/#` plus a broad `rhizo-hub` user
- `scripts/mqtt/gen-mosquitto-passwd.sh` generating the password file from `.env`
- Persistence and logging configuration

## Non-goals

- TLS (deferred to M13).
- Per-Node certificates (post-V1).
- The provisioning tool (M13-002).

## Dependencies

- M0-001

## Implementation notes

The `%u` substitution is what makes this more than decoration: a Node
authenticated as `node-01` physically cannot publish to
`rhizo/v1/nodes/node-02/...`. This is why ADR-002 puts `node_id`
before the message kind in the topic tree.

The generated `passwd` file must be gitignored. The script reads credentials
from `.env` and runs `mosquitto_passwd -b`.

The `rhizo-hub` account needs `topic readwrite rhizo/v1/#`.

## Acceptance criteria

- [x] An anonymous connection is refused.
- [x] A wrong password is refused.
- [x] `node-01` can publish to its own telemetry topic.
- [x] `node-01` is **denied** publishing to `node-02`'s topic.
- [x] The `rhizo-hub` account can subscribe to `rhizo/v1/nodes/+/#`.
- [x] `deploy/mosquitto/passwd` is gitignored and absent from the index.

## Verification

```bash
docker compose -f deploy/docker-compose.yml up -d mosquitto
mosquitto_sub -h localhost -t 'rhizo/v1/#' -v            # must FAIL (anonymous)
mosquitto_pub -h localhost -u node-01 -P "$P1" -t 'rhizo/v1/nodes/node-02/telemetry' -m '{}'  # must FAIL
```

## Tests required

- Manual verification here; automated as an integration test in M2-012.

## Documentation impact

- docs/testing/local-development.md already documents the mosquitto_sub commands.

## Files likely affected

```text
deploy/mosquitto/mosquitto.conf
deploy/mosquitto/aclfile
scripts/mqtt/gen-mosquitto-passwd.sh
.gitignore
```
