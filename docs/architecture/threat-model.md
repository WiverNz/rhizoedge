# Security threat model

**Status:** analysis of the system on 2026-12-22 and a proposed target
([ADR-027](../adr/027-management-authority-and-security.md)). "Today" is what the
code does. Everything else is planned.

> **Cloud can request, Hub can authorize, Node can refuse.**

This is the owner's principle "Cloud can request, Edge can authorize, Device can
refuse" in the approved terms.

**Today's limit, plainly:** no TLS, no API login, no signed firmware. Run the Hub
only in a trusted home network and never expose its ports to the internet.

## What we protect

1. People, floor and plants: no uncontrolled water, heat or light.
2. Availability: one fault or attack must not silence every Node.
3. Truth: readings, dose history and the audit log.
4. Keys: firmware signing, broker and API credentials.

## Trust boundaries

```mermaid
flowchart TB
  subgraph Internet
    CL[Rhizo Cloud]
  end
  subgraph Home[Home network]
    UI[UI]
    subgraph HUB[Rhizo Hub]
      API[API] --> EC[Edge Controller]
      EC --> DB[(SQLite)]
      EC --> MQ[MQTT broker]
      FW[Artifact port, read only]
    end
    N1[Node A]
    N2[Node B]
  end
  K[Offline signing key]
  EC -->|history, outbound only| CL
  UI --> API
  MQ --- N1
  MQ --- N2
  FW --> N1
  K -.->|signed files| FW
```

| Boundary | Today | Target |
|---|---|---|
| Cloud to Hub | The Hub only sends history. The Cloud has no command path | Requests, checked at the Hub like any local request |
| UI to Hub | No login. Published only on loopback in the local setup. Writes from a browser need an allowed origin | TLS, accounts, roles, audit |
| Hub to Node | Password per Node, no TLS | TLS and a certificate per Node |
| Node to Node | Broker ACL confines each to its own subtree | The same, plus limits on message rate at the Hub |
| Firmware to Node | USB only | Offline signature, checked by the Node |
| Physical access | Not protected | Secure Boot and encrypted flash for exposed Nodes |

## What survives a compromised Hub

The Hub owns the clock, the configuration and all command topics. A Node cannot
tell a compromised Hub from a healthy one.

| Guarantee | Holds? | Why |
|---|---|---|
| One run at most 20 s and 80 ml | **Yes** | Compiled into the Node |
| At most 500 ml a day per Node | **Yes, stricter than intended** | Compiled limit and a stored total. The firmware never resets that total today, so it is 500 ml until the state is erased (M11-015). The fix must count elapsed time, because a compromised Hub controls the clock |
| A detected or unknown leak, or an empty or unknown tank, blocks the pump | **Yes, except the tank threshold** | Checked in the Node. The minimum tank level comes from the Hub |
| The pump is off after a start | **Yes** | Node firmware |
| Sleep is at most 24 h at a time | **Yes** | The Node refuses longer intervals |
| Old commands never run | **No** | Expiry relies on the Hub clock. Command IDs still stop exact repeats while they are remembered |
| Not all pumps run at the same time | **No** | Each Node stays inside its own limits, but no Node knows of the others |
| Dose volume is true | **No** | The pump rate is configured by the Hub. The 20 s limit still holds |
| Nodes stay useful | **No** | The Hub can disable pumps, change intervals or stay silent |
| Readings and history are true | **No** | The Hub can show and store anything |
| Only our firmware is installed | **Not applicable today**, yes with OTA | Needs the offline signature. A Hub can then only withhold updates |

So the compiled limits make a compromised Hub **bounded, not harmless**. The worst
case for water is the number of Nodes with pumps times 500 ml a day. Choose the
reservoir and the drip tray for that amount. A shared supply that can run only one
pump at a time, or a flow limiter, is the honest hardware answer to "never all
at once". Cryptography cannot give it while the Hub is the authority.

## Threats

### Compromised user account

Today everyone who can reach the API can do everything. Target:

- Roles: **viewer** reads. **Operator** waters, stops, calibrates and renames.
  **Admin** changes configuration, updates one Node and manages accounts.
- Fleet-wide actions need an admin, a fresh login and a short delay in which any
  operator can cancel. There is no "sleep all", "disable all" or "water all".
- Limits per account and for the whole Hub: one pump at a time by default, a
  number of configuration changes per hour, at most two updates at once.
