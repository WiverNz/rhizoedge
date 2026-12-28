# Notification channels: Telegram, e-mail, webhooks, Home Assistant

How to set up the delivery channels of the local Hub (M13-007,
[ADR-034](../adr/034-events.md)). Every channel is off until enabled in
Notifications, Delivery settings on the dashboard. Events, alerts and the
inbox work without any of them, and no channel can water, clear a lockout or
change a limit.

Secrets (bot token, SMTP password, webhook secret) are write-only fields. The
Hub keeps each in its own file under `local/secrets/` in its data volume, mode
0600, never in SQLite, Cloud sync, events, exports, logs or API answers. The
[bench backup](local-bench.md#back-up) copies that folder unread.

## Saving and restoring delivery settings

The dashboard edits the revision it opened. If another tab saves first, reload
the page and reapply your changes. API clients read `settings.revision` from
`GET /api/v1/notifications/settings` and send it back inside `settings` on
POST. Each successful save returns the new `revision`, even for edits without
a new secret. A missing revision means zero. HTTP 409 (`settings_changed`)
leaves the stored settings and credentials untouched.

The Hub chooses `secrets_revision`. Generation zero reads the original
`telegram`, `smtp` and `webhook` files. Rotating a credential writes a fresh
set of files such as `webhook.r3`, including unchanged credentials. A failed
save can leave unreferenced files. The next successful rotation skips those
numbers and retires obsolete files, keeping the previous committed set.
Restore the database and its secrets directory from the same backup.
Never select a file by its timestamp or highest number.

Enter credentials in the dashboard, not as files. A plain file (`telegram`,
`smtp`, `webhook`) is read only while `secrets_revision` is 0, that is, until
the first credential is saved through the dashboard or the API. After that a
file placed by hand is not read: the settings page shows that channel's
credential as not configured, and the next rotation retires the file (the Hub
logs a warning). To replace a credential then, save the new one in the
dashboard.

## Checking delivery

After saving, use the test button of the channel. A test goes only to the
saved recipients of that channel, at most one per recipient a minute, and is
listed under the attempts. Deliveries are at least once within the retry
limits: up to eight attempts, from 30 s doubling, respecting `Retry-After`.
A permanent refusal fails at once. A failed delivery is a journal fact only and
never triggers another notification.

## Routing

Without rules, the global filters apply to every enabled channel: critical
only, categories, object IDs, quiet hours (critical bypasses), cooldown,
reminders, escalation, recovery messages. With rules, each rule names a
channel and one configured recipient of it: a Telegram chat ID, an e-mail
address or `webhook`. The highest priority matching rule of a recipient
decides; it gets at most one job per transition. "Check saved routing" shows
the result without sending.

Bench Wiring records stay on this computer: neither they nor the
`observer.unprocessed` problem of a bench record (`bench:<kind>`) go to the
Cloud. Scale alerts (`scale.*`, `reservoir.*`, `watering.not_delivered`,
`dose.mismatch`, `scale.check_calibration`) route like any other; ordinary
mass readings never notify.

Power alerts ([PRD 210](../prd/210-power-management-and-autonomy.md)): `power.energy_low` from
the estimated energy state of a source with a stated energy (critical when critical),
`node.wake_failures` after three wakes in a row that reached nothing, `power.budget` when the
measured energy of 24 hours is above the owner's budget, `power.supply_range` when the monitor's
voltage leaves the owner's range. An announced sleep notifies nothing; a wake that is overdue is
`node.offline`, which never claims an empty power bank.

## Telegram

1. Create a bot with BotFather and copy its token.
2. Send the bot a message, then read your numeric chat ID (for example from
   `https://api.telegram.org/bot<token>/getUpdates` in your own browser).
3. Enter the token, the chat IDs (comma separated), the language and, if the
   dashboard is reachable over HTTPS, the Hub link. Enable Telegram, save, test.

Changing recipients needs the token again. Rotating the token or disabling the
channel cancels waiting jobs.

## E-mail (SMTP)

Fields: server, port, encryption, user name, sender, recipients (up to 10).

- Encryption is TLS (usually port 465) or STARTTLS (usually 587). There is no
  plain mode: a server that does not offer STARTTLS is refused, nothing is sent
  in the clear. Certificates are checked against the system trust store; there
  is no switch to skip that.
- An empty user name sends without login. Otherwise enter the password; it is
  stored in the active SMTP credential file. Many providers need an app password.
- Wrong credentials and 5xx answers fail at once; 4xx and network trouble are
  retried.

## HTTP webhook

Fields: URL, destination, authentication, secret.

- Destination "local network" accepts private addresses only (10/8,
  172.16/12, 192.168/16, 100.64/10, fc00::/7), over HTTP or HTTPS: a home
  server, Node-RED, Home Assistant webhooks. "Internet" accepts public
  addresses over HTTPS only. Loopback is refused in both (inside the Hub's
  container it is the Hub itself), as are link-local (cloud metadata),
  multicast and documentation ranges.
- The name is resolved once per attempt, every address is checked, and the
  request goes only to those addresses, so a DNS answer cannot change between
  the check and the request. Redirects are not followed and count as a
  refusal. 8 s timeout, at most 64 KiB of answer read, no proxy.
- Authentication: HMAC (header `X-Rhizo-Signature: sha256=<hex>` over
  `<X-Rhizo-Timestamp>.<body>`), a bearer token, or none. The secret (16 or
  more characters) is stored in the active webhook credential file. A configured scheme
  without its secret sends nothing.
- 2xx is delivered; 408, 425, 429 and 5xx are retried; anything else fails.

Body, version 1 (no recipient, secret or raw evidence):

```json
{"schema_version":1,"type":"rhizo.notification","hub_id":"home-01",
 "notification_id":42,"episode_id":"0194...","kind":"safety.leak",
 "stage":"active","severity":"critical","object":"node-01 / leak-0",
 "node_id":"node-01","plant_id":null,"component_id":"leak-0",
 "first_at":1767000000000,"created_at":1767000000000,"sent_at":1767000001000,
 "simulated":false,"message":"Rhizo Edge · ...","link":null}
```

Check a signature with the shared secret, for example in Python:
`hmac.new(secret, f"{ts}.".encode() + body, sha256).hexdigest()`. Reject old
timestamps and repeated `X-Rhizo-Delivery` IDs on the receiving side.

## Broker ACL on the bench

Status on 2026-12-26: the repository's `deploy/mosquitto/aclfile` grants the
Hub `homeassistant/#` and defines the read-only `homeassistant` account. The
bench broker has run since 2026-12-24 and reads its ACL only at start or on a
reload, so **the running bench broker still enforces the previous ACL**. The
Home Assistant integration is off, so nothing depends on it yet. The new ACL
was verified on a throwaway broker (`verify-mosquitto-acls.sh`, 23 checks,
including that `homeassistant` cannot publish any Node command, config or
policy topic and cannot read Node telemetry).

Activation at the next bench maintenance, not for this alone:

1. Check the hardware status script and that no dose is running; the pump is
   off.
2. If Home Assistant will be used, add `HOMEASSISTANT_MQTT_PASSWORD` to `.env`.
3. In WSL: `python3 scripts/mqtt/broker-accounts.py apply --reload` (with the
   owner's approval). It tests the new passwd on a throwaway broker, backs up
   and writes the file in place, reloads with HUP inside the container, checks
   every login and rolls back on any failure. Never `docker kill -s HUP`: it
   turns `restart: unless-stopped` off (see
   [local bench](local-bench.md#broker-accounts)).
4. Confirm: the Hub stays `mqtt: subscribed` in `/health/ready`, the real Node
   keeps publishing telemetry, and the broker log shows the reload without
   errors. A copy of the throwaway check:
   `MOSQUITTO_PASSWD_FILE=<passwd with homeassistant> HOMEASSISTANT_MQTT_PASSWORD=... ./scripts/mqtt/test-broker.sh ./scripts/mqtt/verify-mosquitto-acls.sh`
   never touches the bench broker.
5. If anything is wrong, restore the previous `aclfile` from Git and reload
   again with `docker exec rhizo-edge-mosquitto-1 kill -HUP 1`.

## Home Assistant (read only)

The Hub publishes MQTT Discovery on the broker it already uses, over a
second connection of its own, so Home Assistant can never slow down pump
commands. Off by default.

1. Give Home Assistant its own broker account. The repository ACL has a
   read-only `homeassistant` user; add its password with
   `scripts/mqtt/gen-mosquitto-passwd.sh` and reload the broker.
2. In Home Assistant, add the MQTT integration with that account and the
   discovery prefix (default `homeassistant`).
3. Enable Home Assistant in Delivery settings and save.

Offered: Hub problem state and counts of active critical problems and
warnings; per real Node connectivity, problem, Wi-Fi signal, free memory,
uptime; every present sensor kind (soil moisture, temperature, EC, air
humidity, light, power, tank level, leak, and others) with its quality as an
attribute; per actuator the running and fault state the Node reported. A
commanded state is never shown as measured. A fault, a stale or missing sample
gives no state, and the entity turns unavailable after `expire_after`.

Simulated Nodes are not offered. Entities follow the hardware: a part removed
or replaced in the Hub is removed in Home Assistant (empty retained config),
also after a Hub restart. Availability uses a retained Hub status with a last
will and a retained status per Node. When Home Assistant restarts (its
`homeassistant/status` birth), configs and current states are sent again.
There is no command topic.
