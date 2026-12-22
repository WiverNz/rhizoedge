# Issue M13-025 - Add the firmware registry and offline signing

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-013

## Context

Images are flashed from a developer machine and have no signature.

## Goal

The Hub keeps signed images for each board.

## Scope

- Signing tool in Rust with an offline key
- Manifest check in shared code
- Import, list, keep and delete at the Hub
- Read-only download port

## Non-goals

- Installing an image (M13-027)

## Dependencies

- M13-013

## Implementation notes

The Hub never holds the private key. Write down how the key is made, stored and replaced. Design: [Node OTA](../../architecture/node-ota.md#signed-manifest).

## Acceptance criteria

- [ ] A changed byte in the manifest or image is refused.
- [ ] Import works without internet.
- [ ] An image in use cannot be deleted.

## Verification

```bash
cargo test -p rhizo-hub
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/
deploy/docker-compose.yml
```

## Progress, 2026-12-22

Only the page is prepared. It shows board, version, slots and the reason why there is no
update, and lists choosing a version, starting, progress and rollback as planned. There is
no registry, signature or download, so this issue stays open.
