//! Read-only Home Assistant integration through MQTT Discovery (ADR-034).
//!
//! Own MQTT connection, so a slow or absent Home Assistant can never fill the
//! queue that carries pump commands. Publishes only what Nodes measured or
//! reported, never a commanded state, and offers no command topic: nothing in
//! Home Assistant can water, clear a lockout or change a limit. Off by default.
use super::*;
use rumqttc::{AsyncClient, Event, Incoming, LastWill, QoS};
use std::collections::HashMap;

/// Home Assistant settings.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub(super) enabled: bool,
    /// Home Assistant's discovery prefix.
    pub(super) prefix: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            prefix: "homeassistant".into(),
        }
    }
}

impl Config {
    pub(super) fn valid(&self) -> bool {
        (1..=64).contains(&self.prefix.len())
            && self
                .prefix
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
    }
}

/// The broker the Hub already uses, for a second, publish-only client.
pub struct Target {
    /// mqtt://host:port
    pub url: String,
    /// The Hub's client ID; this connection appends `-ha`.
    pub client_id: String,
    /// Broker user.
    pub username: String,
    /// Broker password.
    pub password: String,
}

/// Lowercase ASCII, digits and underscores only: safe in topics and IDs.
fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// One discovery entity, or a retained availability topic ("availability").
pub(super) struct Entity {
    pub(super) id: String,
    component: &'static str,
    config: Value,
    state: Option<String>,
}

