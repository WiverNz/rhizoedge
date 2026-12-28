# Issue M8-001 - Add Dockerfiles for the Rust services

**Milestone:** M8 · **PRD:** [PRD 080](../../prd/080-end-to-end-test-environment.md) · **Depends on:** M7-015

## Context

M8 requires one command to start the full topology. That needs images, built
reproducibly and small enough to rebuild often during development.

## Goal

Containerise the Hub, simulator, and cloud API.

## Scope

- Multi-stage Dockerfiles with `cargo chef` or an equivalent dependency cache
- Slim runtime images (distroless or debian-slim)
- Non-root user
- Correct signal handling so SIGTERM reaches the process
- `.dockerignore` excluding `target/` and local data

## Non-goals

- The UI image - it is a desktop app (ADR-009).

## Dependencies

- M7-015

## Implementation notes

Signal handling is the one that bites: without an init or correct PID 1
behaviour, `docker compose stop` sends SIGTERM to a shell rather than the
binary, and the graceful shutdown path (M3-014) never runs. Test it explicitly.

Dependency caching matters here more than image size - the whole suite is
rebuilt on every change during M8 development.

## Acceptance criteria

- [x] All three images build.
- [x] A dependency-only change rebuilds quickly (cache hit).
- [x] Images run as non-root.
- [x] **SIGTERM reaches the process and triggers graceful shutdown.**
- [x] Images are under 100 MB.
- [x] `.dockerignore` excludes build artefacts.

## Verification

```bash
docker compose build
docker compose up -d hub && docker compose stop hub
docker compose logs hub | grep 'graceful shutdown'
```

## Tests required

- Build succeeds.
- **Graceful shutdown on `docker compose stop`.**

## Documentation impact

- None.

## Files likely affected

```text
deploy/hub/Dockerfile
deploy/cloud/Dockerfile
deploy/simulator/Dockerfile
.dockerignore
```

## Rust 1.101.0 base image (2026-12-26)

Follow-up after the move to Rust 1.101.0 (commit 748d2ef). The delivered
criteria above stay as they are; this section tracks one open blocker.

**Blocker:** Docker Hub has no official `rust:1.101.0-bookworm` yet
(rust-lang/docker-rust#309 open; no 1.101 tag on Docker Hub, checked
2026-12-26). The first e2e run on 748d2ef failed in "Build full topology with
cached layers": `rust:1.101.0-bookworm: not found` (run 51854422283).

**Current state:** since commit 95aff76 all six Dockerfiles (`deploy/*.Dockerfile`,
`ui/rhizo-ui/Dockerfile`) build on the published `rust:1.100.1-bookworm` and
install exactly 1.101.0 with `rustup`, marked as temporary in a comment.

Checks done:

- 2026-12-25, locally: all six images built on a 1.101.0 base; sizes equal to the
  1.100.1 images (hub 105 MB, cloud-api 84.5 MB, node-simulator 83.3 MB,
  wiring-sync 82.4 MB, dashboard 73.1 MB); `rhizo-hub --version` and
  `cloud-api --version` start.
- 2026-12-25, locally: the e2e topology (`deploy/docker-compose.yml` +
  `docker-compose.test.yml`, profile `runner`) builds with the workaround;
  `rustup` reports 1.101.0 as the default toolchain.
- CI on 2c83e62: CI run 51860138324 passed; e2e run 51860138320 passed: the build step and the full scenario suite.
- The bench still runs images built on 1.100.1; it was not redeployed.

Conditions for closing this follow-up:

- [ ] `docker manifest inspect rust:1.101.0-bookworm` succeeds.
- [ ] The six Dockerfiles go back to `FROM rust:1.101.0-bookworm` alone; the
      temporary `rustup` lines and their comment are removed.
- [ ] CI and End-to-end pass on that commit.
- [ ] `python scripts/bench/bench-deploy.py deploy`, then `python scripts/bench/bench-deploy.py check`
      reports all `ok`, and the dashboard on <http://127.0.0.1:18081> is checked after a
      full page reload.
