# The local bench: start, stop, update, restore

The bench is the Hub that serves the real Node, its own Rhizo Cloud and the
dashboard, all on one computer in Docker inside WSL2. Commands run from the
repository root in WSL (`wsl`, `cd "$(wslpath 'D:\Projects\rhizoedge')"`).
Security decisions: [ADR-028](../adr/028-cryptography-and-post-quantum-readiness.md).

```bash
C="docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.bench.yml"
T="docker compose -f deploy/docker-compose.telemetry.yml"
```

| Service | Reached at | Data |
| --- | --- | --- |
| Hub (`hub`) | 127.0.0.1:8089, no login | volume `rhizo-edge_hub-data` (`hub.sqlite`) |
| Broker (`mosquitto`) | port 1883 on the local network, for the Node | volume `rhizo-edge_mosquitto-data` |
| Hub download listener (`ingest`) | port 8091 on the local network, for firmware updates and camera pictures of Nodes; no admin route | with the Hub |
| Cloud API (`cloud-api`) | 127.0.0.1:8081, token on every `/api/v1` route | none |
| PostgreSQL (`postgres`) | inside the Docker network only | volume `rhizo-edge_postgres-data` |
| Dashboard (project `rhizo-telemetry`) | 127.0.0.1:18081 | none |

## First setup

```bash
cp .env.example .env                 # fill every change-me-* value, or ./scripts/dev/gen-dev-env.sh
./scripts/mqtt/gen-mosquitto-passwd.sh    # broker accounts from .env
python3 scripts/dev/cloud_token.py       # local/secrets/cloud.env and postgres.env, nothing printed
```

`.env` and `local/secrets/` are ignored by Git. Never print or copy them.

The bench may use plain HTTP to the Cloud only because the Compose files set
`RHIZO_HUB__CLOUD__PLAIN_HTTP_ON_LOCAL_NETWORK=true` and the address is the
Docker name `cloud-api`. Any other setup needs `https://`; production also sets
`RHIZO_HUB__CLOUD__REQUIRE_POST_QUANTUM=true` (ADR-028). The broker has no TLS
yet (M14-011): use the bench only on a trusted network.

## Start and status

```bash
$C up -d hub        # broker, PostgreSQL, Cloud API and Hub; never with --no-deps
$T up -d dashboard
$C ps               # all (healthy); postgres shows no host port
curl -s 127.0.0.1:8089/health/ready
curl -s 127.0.0.1:8089/api/v1/sync/status    # "state": "ok" when the Cloud is in step
```

Everything has `restart: unless-stopped` and comes back with Docker. The Hub
waits for the broker only; without the Cloud it works as before and sends
history and photos once the Cloud is back.

## Stop

```bash
$C stop cloud-api              # the Cloud only; the Hub queues meanwhile
$C stop                        # everything; volumes stay
$T stop dashboard
```

Never `down -v`: it deletes the databases.

## Update

```bash
python scripts/bench/bench-deploy.py check     # which images are older than this working tree
python scripts/bench/bench-deploy.py deploy    # rebuild and restart those, nothing else
```

