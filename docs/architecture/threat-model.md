# Security threat model

**Status:** analysis of the system on 2026-12-22 and a proposed target
([ADR-027](../adr/027-management-authority-and-security.md)). "Today" is what the
code does. Everything else is planned.

> **Cloud can request, Hub can authorize, Node can refuse.**

**Today, plainly:** no TLS, no API login, no signed firmware. Run the Hub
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
      API[API] --> EC[Hub program]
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
| --- | --- | --- |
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
| --- | --- | --- |
| One run at most 20 s and 80 ml | **Seconds: yes. Millilitres: only with a true pump rate** | Compiled into the Node, but the Hub sets `pump.ml_per_second` |
| At most 500 ml and 360 s of pump time in 24 hours per Node | **Seconds: yes. Millilitres: only with a true pump rate** | Compiled. Counted by the Node from its own timer, stored before each run, no way to clear it ([SAFETY-007](safety-invariants.md#safety-007---node-hard-maximum-cannot-be-bypassed)). 360 s of the project's pump is about 500 ml |
| A detected or unknown leak, or an empty or unknown tank, blocks the pump | **Yes** | Checked in the Node, also during a run. Which inputs are fitted is set over USB only. The Hub sets the minimum tank level, but the float switch reports only 0 or 100 %, and 0 % is always refused. A sensor with a real level would be exposed |
| The pump is off after a start | **Yes, until the Hub enables it** | A new setting from the Hub arms it, and a compromised Hub can send one |
| Pause between runs | **Yes, 60 s** | Compiled, stored, not shortened by a restart (M11-016). The whole daily allowance still fits into about 25 minutes |
| Offline watering stays inside its limits | **Partly** | The Hub writes the policy. The compiled limits above still bound it |
| Sleep is at most 1 h at a time, and the Node is awake 10 minutes a day | **Yes, with the firmware of M14-016** | See [below](#keeping-a-node-switched-off) |
| Old commands never run | **No** | Expiry relies on the Hub clock. Command IDs still stop exact repeats while they are remembered |
| Not all pumps run at the same time | **No** | Each Node stays inside its own limits, but no Node knows of the others |
| Dose volume is true | **Within the USB range** | The Hub sets the pump rate, but only inside the range provisioned for the fitted pump (M11-016). Without a flow sensor it stays a calculation |
| Nodes stay useful | **No** | The Hub can disable pumps, change intervals or stay silent |
| Readings and history are true | **No** | The Hub can show and store anything |
| Only our firmware is installed | **Not applicable today**, yes with OTA | Needs the offline signature. A Hub can then only withhold updates |

Checked against the code on 2026-12-22. So the compiled limits make a compromised Hub **bounded, not harmless**. The worst
case for water is the number of Nodes with pumps times 540 ml a day, all within half an hour. Choose the
reservoir and the drip tray for that amount. A shared supply that can run only one
pump at a time, or a flow limiter, is the honest hardware answer to "never all
at once". Cryptography cannot give it while the Hub is the authority.

### Keeping a Node switched off

Without a limit of its own a Node could be held asleep for 24 hours at a time, again and
again. Nobody gets wet, but the plant dries and nobody is told. Since 2026-12-22 the
firmware and the simulator have these limits (M14-016), and no message can change them.
The ESP32-C3 runs this firmware. The Hub refuses to put an older one to sleep, but a
compromised Hub would not:

| Limit | Value | Why |
| --- | --- | --- |
| Longest sleep the Hub can set | 1 hour | Longer needs `provision power deep-sleep` over USB, so a person at the board |
| Service window | 10 minutes awake **in total** in every 24 observed hours. Normal wakes count, and only the missing part is added, once 23 hours were observed | A guaranteed time to reach, stop or reconfigure the Node. At most about 15 mAh a day at an assumed 90 mA, to be measured |
| After power-on or reset | 10 minutes awake before the first sleep | Pressing reset is always a way in. A wake from sleep is not a reset |
| Low battery | No added awake time | The Node measures this itself. A protection must not empty the battery |
| Accepted settings | A burst of 10, then 4 an hour | Protects flash and stops flapping between modes |
| Version of settings | At most 10,000 above the last one | One message cannot block all later settings |
| Always accepted | Stop, and the change to continuous operation | Both lead to the safe side |

**Battery Nodes** keep working as before: 15 minutes is the default interval and one hour
the longest without USB. A Node that wakes every 15 minutes for 7 seconds is awake for
11 minutes a day, so nothing is added. For longer intervals a person sets the time over
USB, and can switch the added window off there.

The Hub API refuses `battery` mode for a Node that does not report these limits, on
every route that can set it. In the UI the mode is marked experimental.

The service window counts time like the daily water limit: only what the Node
measured, kept over a restart.

Alternatives: a duty cycle in percent is harder to explain and to test. A minimum wake
after every sleep costs much more energy at short intervals. Letting the Hub grant
exceptions removes the protection.

**What this does not solve.** An awake Node with a hostile Hub still does not water,
because its offline policy acts only while the Hub is absent. Counting a Hub that is
connected but ignores a dry plant for a day as absent would close that gap, within the same daily
limit. It also creates two controllers for one plant, so it needs its own decision
and is not planned now. A message on the Node's display is the cheap first step.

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
`config_version` and block all later settings. Nodes refuse a jump of more
than 10,000 (M14-016). USB provisioning remains the way out.

### Stolen signing key

The worst case, because a signature works for every Node. The key is offline and
password protected, with a sealed copy. The firmware knows a second public key, so
a release signed by it can remove the first. Staged rollout limits the damage.

## The five things one compromise must not do

| Must not | One user account | One Node | The Hub |
| --- | --- | --- | --- |
| Disable all Nodes | Planned: M14-012 | Prevented by the ACL | **Possible.** Nodes with an offline policy keep watering only while the Hub is absent |
| Sleep all Nodes forever | Planned: M14-012. Bounded in the Node | Prevented | Bounded in the Node: 1 h at a time, awake 10 minutes a day (M14-016) |
| Run all pumps at once | Planned: limit at the Hub | Prevented, except through bindings to its sensors | **Possible** within compiled limits |
| Switch off local safety | Prevented | Only on itself | Prevented for compiled limits. The tank threshold and pump rate are exposed |
| Install any firmware on all Nodes | Not possible today. With OTA: offline signature | Prevented | With OTA: only signed images, one release forward |

## Credentials

| Item | Today | Target |
| --- | --- | --- |
| Node identity | `node_id` from the MAC or set at provisioning | The same, as certificate name. The ACL does not change |
| Node secret | Random password, in NVS and hashed at the broker | Private key per Node |
| Provisioning | Over USB | Over USB with `rhizo-provision` (M13-002). No enrolment over the air |
| Revocation | Remove the account and reload. Existing connections stay until they are cut | Disable the account **and** disconnect it, then mark it retired |
| Hub broker account | One, may write everything | Separate accounts for control and monitoring |
| Hub to Cloud | One random bearer token (`local/secrets/cloud.env`) on every `/api/v1` route, TLS 1.3 or local network | Per-Hub credentials or mutual TLS (M14-015) |
| Cloud database | Random password (`local/secrets/postgres.env`), no port outside Docker | The same |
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
| --- | --- |
| Lost or stolen Node | Revoke it, change the Wi-Fi password of the Node network, review bindings |
| Account abused | Stop pumps, end all sessions, disable the account, read the audit log |
| Hub compromised | **Cut pump power first.** New Hub from clean images, database from a backup older than the incident, new broker credentials for every Node over USB |
| Hub replaced or restored | See [scenarios](connectivity-modes.md#8-hub-and-node-scenarios) |
| Signing key stolen | Stop rollouts, sign a release with the second key that removes the first, raise `security_epoch` |
| Bad release | Automatic rollback, else a recovery permit or USB |

## Cryptography and quantum computers

Decisions and the audit of 2026-12-23: [ADR-028](../adr/028-cryptography-and-post-quantum-readiness.md).

| Threat | Exposure | Answer |
| --- | --- | --- |
| Recorded traffic decrypted later | Only what leaves the local network: Hub to Cloud | TLS 1.3 with hybrid `X25519MLKEM768` first, measured; `cloud.require_post_quantum` refuses classical servers; plain HTTP only on an explicitly trusted bench |
| Eavesdropping on the broker | Node passwords and messages on the local network | Trusted network only; MQTT TLS (M14-011) before any other use |
| Forged boot image | Classical Secure Boot of the chips | Post-quantum OTA checks run inside the booted firmware and cannot protect the boot step itself |
| Forged firmware with a future quantum computer | Every Node with OTA | Ed25519 and SLH-DSA both required on every manifest; downgrade and key substitution refused (M13-025) |
| Physical access to a Node | Its NVS secrets and boot chain | Flash encryption and Secure Boot (M14-014), classical by hardware |
| Stolen Cloud token | Read and write of this Hub's Cloud data | Token on every route, ignored files only, rotation by script |
| Vulnerable dependency | Parsing untrusted MQTT and API input | `cargo audit` on every lockfile before release and after dependency changes |

## Order of work

1. Now: keep the Hub on the trusted network, API on loopback, separate Wi-Fi if possible.
2. Before OTA is enabled: offline signature and rollback.
3. Before anything is reachable from outside: M14-011, M14-012 and M14-013, together.
4. For Nodes others can touch: M14-014.

[mosq]: https://mosquitto.org/man/mosquitto-conf-5.html
[dynsec]: https://mosquitto.org/documentation/dynamic-security/
