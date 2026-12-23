# Issue M13-025 - Add the firmware registry and offline signing

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. **Required before any public release** ([ROADMAP](../../../ROADMAP.md#before-any-public-release-2026-12-23)). See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-013

## Context

Images are flashed from a developer machine and have no signature.

## Goal

The Hub keeps signed images for each board.

## Scope

- Offline signing with OpenSSL 3.5 or later: Ed25519 and SLH-DSA-SHA2-128s, both required ([ADR-028](../../adr/028-cryptography-and-post-quantum-readiness.md))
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
- [ ] A manifest with only one of the two required signatures is refused.
- [ ] Test vectors signed by OpenSSL verify with the RustCrypto code on the host and on each board.
- [ ] Performance and memory, per board (ESP32-C3, RP2350), for Ed25519 and SLH-DSA-SHA2-128s each and together: verify time over 20 runs (median and maximum), stack high-water mark of the verify task (`uxTaskGetStackHighWaterMark` on ESP-IDF, stack painting on the RP2350), lowest free heap during verification, and the image size. Limits: verification below 1 s, at least 2 KB stack and 32 KB heap left, image within its slot. Results go into the issue's report.
- [ ] **Downgrade:** a manifest with a lower `security_epoch`, a lower version without a signed permit, a missing required algorithm, an unknown `alg` or an empty signature list is refused. The required set of algorithms can only grow, and only through a manifest that satisfies the current set.
- [ ] **Key substitution:** keys in the manifest are never trusted. Only keys of the Node's trust store count, selected by `key_id`; an unknown `key_id`, two signatures by the same key, or a key used for another algorithm is refused. A new key enters the trust store only through a manifest signed by the current keys of every required algorithm, and an old key leaves only that way.
- [ ] SLH-DSA is used in its pure form with the fixed context string `rhizo-edge/firmware-manifest/v1` (FIPS 205 §10); a signature made with another context is refused.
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