On Windows `check` also prints the P 4390 multimeter bridge, and `deploy` starts it
when the meter cable is plugged in (`--no-dmm` to skip). By hand:
`python scripts/bench/bench-dmm.py start|status|stop`; one process only
([runbook](../hardware/peaktech-p4390.md#running-the-bridge-with-the-bench)).

The script hashes the files each image is built from (the Hub, the Cloud API and the
Bench Wiring bridge `wiring-sync`: their own crates and those they build with; the
dashboard: `ui/rhizo-ui`) and keeps the hash of the last deploy in
`local/bench/deployed.json`. Before the build it tags the image of the *running
container* `before-deploy` (not `:latest`, which an earlier build may have replaced)
and prints that ID next to the new one; to go back: `docker tag
rhizo-edge-hub:before-deploy rhizo-edge-hub:latest && $C up -d --no-build hub`
(`rhizo-wiring-sync` with `docker compose -f deploy/docker-compose.wiring.yml up -d
--no-build sync`). The interface is the `dashboard`
image: a change to `ui/` is not on the bench until it is rebuilt, whatever the Hub
runs. A dashboard tab that stayed open shows *A new version of the dashboard was
deployed* within a minute and reloads on request. By hand, the same is:

```bash
export RHIZO_BUILD_VERSION=$(./scripts/release/version.sh)
$C build hub cloud-api && $T build dashboard
$C up -d --no-build hub && $T up -d --no-build dashboard
```

The pump and lights stay off across a Hub restart; the Node keeps its limits.

- **Hub schema** (`migrations/hub/0001_initial.sql`, one baseline in the
  prototype): back up first (below), rehearse on a copy, then, with the Hub
  stopped, `scripts/database/addobjects.py /db/hub.sqlite /m/0001_initial.sql` in a
  `python:3-alpine` container with the volume at `/db` and
  `migrations/hub` at `/m`. It adds new objects, replaces changed indexes,
  triggers and views, and rebuilds changed tables, keeping every row;
  `--dry-run` checks without writing.
- **Dashboard routes**: the dashboard proxies only the API routes listed in
  `ui/rhizo-ui/Caddyfile`. A new page needs its routes there.
- **Cloud schema** (`migrations/cloud/0001_initial.sql`): back up, then
  `$C rm -sf postgres cloud-api`, `docker volume rm rhizo-edge_postgres-data`,
  `$C up -d hub`. Restore the dump if the data is wanted.
- **Firmware**: `firmware/README.md`, "Flashing and monitoring". Status check
  first, `esp-flash.py backup`, then `flash`; the script keeps the settings.
  Over Wi-Fi: [firmware updates](firmware-updates.md); Windows must let the local
  network reach port 8091 as it does 1883.

## Back up

```bash
mkdir -p local/backups; TS=$(date -u +%Y%m%dT%H%M%SZ)
# Hub: a consistent copy while it runs, kept in the same volume. Photo bytes
# stay out when "photos in backups" is off (Plant cameras page).
docker run --rm --user 10001:10001 -v rhizo-edge_hub-data:/db -v "$PWD/scripts:/s:ro" python:3-alpine \
  python -I /s/hub-backup.py /db/hub.sqlite /db/hub.sqlite.$TS.bak
# Notification secrets (Telegram, SMTP, webhook), if any: kept outside SQLite,
# copied unread with their 0600 mode.
docker run --rm --user 10001:10001 -v rhizo-edge_hub-data:/db alpine \
  sh -c "test ! -d /db/local/secrets || cp -rp /db/local/secrets /db/local/secrets.$TS.bak"
# Cloud: a dump on this computer.
docker exec rhizo-edge-postgres-1 pg_dump -U rhizo -d rhizo --format=custom > local/backups/cloud-$TS.dump
```

`local/backups/` is ignored by Git and holds private data such as photos.

## Restore

```bash
# Hub, with the Hub stopped:
$C stop hub
docker run --rm --user 10001:10001 -v rhizo-edge_hub-data:/db alpine \
  sh -c 'cp /db/hub.sqlite.TS.bak /db/hub.sqlite && rm -f /db/hub.sqlite-wal /db/hub.sqlite-shm'
# The notification secrets, if they were backed up and have changed since:
#   rm -rf /db/local/secrets && cp -rp /db/local/secrets.TS.bak /db/local/secrets
$C up -d hub
# Cloud, into an empty database:
docker exec -i rhizo-edge-postgres-1 pg_restore -U rhizo -d rhizo --clean --if-exists --no-owner < local/backups/cloud-TS.dump
# Images: docker tag rhizo-edge-hub:before-update rhizo-edge-hub:latest, then $C up -d --no-build hub
```

Do not water for 24 hours after restoring an older Hub database: it brings back
an older record of the daily limit.

## Secrets

| Secret | Where | Change |
| --- | --- | --- |
| Hub-Cloud token | `local/secrets/cloud.env` | `python3 scripts/dev/cloud_token.py --rotate`, then `$C up -d --force-recreate hub cloud-api` |
| PostgreSQL password | `local/secrets/postgres.env` | Write a new value into both lines, run `ALTER USER rhizo PASSWORD '...'` through `docker exec -i ... psql -f -` (never on the command line), then `$C up -d --force-recreate postgres cloud-api` |
| Broker passwords | `.env`, `deploy/mosquitto/passwd` | New values in `.env`, then `python3 scripts/mqtt/broker-accounts.py apply --reload` in WSL ([below](#broker-accounts)); a Node needs `provision mqtt` over USB. A new Node: add its id to `NODE_IDS` and its `RHIZO_<ID>_PASSWORD` first |
| Wi-Fi and MQTT on the Node | its NVS | `provision` over USB |
| Telegram bot token | `local/secrets/telegram.rN` in the Hub data volume, mode 0600 | Enter a new token in Notifications, Delivery settings; it is write-only and waiting jobs are cancelled |
| SMTP password | `local/secrets/smtp.rN`, same | A new password in the e-mail section ([channels](notifications.md)) |
| Webhook HMAC or bearer secret | `local/secrets/webhook.rN`, same | A new secret in the webhook section; tell the receiver |
| Home Assistant broker account | `.env` `HOMEASSISTANT_MQTT_PASSWORD`, `deploy/mosquitto/passwd` | `gen-mosquitto-passwd.sh`, reload the broker, update Home Assistant |

For notification files, `N` is the committed `secrets_revision`. Revision zero
uses the original filenames without a suffix. Restore these files and the
database together. See [delivery settings](notifications.md#saving-and-restoring-delivery-settings).

## What was checked

On 2026-12-23: start with one command; a stopped Cloud while the Hub and the
real Node went on; recovery of history and photos; the token on every Cloud
route; the random database password; a Cloud dump restored into a scratch
database. A full Hub restore and an image rollback were not repeated here.

## Broker accounts

A new Node or a changed password goes into the running broker without a
restart. In WSL:

```bash
python3 scripts/mqtt/broker-accounts.py check            # build and test, change nothing
python3 scripts/mqtt/broker-accounts.py apply            # install with a backup, no reload
python3 scripts/mqtt/broker-accounts.py apply --reload   # and reload (owner's approval)
```

The script builds the passwd from `.env` with the rules of
`gen-mosquitto-passwd.sh`, checks every account and a wrong password on a
throwaway broker, saves `local/backups/passwd-<time>.bak`, writes the file in
place (same inode), checks that the container reads exactly those bytes,
reloads with `kill -HUP 1` inside the container and logs every account in on
the running broker with a random client id. Any failure writes the backup back
and reloads again. It prints no secret.

Why, from the 2026-12-27 failure, reproduced on throwaway brokers:

- mosquitto 2.1.2 ends with exit 13 (`Unable to open pwfile`) when a reload
  cannot open the password file. Why the bench file could not be opened at
  that second was not reproduced: a same-inode rewrite, an atomic replace and a
  write from Windows all reloaded fine on `/mnt/d`.
- `docker kill -s HUP` marks the container as stopped by hand, so
  `restart: unless-stopped` did not start it again. The same exit after a HUP
  through `docker exec` is restarted.
- A file replaced by a new inode is invisible to a container on a native Linux
  filesystem; on `/mnt/d` the container followed the path. The script refuses
  when the container does not read the file on disk.

`gen-mosquitto-passwd.sh` remains for the first setup, before a broker runs.