impl Entity {
    fn topic(&self, prefix: &str) -> String {
        if self.component == "availability" {
            self.config["topic"].as_str().unwrap_or_default().to_owned()
        } else {
            format!("{prefix}/{}/{}/config", self.component, self.id)
        }
    }
    fn payload(&self) -> String {
        if self.component == "availability" {
            self.config["payload"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        } else {
            self.config.to_string()
        }
    }
}

/// Home Assistant component, device class and unit for a measured kind.
fn class(kind: &str, unit: &str) -> (&'static str, Option<&'static str>, Option<String>) {
    let u = |s: &str| Some(s.to_owned());
    match (kind, unit) {
        ("leak_state", _) => ("binary_sensor", Some("moisture"), None),
        (_, "boolean") => ("binary_sensor", None, None),
        (_, "celsius") => ("sensor", Some("temperature"), u("°C")),
        (_, "vwc_percent") => ("sensor", Some("moisture"), u("%")),
        (_, "percent_rh") => ("sensor", Some("humidity"), u("%")),
        ("battery_percent", _) => ("sensor", Some("battery"), u("%")),
        (_, "percent") => ("sensor", None, u("%")),
        (_, "us_cm") => ("sensor", None, u("µS/cm")),
        (_, "ph") => ("sensor", Some("ph"), None),
        (_, "lux") => ("sensor", Some("illuminance"), u("lx")),
        (_, "gram") => ("sensor", Some("weight"), u("g")),
        (_, "volt") => ("sensor", Some("voltage"), u("V")),
        (_, "ampere") => ("sensor", Some("current"), u("A")),
        (_, "watt") => ("sensor", Some("power"), u("W")),
        (_, "millimetre") => ("sensor", Some("precipitation"), u("mm")),
        (_, "minute") => ("sensor", Some("duration"), u("min")),
        (_, "count" | "unknown" | "") => ("sensor", None, None),
        (_, other) => ("sensor", None, Some(other.to_owned())),
    }
}

/// Everything this Hub offers Home Assistant right now. Simulated Nodes are
/// left out, so a simulated leak never reaches a real automation.
pub(super) async fn entities(pool: &SqlitePool, hub: &str, now: i64) -> Result<Vec<Entity>> {
    let hub = slug(hub);
    let base = format!("rhizo/v1/ha/{hub}");
    let hub_availability = format!("{base}/status");
    let hub_device = json!({"identifiers":[format!("rhizo_{hub}")],"name":"Rhizo Edge Hub","manufacturer":"Rhizo Edge","model":"Hub"});
    let mut out = Vec::new();
    let entity = |id: String,
                  component: &'static str,
                  name: &str,
                  device: &Value,
                  availability: &[&str],
                  extra: Value,
                  state: Option<String>| {
        let mut config = json!({
            "name": name,
            "unique_id": id,
            "object_id": id,
            "state_topic": format!("{base}/{id}/state"),
            "device": device,
            "availability": availability.iter().map(|t| json!({"topic": t})).collect::<Vec<_>>(),
            "availability_mode": "all",
        });
        if let (Some(c), Some(e)) = (config.as_object_mut(), extra.as_object()) {
            c.extend(e.clone());
        }
        Entity {
            id,
            component,
            config,
            state,
        }
    };
    let on = |b: bool| Some(if b { "ON" } else { "OFF" }.to_owned());
    let open = |sql: &'static str| sqlx::query_scalar::<_, i64>(sql).fetch_one(pool);
    let critical = open("SELECT count(*) FROM alert_episodes WHERE opened IS NOT NULL AND resolved IS NULL AND simulated=0 AND severity='critical'").await?;
    let warnings = open("SELECT count(*) FROM alert_episodes WHERE opened IS NOT NULL AND resolved IS NULL AND simulated=0 AND severity!='critical'").await?;
    let hub_only = [hub_availability.as_str()];
    out.push(entity(
        format!("rhizo_{hub}_critical"),
        "sensor",
        "Active critical problems",
        &hub_device,
        &hub_only,
        json!({"state_class":"measurement","icon":"mdi:alert-octagon"}),
        Some(critical.to_string()),
    ));
    out.push(entity(
        format!("rhizo_{hub}_warnings"),
        "sensor",
        "Active warnings",
        &hub_device,
        &hub_only,
        json!({"state_class":"measurement","icon":"mdi:alert"}),
        Some(warnings.to_string()),
    ));
    out.push(entity(
        format!("rhizo_{hub}_problem"),
        "binary_sensor",
        "Problem",
        &hub_device,
        &hub_only,
        json!({"device_class":"problem"}),
        on(critical + warnings > 0),
    ));

    let nodes = sqlx::query("SELECT n.node_id,n.status,n.status_json,n.status_received_at,n.telemetry_interval_seconds,n.boot_id,o.simulated FROM nodes n JOIN observer_nodes o USING(node_id) ORDER BY n.node_id").fetch_all(pool).await?;
    for n in nodes {
        if n.get::<bool, _>("simulated") {
            continue;
        }
        let node: &str = n.get("node_id");
        let ns = slug(node);
        let status: Value = n
            .get::<Option<&str>, _>("status_json")
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default();
        let max_age =
            crate::node::health::max_sample_age_seconds(n.get("telemetry_interval_seconds"));
        let online = n.get::<&str, _>("status") == "online";
        let status_fresh = n
            .get::<Option<i64>, _>("status_received_at")
            .is_some_and(|t| (0..max_age * 1000).contains(&(now - t)));
        let device = json!({"identifiers":[format!("rhizo_{hub}_{ns}")],"name":format!("Rhizo {node}"),"manufacturer":"Rhizo Edge","model":"Node","sw_version":status["firmware_version"],"via_device":format!("rhizo_{hub}")});
        let availability = format!("{base}/{ns}/availability");
        out.push(Entity {
            id: format!("availability_{ns}"),
            component: "availability",
            config: json!({"topic": availability, "payload": if online {"online"} else {"offline"}}),
            state: None,
        });
        let both = [hub_availability.as_str(), availability.as_str()];
        out.push(entity(
            format!("rhizo_{hub}_{ns}_connectivity"),
            "binary_sensor",
            "Connectivity",
            &device,
            &hub_only,
            json!({"device_class":"connectivity","entity_category":"diagnostic"}),
            on(online),
        ));
        let problem: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE node_id=? AND opened IS NOT NULL AND resolved IS NULL)").bind(node).fetch_one(pool).await?;
        out.push(entity(
            format!("rhizo_{hub}_{ns}_problem"),
            "binary_sensor",
            "Problem",
            &device,
            &hub_only,
            json!({"device_class":"problem"}),
            on(problem),
        ));
        for (key, name, extra) in [
            (
                "rssi_dbm",
                "Wi-Fi signal",
                json!({"device_class":"signal_strength","unit_of_measurement":"dBm"}),
            ),
            (
                "free_heap_bytes",
                "Free memory",
                json!({"device_class":"data_size","unit_of_measurement":"B"}),
            ),
            (
                "uptime_ms",
                "Uptime",
                json!({"device_class":"duration","unit_of_measurement":"ms"}),
            ),
        ] {
            if status[key].is_number() {
                let mut extra = extra;
                extra["entity_category"] = json!("diagnostic");
                extra["state_class"] = json!("measurement");
                extra["expire_after"] = json!(max_age);
                let state = (online && status_fresh).then(|| status[key].to_string());
                out.push(entity(
                    format!("rhizo_{hub}_{ns}_{key}"),
                    "sensor",
                    name,
                    &device,
                    &both,
                    extra,
                    state,
                ));
            }
        }
        let caps = &status["capabilities"];
        for sensor in caps["sensors"].as_array().into_iter().flatten() {
            let (Some(sid), Some(point)) = (sensor["sensor_id"].as_str(), sensor["point"].as_str())
            else {
                continue;
            };
            if sensor["present"] == false {
                continue;
            }
            for kind in sensor["kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                let latest = sqlx::query("SELECT value_num,value_bool,unit,quality,received_at FROM measurements WHERE node_id=? AND point=? AND kind=? AND sensor_id=? AND origin='live' ORDER BY received_at DESC LIMIT 1")
                    .bind(node).bind(point).bind(kind).bind(sid).fetch_optional(pool).await?;
                let unit = latest
                    .as_ref()
                    .map(|r| r.get::<String, _>("unit"))
                    .unwrap_or_default();
                let (component, device_class, unit_label) = class(kind, &unit);
                let id = format!(
                    "rhizo_{hub}_{ns}_{}_{}_{}",
                    slug(sid),
                    slug(kind),
                    slug(point)
                );
                // A fault, an old or missing sample: no state, so Home Assistant
                // shows the entity unavailable after expire_after instead of
                // keeping a stale value as if it were current.
                let state = latest.and_then(|r| {
                    let quality: &str = r.get("quality");
                    let fresh =
                        (0..max_age * 1000).contains(&(now - r.get::<i64, _>("received_at")));
                    if !fresh || !matches!(quality, "ok" | "uncalibrated") {
                        return None;
                    }
                    let value = if component == "binary_sensor" {
                        json!(r.get::<Option<bool>, _>("value_bool")?)
                    } else {
                        json!(
                            r.get::<Option<f64>, _>("value_num")
                                .filter(|v| v.is_finite())?
                        )
                    };
                    Some(json!({"value": value, "quality": quality}).to_string())
                });
                let mut extra = json!({
                    "expire_after": max_age,
                    "json_attributes_topic": format!("{base}/{id}/state"),
                    "json_attributes_template": "{{ {'quality': value_json.quality} | tojson }}",
                });
                if component == "binary_sensor" {
                    extra["value_template"] = json!("{{ 'ON' if value_json.value else 'OFF' }}");
                } else {
                    extra["value_template"] = json!("{{ value_json.value }}");
                    extra["state_class"] = json!("measurement");
                }
                if let Some(c) = device_class {
                    extra["device_class"] = json!(c);
                }
                if let Some(u) = unit_label {
                    extra["unit_of_measurement"] = json!(u);
                }
                out.push(entity(
                    id,
                    component,
                    &format!("{sid} {kind}"),
                    &device,
                    &both,
                    extra,
                    state,
                ));
            }
        }
        for actuator in caps["actuators"].as_array().into_iter().flatten() {
            let Some(aid) = actuator["actuator_id"].as_str() else {
                continue;
            };
            if actuator["present"] == false {
                continue;
            }
            // The state the Node reported for its current boot, never the
            // command the Hub sent.
            let reported: Option<String> = sqlx::query_scalar("SELECT state_json FROM actuator_states WHERE node_id=? AND actuator_id=? AND boot_id IS ? ORDER BY sequence DESC,id DESC LIMIT 1")
                .bind(node).bind(aid).bind(n.get::<Option<&str>, _>("boot_id")).fetch_optional(pool).await?;
            let reported: Value = reported
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let a = slug(aid);
            for (key, name, class) in [
                ("active", "running", "running"),
                ("faulted", "fault", "problem"),
            ] {
                let state = (online && reported[key].is_boolean())
                    .then(|| on(reported[key] == true))
                    .flatten();
                out.push(entity(
                    format!("rhizo_{hub}_{ns}_{a}_{key}"),
                    "binary_sensor",
                    &format!("{aid} {name}"),
                    &device,
                    &both,
                    json!({"device_class":class}),
                    state,
                ));
            }
        }
    }
    Ok(out)
}