- **Stop is never limited** for an operator.
- Firmware needs the offline signature, so no account can install its own.

### Compromised Node

- The ACL keeps it out of other Nodes' topics. It can lie about itself.
- **Important path:** a plant can use a sensor on Node A and a pump on Node B. A
  false "dry" from A then waters through B. Daily caps, cooldown, leak and tank
  checks still bound it. Prefer the sensor and pump on the same Node, and show
  bindings across Nodes clearly.
- It can flood the broker. Mosquitto has no message rate limit per client
  ([manual][mosq]). Therefore: message size and connection limits in the broker,
  a rate limit per Node at the Hub, and an account that can be disabled.
- Reading its flash reveals its own credential and the Wi-Fi password. Use a
  separate Wi-Fi network for Nodes.

### Compromised Cloud

Today it can lose or falsify only its copy of the history. With remote requests
it must hold no Hub credential, and the owner can switch remote requests off at
the Hub. Remote requests never include firmware import, account changes,
security settings or recovery permits.

### Replay

Commands are not retained, sessions are clean, commands expire after 120 s and IDs
are remembered. On the network, only TLS stops someone from recording and
changing traffic. An attacker with the Hub's broker password is a compromised Hub.

One more case: someone who can write to `config` could send the highest possible
`config_version` and block all later settings. Nodes should refuse a jump of more
than 10,000 (M14-016). USB provisioning remains the way out.

### Stolen signing key

The worst case, because a signature works for every Node. The key is offline and
password protected, with a sealed copy. The firmware knows a second public key, so
a release signed by it can remove the first. Staged rollout limits the damage.

## The five things one compromise must not do

| Must not | One user account | One Node | The Hub |
|---|---|---|---|
| Disable all Nodes | Planned: M14-012 | Prevented by the ACL | **Possible.** Nodes with an offline policy keep watering only while the Hub is absent |
| Sleep all Nodes forever | Planned: M14-012. At most 24 h at a time today | Prevented | Possible for 24 h at a time, repeatedly |
| Run all pumps at once | Planned: limit at the Hub | Prevented, except through bindings to its sensors | **Possible** within compiled limits |
| Switch off local safety | Prevented | Only on itself | Prevented for compiled limits. The tank threshold and pump rate are exposed |
| Install any firmware on all Nodes | Not possible today. With OTA: offline signature | Prevented | With OTA: only signed images, one release forward |

## Credentials

| Item | Today | Target |
|---|---|---|
| Node identity | `device_id` from the MAC or set at provisioning | The same, as certificate name. The ACL does not change |
| Node secret | Random password, in NVS and hashed at the broker | Private key per Node |
| Provisioning | Over USB | Over USB with `rhizo-provision` (M13-002). No enrolment over the air |
| Revocation | Remove the account and reload. Existing connections stay until they are cut | Disable the account **and** disconnect it, then mark it retired |
| Hub broker account | One, may write everything | Separate accounts for control and monitoring |
| Rotation | By hand | New credential accepted next to the old one until the Node confirms |

Mosquitto can map a certificate name to the username ([manual][mosq]). Its dynamic
security plugin can disable a client and disconnect it at once
([documentation][dynsec]).

## Audit

Append-only at the Hub: time, account, source, target, action, parameters without
secrets, decision, command ID and result. A compromised Hub can change its own
log. Copies in the Cloud or a file on another machine make that visible.

## Recovery

| Event | Steps |
|---|---|
| Lost or stolen Node | Revoke it, change the Wi-Fi password of the Node network, review bindings |
| Account abused | Stop pumps, end all sessions, disable the account, read the audit log |
| Hub compromised | **Cut pump power first.** New Hub from clean images, database from a backup older than the incident, new broker credentials for every Node over USB |
| Hub replaced or restored | See [scenarios](connectivity-modes.md#8-hub-and-node-scenarios) |
| Signing key stolen | Stop rollouts, sign a release with the second key that removes the first, raise `security_epoch` |
| Bad release | Automatic rollback, else a recovery permit or USB |

## Order of work

1. Now: keep the Hub on the trusted network, API on loopback, separate Wi-Fi if possible.
2. Before OTA is enabled: offline signature and rollback.
3. Before anything is reachable from outside: M14-011, M14-012 and M14-013, together.
4. For Nodes others can touch: M14-014.

[mosq]: https://mosquitto.org/man/mosquitto-conf-5.html
[dynsec]: https://mosquitto.org/documentation/dynamic-security/