/// Where publications go: the broker, or a recorder in tests.
pub(super) trait Sink {
    async fn publish(&mut self, topic: &str, payload: String, retain: bool);
}

struct Broker(AsyncClient);
impl Sink for Broker {
    async fn publish(&mut self, topic: &str, payload: String, retain: bool) {
        if self
            .0
            .publish(topic, QoS::AtLeastOnce, retain, payload)
            .await
            .is_err()
        {
            tracing::warn!("home assistant publish queue closed");
        }
    }
}

/// Publish new or changed configs and changed states; remove entities that
/// no longer exist. `all` republishes everything (Home Assistant restarted).
pub(super) async fn sync(
    pool: &SqlitePool,
    sink: &mut impl Sink,
    hub: &str,
    prefix: &str,
    now: i64,
    all: bool,
    last: &mut HashMap<String, String>,
) -> Result<()> {
    let wanted = entities(pool, hub, now).await?;
    let stored: HashMap<String, (String, String)> =
        sqlx::query("SELECT unique_id,topic,config FROM ha_entities")
            .fetch_all(pool)
            .await?
            .into_iter()
            .map(|r| (r.get("unique_id"), (r.get("topic"), r.get("config"))))
            .collect();
    for e in &wanted {
        let (topic, payload) = (e.topic(prefix), e.payload());
        if all || stored.get(&e.id) != Some(&(topic.clone(), payload.clone())) {
            if let Some((old, _)) = stored.get(&e.id).filter(|(old, _)| *old != topic) {
                sink.publish(old, String::new(), true).await;
            }
            sink.publish(&topic, payload.clone(), true).await;
            sqlx::query("INSERT OR REPLACE INTO ha_entities VALUES(?,?,?)")
                .bind(&e.id)
                .bind(&topic)
                .bind(&payload)
                .execute(pool)
                .await?;
        }
    }
    for (id, (topic, _)) in &stored {
        if !wanted.iter().any(|e| &e.id == id) {
            // An empty retained config removes the entity in Home Assistant.
            sink.publish(topic, String::new(), true).await;
            sqlx::query("DELETE FROM ha_entities WHERE unique_id=?")
                .bind(id)
                .execute(pool)
                .await?;
            last.remove(id);
        }
    }
    for e in &wanted {
        if let (Some(state), Some(topic)) = (&e.state, e.config["state_topic"].as_str()) {
            if all || last.get(&e.id) != Some(state) {
                sink.publish(topic, state.clone(), false).await;
                last.insert(e.id.clone(), state.clone());
            }
        } else {
            last.remove(&e.id);
        }
    }
    Ok(())
}

/// Remove every published entity, for a disabled integration.
pub(super) async fn clear(pool: &SqlitePool, sink: &mut impl Sink) -> Result<()> {
    for (id, topic) in
        sqlx::query_as::<_, (String, String)>("SELECT unique_id,topic FROM ha_entities")
            .fetch_all(pool)
            .await?
    {
        sink.publish(&topic, String::new(), true).await;
        sqlx::query("DELETE FROM ha_entities WHERE unique_id=?")
            .bind(id)
            .execute(pool)
            .await?;
    }
    Ok(())
}

enum Signal {
    Connected,
    Birth,
}

/// Run the integration while it is enabled. Never fails the Hub.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    target: Target,
    hub_id: String,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let pool = db.pool();
    let status = format!("rhizo/v1/ha/{}/status", slug(&hub_id));
    let mut live: Option<(AsyncClient, tokio::task::JoinHandle<()>, String)> = None;
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    let mut last = HashMap::new();
    let mut all = false;
    let mut tick = tokio::time::interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = stop.changed() => {
                if let Some((client, poller, _)) = live.take() {
                    let _ = client.publish(&status, QoS::AtLeastOnce, true, "offline").await;
                    let _ = client.disconnect().await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    poller.abort();
                }
                return Ok(());
            }
            Some(signal) = rx.recv() => {
                if let (Signal::Connected, Some((client, _, prefix))) = (&signal, &live) {
                    let _ = client.subscribe(format!("{prefix}/status"), QoS::AtLeastOnce).await;
                    let _ = client.publish(&status, QoS::AtLeastOnce, true, "online").await;
                }
                all = true;
            }
            _ = tick.tick() => {
                let Ok(s) = Settings::load(pool).await else { continue };
                let wanted = s.home_assistant.enabled.then(|| s.home_assistant.prefix.clone());
                if live.as_ref().map(|l| &l.2) != wanted.as_ref()
                    && let Some((client, poller, _)) = live.take()
                {
                    let mut sink = Broker(client.clone());
                    if clear(pool, &mut sink).await.is_err() {
                        tracing::warn!("home assistant cleanup unavailable");
                    }
                    let _ = client.publish(&status, QoS::AtLeastOnce, true, "offline").await;
                    let _ = client.disconnect().await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    poller.abort();
                    last.clear();
                }
                let Some(prefix) = wanted else { continue };
                if live.is_none() {
                    let Ok(mut options) = crate::mqtt::ingress::options(&target.url, &format!("{}-ha", target.client_id), &target.username, &target.password) else {
                        continue;
                    };
                    options.set_manual_acks(false);
                    options.set_last_will(LastWill::new(&status, "offline", QoS::AtLeastOnce, true));
                    let (client, mut events) = AsyncClient::new(options, 512);
                    let tx = tx.clone();
                    let birth = format!("{prefix}/status");
                    let poller = tokio::spawn(async move {
                        loop {
                            match events.poll().await {
                                Ok(Event::Incoming(Incoming::ConnAck(_))) => { let _ = tx.send(Signal::Connected).await; }
                                Ok(Event::Incoming(Incoming::Publish(p))) if p.topic == birth && &p.payload[..] == b"online" => { let _ = tx.send(Signal::Birth).await; }
                                Ok(_) => {}
                                Err(_) => tokio::time::sleep(Duration::from_secs(5)).await,
                            }
                        }
                    });
                    live = Some((client, poller, prefix.clone()));
                    continue;
                }
                if let Some((client, _, _)) = &live {
                    let mut sink = Broker(client.clone());
                    if sync(pool, &mut sink, &hub_id, &prefix, clock.now().timestamp_millis(), all, &mut last).await.is_err() {
                        tracing::warn!("home assistant sync unavailable");
                    } else {
                        all = false;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::api::testsupport::{TestApi, base};

    #[derive(Default)]
    struct Recorder(Vec<(String, String, bool)>);
    impl Sink for Recorder {
        async fn publish(&mut self, topic: &str, payload: String, retain: bool) {
            self.0.push((topic.into(), payload, retain));
        }
    }

    #[tokio::test]
    async fn discovery_state_and_removal() {
        let a = TestApi::start().await;
        a.with_node().await;
        a.node_connected().await;
        let pool = a.db.pool();
        let now = base().timestamp_millis();
        sqlx::query("UPDATE nodes SET status_received_at=?")
            .bind(now)
            .execute(pool)
            .await
            .unwrap();
        a.sample(base(), 41.5).await;
        let mut sink = Recorder::default();
        let mut last = HashMap::new();
        sync(
            pool,
            &mut sink,
            "hub-1",
            "homeassistant",
            now + 1000,
            false,
            &mut last,
        )
        .await
        .unwrap();
        let config = |s: &Recorder, id: &str| {
            s.0.iter()
                .find(|(t, _, _)| t.ends_with(&format!("/{id}/config")))
                .map(|(_, p, r)| (p.clone(), *r))
        };
        let moisture = "rhizo_hub_1_node_01_soil_0_soil_moisture_default";
        let (cfg, retained) = config(&sink, moisture).unwrap();
        assert!(retained);
        let cfg: Value = serde_json::from_str(&cfg).unwrap();
        assert_eq!(cfg["device_class"], "moisture");
        assert_eq!(cfg["unique_id"], moisture);
        assert!(cfg.get("command_topic").is_none());
        let state = sink
            .0
            .iter()
            .find(|(t, _, _)| t == &format!("rhizo/v1/ha/hub_1/{moisture}/state"))
            .unwrap();
        assert!(!state.2 && state.1.contains("41.5"));
        // No actuator state was reported: the pump has no state, only a config.
        let pump = "rhizo_hub_1_node_01_pump_0_active";
        assert!(config(&sink, pump).is_some());
        assert!(
            !sink
                .0
                .iter()
                .any(|(t, _, _)| t.contains(pump) && t.ends_with("/state"))
        );
        // Nothing new: nothing published again.
        let mut again = Recorder::default();
        sync(
            pool,
            &mut again,
            "hub-1",
            "homeassistant",
            now + 2000,
            false,
            &mut last,
        )
        .await
        .unwrap();
        assert!(again.0.is_empty());
        // The Hub restarts (no state in memory), then the probe is removed in
        // the Hub: its entity is removed in Home Assistant all the same,
        // because the published set is kept in ha_entities.
        let mut last = HashMap::new();
        sqlx::query(
            "UPDATE nodes SET status_json=json_remove(status_json,'$.capabilities.sensors[0]')",
        )
        .execute(pool)
        .await
        .unwrap();
        let mut removed = Recorder::default();
        sync(
            pool,
            &mut removed,
            "hub-1",
            "homeassistant",
            now + 3000,
            false,
            &mut last,
        )
        .await
        .unwrap();
        assert!(
            removed
                .0
                .iter()
                .any(|(t, p, r)| t.ends_with(&format!("/{moisture}/config")) && p.is_empty() && *r)
        );
        // A stale sample publishes no state.
        let mut late = Recorder::default();
        sync(
            pool,
            &mut late,
            "hub-1",
            "homeassistant",
            now + 86_400_000,
            true,
            &mut HashMap::new(),
        )
        .await
        .unwrap();
        assert!(
            !late
                .0
                .iter()
                .any(|(t, _, _)| t.ends_with("soil_0_soil_temperature_default/state"))
        );
        // A simulated Node is not offered at all.
        sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.hardware.simulated',json('true'))").execute(pool).await.unwrap();
        let mut sim = Recorder::default();
        sync(
            pool,
            &mut sim,
            "hub-1",
            "homeassistant",
            now + 4000,
            false,
            &mut last,
        )
        .await
        .unwrap();
        assert!(
            sim.0
                .iter()
                .filter(|(t, _, _)| t.contains("node_01") && t.ends_with("/config"))
                .all(|(_, p, _)| p.is_empty())
        );
        clear(pool, &mut Recorder::default()).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ha_entities")
                .fetch_one(pool)
                .await
                .unwrap(),
            0
        );
    }
}
