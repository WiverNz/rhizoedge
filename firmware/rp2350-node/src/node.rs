//! The connected Node loop: MQTT v1 over Wi-Fi, with every decision made in
//! `rhizo-node-app`.
//!
//! This is the always-on path of the ESP image's `run.rs`, written for one
//! async executor. What it does not do, and why that is the conservative
//! direction, is listed in the crate README:
//!
//! * no autonomous watering while isolated - an offline policy is not applied,
//!   so the status never claims one;
//! * battery mode is the ESP image's: the shared `WakeCycle` and `WakeWork`
//!   decide, the sleep is announced and acknowledged before the session
//!   closes cleanly, and `sleep.rs` powers the core down (ADR-018);
//! * readings taken while the broker is unreachable are kept in the same
//!   bounded telemetry ring as on the ESP image.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::net::Ipv4Addr;
use core::num::NonZero;
use core::str::FromStr;

use embassy_futures::select::{Either, select};
use embassy_net::Stack;
use embassy_net::dns::DnsQueryType;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Timer, with_timeout};
use rhizo_firmware::update::Decision;
use rhizo_mqtt_contract::payload::{
    CalibrateCommand, CommandOrigin, CommandResult, CommandResultAck, EventAck, HubTime,
    LightCommand, ManageCommand, NodeCapabilities, NodeConfig, NodeStatus, NodeStatusValue,
    PowerMode, PowerStatus, TelemetryBatch, WaterCommand,
};
use rhizo_mqtt_contract::{Envelope, MessageKind, NodeId, Topic, UtcMillis};
use rhizo_node_app::clock::{ClockAt, HubClock};
use rhizo_node_app::command::{GateInputs, ResultOutcome, WaterStart, finish_water, start_water};
use rhizo_node_app::display::{Glance, PumpGlance, StatusDisplay};
use rhizo_node_app::env::EnvSensors;
use rhizo_node_app::flash_store::SlotStore;
use rhizo_node_app::inputs::Contacts;
use rhizo_node_app::lights::LightBank;
use rhizo_node_app::persist::{BootIdentity, PersistedState};
use rhizo_node_app::ports::{I2cBus, NvsStore, Pump};
use rhizo_node_app::sensors::{SharedBus, SoilAdapters};
use rhizo_node_app::stepped::Backlog;
use rhizo_node_app::telemetry::TelemetryRing;
use rhizo_node_app::{config, identity, telemetry};
use rust_mqtt::Bytes;
use rust_mqtt::buffer::AllocBuffer;
use rust_mqtt::client::Client;
use rust_mqtt::client::event::{Event, Publish};
use rust_mqtt::client::options::{
    ConnectOptions, PublicationOptions, SubscriptionOptions, TopicReference, WillOptions,
};
use rust_mqtt::config::KeepAlive;
use rust_mqtt::types::{MqttBinary, MqttString, TopicFilter, TopicName};

use crate::hw::{self, ARMING, HwRng, StateFlash, monotonic_ms};

/// Housekeeping cadence.
const TICK_MS: u64 = 250;
/// MQTT keep-alive. A dose blocks the loop for at most 20 s.
const KEEP_ALIVE_S: u16 = 60;
/// PINGREQ cadence, well inside the keep-alive.
const PING_MS: u64 = 20_000;

/// Everything the loop owns.
pub struct Node {
    /// The newest refused configuration and why (mqtt-v1 §5.7); not persisted.
    pub config_rejected: Option<rhizo_mqtt_contract::payload::ConfigRejection>,
    /// Persisted state.
    pub state: PersistedState,
    /// Durable storage.
    pub nvs: SlotStore<StateFlash>,
    /// Observed time for the daily limit.
    pub daily_clock: rhizo_node_app::budget::DailyClock,
    /// The pump.
    pub pump: hw::ServoPump,
    /// Contact levels.
    pub contacts: alloc::rc::Rc<dyn Fn() -> Contacts>,
    /// This boot's identity.
    pub identity: BootIdentity,
    /// The Node's own id.
    pub node_id: NodeId,
    /// Randomness for identifiers.
    pub rng: HwRng,
    /// Soil adapters.
    pub soil: SoilAdapters,
    /// Environment and power sensors.
    pub env: EnvSensors,
    /// Light channels.
    pub lights: LightBank,
    /// The I2C bus, when a sensor on it is provisioned.
    pub i2c: Option<Box<dyn I2cBus>>,
    /// The RS485 bus, shared with the soil adapters.
    pub modbus: Option<SharedBus>,
    /// The Hub clock.
    pub clock: HubClock,
    /// Readings not yet published.
    pub ring: TelemetryRing,
    /// The status display.
    pub display: StatusDisplay,
    /// The last valid batch, for the display.
    pub last_batch: Option<TelemetryBatch>,
    /// The last Wi-Fi RSSI read.
    pub rssi_dbm: Option<i16>,
    /// Heap still free, read by the status.
    pub free_heap: fn() -> usize,
    /// Restart, diagnostics and the log level (`command.manage`).
    pub manage: crate::manage::Manage,
    /// The power mode and whether the Node may sleep (ADR-018).
    pub cycle: rhizo_node_app::power::WakeCycle,
    /// What this wake has done.
    pub wake: rhizo_node_app::wake::WakeWork,
    /// The IPv4 address DHCP gave, for diagnostics.
    pub ipv4: Option<core::net::Ipv4Addr>,
    /// The network and the broker's host, for update downloads.
    pub net: Option<(Stack<'static>, String)>,
}

/// How a session ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// The sleep was announced, acknowledged and the session closed cleanly.
    Sleep,
}

type Mqtt<'n, 'b> = Client<'static, 'b, TcpSocket<'n>, AllocBuffer, 1, 4, 16, 0, 0, 0, 0>;

/// Why a session ended.
#[derive(Debug)]
pub enum SessionError {
    /// DNS or address parsing failed.
    Resolve,
    /// The TCP connection failed.
    Connect,
    /// The broker refused or dropped the session.
    Mqtt,
}

/// `mqtt://host:port`, `host:port` or `host`.
fn host_port(raw: &str) -> (&str, u16) {
    let raw = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    match raw.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().unwrap_or(1883)),
        None => (raw, 1883),
    }
}

/// A topic string the client accepts.
fn topic_name(topic: &str) -> Option<TopicName<'_>> {
    TopicName::new(MqttString::try_from(topic).ok()?)
}

/// Only status, config and policy are retained (protocol §3).
fn retain_for(topic: &Topic) -> bool {
    matches!(
        topic,
        Topic::Status(_) | Topic::Config(_) | Topic::Policy(_)
    )
}

impl Node {
    /// Redraws the display when due. Never fails the loop.
    pub fn refresh_display(&mut self, online: bool, now_mono: u64) {
        if !self.display.configured() {
            return;
        }
        let pump = if self.pump.is_faulted() {
            PumpGlance::Faulted
        } else if ARMING.is_armed() && self.state.config.is_some_and(|c| c.pump.enabled) {
            PumpGlance::Ready
        } else {
            PumpGlance::Disarmed
        };
        let node_id = self.node_id.to_string();
        let glance = Glance {
            node_id: &node_id,
            online,
            clock_synced: self.clock.is_synced(now_mono),
            pump,
            batch: self.last_batch.as_ref(),
        };
        // Reborrowed in a closure so the object lifetime can shorten.
        #[allow(clippy::option_as_ref_deref)]
        let i2c = self
            .i2c
            .as_mut()
            .map(|bus| -> &mut dyn I2cBus { &mut **bus });
        let failures = self.display.failures();
        self.display.tick(i2c, now_mono, &glance);
        if self.display.failures() > failures {
            log::warn!("status display did not respond; retrying later");
        }
    }

    /// Reads one batch from what is fitted; the one place the sensor set is
    /// assembled.
    pub fn read_batch(&mut self, now_mono: u64) -> Option<TelemetryBatch> {
        let mut batch = TelemetryBatch {
            batch_id: uuid::Uuid::from_u64_pair(now_mono, self.identity.boot_generation),
            samples: Vec::new(),
            age_ms: None,
        };
        let contacts = (self.contacts)();
        self.state
            .provisioning
            .water_inputs
            .append(contacts, &mut batch);
        let soil_errors = self.soil.sample(&mut batch);
        rhizo_node_app::inputs::append_tank_high(
            self.state.provisioning.peripherals.tank_high,
            contacts,
            &mut batch,
        );
        {
            let mut modbus = self.modbus.as_ref().map(|bus| bus.borrow_mut());
            let exchange = modbus
                .as_mut()
                .map(|bus| -> &mut rhizo_node_app::sensors::Exchange { &mut ***bus });
            #[allow(clippy::option_as_ref_deref)]
            let i2c = self
                .i2c
                .as_mut()
                .map(|bus| -> &mut dyn I2cBus { &mut **bus });
            self.env.sample(now_mono, i2c, exchange, &mut batch);
        }
        self.lights.append(&mut batch);
        if soil_errors.total() > 0 {
            log::warn!("soil sensor errors this cycle: {soil_errors:?}");
        }
        if batch.validate().is_ok() {
            self.last_batch = Some(batch.clone());
            Some(batch)
        } else {
            None
        }
    }

    fn envelope<T>(&mut self, kind: MessageKind, now_mono: u64, data: T) -> Envelope<T> {
        let now_ms = self.clock.now_ms_at(now_mono).map(UtcMillis);
        Envelope {
            v: rhizo_mqtt_contract::PROTOCOL_VERSION,
            kind,
            message_id: identity::mint_message_id(now_ms, &mut self.rng),
            node_id: self.node_id.clone(),
            boot_id: Some(self.identity.boot_id),
            sequence: Some(now_mono),
            node_time_ms: now_ms,
            clock_synced: Some(now_ms.is_some()),
            data,
        }
    }

    fn status(&self, now_mono: u64) -> NodeStatus {
        let mut actuators = self
            .state
            .provisioning
            .water_inputs
            .actuators(!self.pump.is_faulted());
        actuators.extend(self.lights.actuators());
        NodeStatus {
            boot_generation: self.identity.boot_generation,
            status: NodeStatusValue::Online,
            reason: None,
            // The same version as the release package and the ESP32 image: the
            // board and chip are reported apart (`hardware`).
            firmware_version: Some(rhizo_node_app::FIRMWARE_VERSION.into()),
            protocol_version: Some(rhizo_mqtt_contract::PROTOCOL_VERSION),
            applied_config_version: self.state.config_version,
            uptime_ms: Some(now_mono),
            free_heap_bytes: u32::try_from((self.free_heap)()).ok(),
            rssi_dbm: self.rssi_dbm,
            // Offline policies are not applied on this image (module docs).
            applied_policy_versions: alloc::collections::BTreeMap::new(),
            connectivity: None,
            power: Some(Box::new(PowerStatus {
                mode: self.cycle.mode(),
                wake_interval_seconds: (self.cycle.mode() == PowerMode::Battery)
                    .then(|| config::wake_interval_seconds(&self.state)),
                expected_wake_ms: None,
                wake_reason: Some(self.cycle.wake_reason()),
                // No battery measurement on this board (no INA260 fitted).
                battery_mv: None,
                awake_ms: Some(self.cycle.awake_ms(now_mono)),
                cycle: (self.cycle.mode() == PowerMode::Battery).then(|| self.wake.report()),
            })),
            capabilities: NodeCapabilities {
                sensors: {
                    let mut sensors = self.soil.capabilities();
                    sensors.extend(self.state.provisioning.water_inputs.sensors());
                    sensors.extend(rhizo_node_app::inputs::tank_high_sensor(
                        self.state.provisioning.peripherals.tank_high,
                    ));
                    sensors.extend(self.env.capabilities());
                    sensors.extend(self.lights.sensors());
                    sensors
                },
                displays: self.display.capabilities(),
                actuators: actuators.clone(),
                cameras: crate::camera::snapshot()
                    .map(|(c, _)| alloc::vec![c])
                    .unwrap_or_default(),
            },
            limits: Some(rhizo_node_app::reported_limits()),
            hardware: Some(rhizo_node_app::hardware_info(
                crate::board::PROFILE.trim_start_matches("board-"),
                "rp2350",
                Some(crate::diag::chip_revision()),
                [
                    u32::try_from(hw::FLASH_SIZE).ok(),
                    u32::try_from(crate::HEAP_BYTES).ok(),
                ],
                // Deep sleep through POWMAN (sleep.rs): battery mode offered.
                Some(&self.state),
            )),
            firmware: Some(Box::new(self.manage.firmware_info())),
            commands: Some({
                let mut commands = rhizo_node_app::accepted_commands(&actuators);
                commands.push(rhizo_mqtt_contract::payload::PERIPHERALS_FEATURE.into());
                commands.push(rhizo_mqtt_contract::payload::HARDWARE_FEATURE.into());
                commands.push(rhizo_mqtt_contract::payload::GAUGE_FEATURE.into());
                // Restart, diagnostics and log level; updates are refused
                // (one slot, no update client: manage.rs).
                commands.push(String::from("manage"));
                // The status LED flashes on request (led.rs).
                commands.push(String::from("identify"));
                if crate::camera::running() {
                    commands.push(alloc::string::String::from("camera"));
                }
                commands
            }),
            water_usage: rhizo_node_app::water_usage(&self.state, &actuators),
            pump_blocks: rhizo_node_app::pump_blocks(
                &self.state,
                &self.gate_inputs(now_mono),
                &actuators,
            ),
            memory: None,
            cameras: crate::camera::snapshot().map(|(_, s)| alloc::vec![s]),
            update: self.manage.report().map(Box::new),
            config_rejected: self.config_rejected.clone(),
        }
    }

    fn gate_inputs(&self, now_mono: u64) -> GateInputs {
        let config = self.state.config;
        let contacts = (self.contacts)();
        let at = ClockAt::capture(&self.clock, now_mono);
        let now_ms = rhizo_node_app::ports::Clock::now_ms(&at);
        GateInputs {
            clock_synced: now_ms.is_some(),
            now_ms: UtcMillis(now_ms.unwrap_or(0)),
            // Unfitted inputs stay unknown, and the shared gate refuses unknown.
            leak: self.state.provisioning.water_inputs.leak(contacts),
            tank_percent: self.state.provisioning.water_inputs.tank_percent(contacts),
            tank_min_percent: config.map_or(15.0, |c| c.tank.min_percent),
            // From the acceptance of an update to its confirmation: no
            // watering (ADR-026 §5).
            pump_enabled: config.is_some_and(|c| c.pump.enabled)
                && ARMING.is_armed()
                && !self.manage.blocks_sleep(),
            pump_faulted: self.pump.is_faulted(),
            pump_ml_per_second: config::pump_ml_per_second(&self.state),
        }
    }
}

/// Resolves the broker.
pub(crate) async fn resolve(stack: Stack<'static>, host: &str) -> Result<Ipv4Addr, SessionError> {
    if let Ok(address) = Ipv4Addr::from_str(host) {
        return Ok(address);
    }
    let found = stack
        .dns_query(host, DnsQueryType::A)
        .await
        .map_err(|_| SessionError::Resolve)?;
    match found.first() {
        Some(embassy_net::IpAddress::Ipv4(address)) => Ok(*address),
        _ => Err(SessionError::Resolve),
    }
}

/// One inbound message, copied out of the client's buffer.
struct Inbound {
    topic: String,
    payload: Vec<u8>,
}

/// Packet ids the broker acknowledged since the last look (a PUBACK is not
/// delivery: only `command.result.ack` and `event.ack` are).
static ACKED: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Vec<u16>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(Vec::new()));

/// Messages that arrived while a dose ran or an update streamed, for the
/// session loop to handle after it, oldest first: only a cancel is acted on
/// during the download, and a stop disarmed on receipt already. Bounded
/// (`Backlog`): past it a message is refused and the session reconnects.
static DEFERRED: embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<Backlog<Inbound>>,
> = embassy_sync::blocking_mutex::Mutex::new(core::cell::RefCell::new(Backlog::new()));

/// Keeps a message for the session loop; a refusal is reported by the next
/// take.
fn defer(message: Inbound) {
    let size = message.topic.len() + message.payload.len();
    if !DEFERRED.lock(|d| d.borrow_mut().push(message, size)) {
        log::warn!("deferred messages full: one refused, the session reconnects");
    }
}

fn take_acked() -> Vec<u16> {
    ACKED.lock(|a| core::mem::take(&mut *a.borrow_mut()))
}

fn take_publish(event: Event<'_, 0, 0>, inbox: &mut Vec<Inbound>) -> Result<(), SessionError> {
    if let Event::PublishAcknowledged(ack) = &event {
        let id = ack.packet_identifier.get().get();
        ACKED.lock(|a| {
            let mut a = a.borrow_mut();
            if a.len() < 32 {
                a.push(id);
            }
        });
        return Ok(());
    }
    if let Event::Publish(publish) = event {
        let topic = match &publish.topic {
            TopicReference::Name(name) | TopicReference::Mapping(name, _) => {
                let text: &MqttString<'_> = name.as_ref();
                let text: &str = text.as_ref();
                text.to_string()
            }
            TopicReference::Alias(_) => return Ok(()),
        };
        inbox.push(Inbound {
            topic,
            payload: publish.message.to_vec(),
        });
    }
    Ok(())
}

/// Publishes with the retention and QoS the topic requires.
async fn send<T: serde::Serialize>(
    client: &mut Mqtt<'_, '_>,
    topic: &Topic,
    envelope: &Envelope<T>,
) -> Result<(), SessionError> {
    send_with_id(client, topic, envelope).await.map(|_| ())
}

/// As [`send`], with the packet id of the QoS 1 publish.
async fn send_with_id<T: serde::Serialize>(
    client: &mut Mqtt<'_, '_>,
    topic: &Topic,
    envelope: &Envelope<T>,
) -> Result<Option<u16>, SessionError> {
    let Ok(payload) = envelope.to_json() else {
        log::error!("failed to encode a {:?} payload", envelope.kind);
        return Ok(None);
    };
    let name = topic.as_string();
    let name = topic_name(&name).ok_or(SessionError::Mqtt)?;
    let mut options = PublicationOptions::new(TopicReference::Name(name)).at_least_once();
    if retain_for(topic) {
        options = options.retain();
    }
    client
        .publish(&options, Bytes::from(payload.as_bytes()))
        .await
        .map(|id| id.map(|id| id.get().get()))
        .map_err(|error| {
            log::warn!("publish to {topic:?} failed: {error:?}");
            SessionError::Mqtt
        })
}

/// Runs one broker session until it ends.
#[allow(clippy::too_many_lines)]
pub async fn session(
    node: &mut Node,
    stack: Stack<'static>,
    host: &str,
    user: Option<&str>,
    pass: Option<&str>,
) -> Result<SessionEnd, SessionError> {
    node.net = Some((stack, rhizo_firmware::broker_host(host).into()));
    let (host, port) = host_port(host);
    let address = resolve(stack, host).await?;
    let mut rx = [0u8; 4096];
    let mut tx = [0u8; 4096];
    let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
    socket.set_timeout(Some(Duration::from_secs(u64::from(KEEP_ALIVE_S) * 2)));
    socket.connect((address, port)).await.map_err(|error| {
        log::warn!("broker {host}:{port} unreachable: {error:?}");
        SessionError::Connect
    })?;

    let will_topic = Topic::Status(node.node_id.clone()).as_string();
    let will_payload =
        rhizo_node_app::will::last_will_payload(&node.node_id, node.identity, &mut node.rng);
    // A stop disarms as it is decoded, before its PUBACK is sent and
    // flushed. A stop queued behind an earlier publication whose PUBACK is
    // stuck stays unread; `ACK_WATCH` ends a run once that has lasted
    // `ACK_STALL_MS`.
    let own = node.node_id.clone();
    let on_receipt = |publish: &Publish<'_, 0, 0>| {
        rhizo_node_app::stepped::receipt::gate(
            &ARMING,
            &hw::ACK_WATCH,
            &own,
            publish,
            monotonic_ms(),
        )
    };
    let mut buffer = AllocBuffer;
    let mut client: Mqtt<'_, '_> = Client::new(&mut buffer);
    client.ack_manually_when(&on_receipt);
    let mut options = ConnectOptions::new()
        .clean_start()
        .keep_alive(KeepAlive::Seconds(
            NonZero::new(KEEP_ALIVE_S).unwrap_or(NonZero::<u16>::MIN),
        ))
        .will(
            WillOptions::new(
                topic_name(&will_topic).ok_or(SessionError::Mqtt)?,
                MqttBinary::try_from(will_payload.as_bytes()).map_err(|_| SessionError::Mqtt)?,
            )
            .at_least_once()
            .retain(),
        );
    if let Some(user) = user {
        options = options.user_name(MqttString::try_from(user).map_err(|_| SessionError::Mqtt)?);
    }
    if let Some(pass) = pass {
        options = options.password(MqttBinary::try_from(pass).map_err(|_| SessionError::Mqtt)?);
    }
    let client_id = node.node_id.to_string();
    client
        .connect(
            socket,
            &options,
            Some(MqttString::try_from(client_id.as_str()).map_err(|_| SessionError::Mqtt)?),
        )
        .await
        .map_err(|error| {
            log::warn!("mqtt connect refused: {error:?}");
            SessionError::Mqtt
        })?;
    log::info!("mqtt session up");
    node.manage.mqtt_connects = node.manage.mqtt_connects.saturating_add(1);
    node.wake.session_up(monotonic_ms());
    let _ = take_acked();

    let mut inbox: Vec<Inbound> = Vec::new();
    for topic in Topic::node_subscriptions(&node.node_id) {
        let filter = MqttString::try_from(topic.as_str()).map_err(|_| SessionError::Mqtt)?;
        let filter = TopicFilter::new(filter).ok_or(SessionError::Mqtt)?;
        client
            .subscribe(filter, &SubscriptionOptions::new().at_least_once())
            .await
            .map_err(|_| SessionError::Mqtt)?;
        // Retained configuration can arrive before the SUBACK: keep it.
        loop {
            match client.poll().await.map_err(|_| SessionError::Mqtt)? {
                Event::Suback(_) => break,
                other => take_publish(other, &mut inbox)?,
            }
        }
        log::info!("subscribed {topic}");
    }

    let now = monotonic_ms();
    let status = node.status(now);
    let envelope = node.envelope(MessageKind::NodeStatus, now, status);
    send(&mut client, &Topic::Status(node.node_id.clone()), &envelope).await?;

    let interval_ms = || u64::from(config::telemetry_interval_seconds(&node.state)) * 1000;
    let mut next_telemetry_ms = node.ring.next_due(interval_ms());
    let mut telemetry_cycles: u32 = 0;
    let mut last_unsynced_status_ms = 0u64;
    let mut last_ping_ms = monotonic_ms();

    loop {
        match select(client.poll_header(), Timer::after_millis(TICK_MS)).await {
            Either::First(Ok(header)) => {
                let event = client.poll_body(header).await.map_err(|error| {
                    log::warn!("mqtt session dropped: {error:?}");
                    SessionError::Mqtt
                })?;
                take_publish(event, &mut inbox)?;
            }
            Either::First(Err(error)) => {
                log::warn!("mqtt session dropped: {error:?}");
                return Err(SessionError::Mqtt);
            }
            Either::Second(()) => {}
        }
        let now_mono = monotonic_ms();
        node.daily_clock
            .tick(&mut node.state, &mut node.nvs, now_mono);
        node.lights.tick(now_mono);
        node.refresh_display(true, now_mono);
        node.manage.tick((node.free_heap)());
        let hub_now = node.clock.now_ms_at(now_mono).map(UtcMillis);
        match node
            .manage
            .update_tick(hub_now, true, node.clock.is_synced(now_mono))
        {
            rhizo_firmware::update::Tick::Nothing => {}
            rhizo_firmware::update::Tick::Changed => {
                publish_status(node, &mut client, now_mono).await?;
            }
            rhizo_firmware::update::Tick::Restart => {
                publish_status(node, &mut client, now_mono).await?;
                restart(node, "self-test failed").await;
            }
        }
        keep_awake(node, now_mono);
        indicate(node, true);
        for id in take_acked() {
            node.wake.acknowledged(u32::from(id), now_mono);
        }

        // What waited during a dose or a download first, then what came
        // since: arrival order.
        let (mut messages, refused) = DEFERRED.lock(|d| d.borrow_mut().take());
        messages.append(&mut inbox);
        for message in messages {
            node.wake.activity(now_mono);
            dispatch(node, &mut client, &message, now_mono).await?;
        }
        if refused {
            // The broker sends the retained configuration again; a refused
            // command gets no result and expires at the Hub.
            return Err(SessionError::Mqtt);
        }
        camera_exchange(node, &mut client, now_mono).await?;

        let interval = u64::from(config::telemetry_interval_seconds(&node.state)) * 1000;
        let battery = node.cycle.mode() == PowerMode::Battery;
        if now_mono >= next_telemetry_ms || (battery && node.wake.needs_reading()) {
            next_telemetry_ms = now_mono.saturating_add(interval);
            if let Some(batch) = node.read_batch(now_mono) {
                node.ring.push(batch, now_mono);
            }
            node.wake.sampled(0);
            let mut packets = Vec::new();
            for batch in node.ring.drain(now_mono) {
                let envelope = node.envelope(MessageKind::TelemetryBatch, now_mono, batch);
                packets.push(
                    send_with_id(
                        &mut client,
                        &Topic::Telemetry(node.node_id.clone()),
                        &envelope,
                    )
                    .await?
                    .map(u32::from),
                );
            }
            node.wake.published(&packets, now_mono);
            telemetry_cycles = telemetry_cycles.wrapping_add(1);
            if telemetry_cycles.is_multiple_of(telemetry::STATUS_HEARTBEAT_INTERVALS) {
                publish_status(node, &mut client, now_mono).await?;
            }
        }

        // Protocol §5.12: while unsynchronised the retained status is the
        // request for `hub.time`, at most once a minute.
        if !node.clock.is_synced(now_mono)
            && now_mono.saturating_sub(last_unsynced_status_ms)
                >= telemetry::UNSYNCED_STATUS_REPUBLISH_MS
        {
            last_unsynced_status_ms = now_mono;
            publish_status(node, &mut client, now_mono).await?;
        }

        let due: Vec<CommandResult> = node
            .state
            .pending_results
            .due(now_mono)
            .into_iter()
            .cloned()
            .collect();
        for result in due {
            publish_result(node, &mut client, &result, now_mono).await?;
        }

        if now_mono.saturating_sub(last_ping_ms) >= PING_MS {
            last_ping_ms = now_mono;
            client.ping().await.map_err(|_| SessionError::Mqtt)?;
        }

        // Battery mode: announce and sleep once the reading is delivered and
        // the Hub has had its say, or when the budget is spent without that.
        // Never during an update (ADR-026 §5).
        if battery && !node.cycle.must_stay_awake(now_mono) && !node.manage.blocks_sleep() {
            let budget = config::awake_budget_seconds(&node.state);
            let owes_hub = !node.state.pending_results.is_empty() || !node.state.buffer.is_empty();
            let finished = node
                .wake
                .finished(now_mono, node.clock.is_synced(now_mono), owes_hub);
            let spent = node.cycle.idle_budget_spent(now_mono, budget)
                && node.cycle.reach_hub_left_ms(now_mono, budget) == Some(0);
            if (finished || spent)
                && announce_sleep(node, &mut client, &mut inbox, now_mono).await?
            {
                // A clean DISCONNECT: the broker publishes no Last Will over
                // the announcement.
                let _ = client
                    .disconnect(&rust_mqtt::client::options::DisconnectOptions::new())
                    .await;
                return Ok(SessionEnd::Sleep);
            }
            let now = monotonic_ms();
            if node.cycle.overstayed(now, budget)
                && node.cycle.request_unannounced_sleep(now, budget).is_ok()
            {
                log::warn!("sleep could not be announced; sleeping unannounced");
                let _ = client
                    .disconnect(&rust_mqtt::client::options::DisconnectOptions::new())
                    .await;
                return Ok(SessionEnd::Sleep);
            }
        }
    }
}

/// Applies the guaranteed awake time (M14-016).
pub fn keep_awake(node: &mut Node, now_mono: u64) {
    let owed = rhizo_node_app::hub_limits::awake_owed_ms(
        &node.state,
        node.cycle.wake_reason(),
        now_mono,
        None,
    );
    node.cycle.keep_awake(now_mono, owed);
}

/// The sleep announcement (ADR-018, F-090-52): the retained `node.status`
/// offline with `sleeping`, its PUBACK observed before anything else, then
/// the state persisted. Returns whether the Node may now sleep.
async fn announce_sleep(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    inbox: &mut Vec<Inbound>,
    now_mono: u64,
) -> Result<bool, SessionError> {
    crate::led::event(rhizo_node_app::indicator::Event::EnteringSleep);
    let mut status = node.status(now_mono);
    status.status = NodeStatusValue::Offline;
    status.reason = Some(String::from("sleeping"));
    if status.announced_sleep_interval_seconds().is_none() {
        log::warn!("sleep announcement would not open a wake window; staying awake");
        return Ok(false);
    }
    let envelope = node.envelope(MessageKind::NodeStatus, now_mono, status);
    let Some(id) = send_with_id(client, &Topic::Status(node.node_id.clone()), &envelope).await?
    else {
        return Ok(false);
    };
    log::info!("sleep announcement published packet_id={id}");
    let deadline = monotonic_ms().saturating_add(5_000);
    let mut acknowledged = false;
    while monotonic_ms() < deadline && !acknowledged {
        if let Ok(Ok(header)) = with_timeout(Duration::from_millis(200), client.poll_header()).await
        {
            let event = client
                .poll_body(header)
                .await
                .map_err(|_| SessionError::Mqtt)?;
            take_publish(event, inbox)?;
        }
        let acked = take_acked();
        acknowledged = acked.contains(&id);
        for other in acked.into_iter().filter(|a| *a != id) {
            node.wake.acknowledged(u32::from(other), now_mono);
        }
        if !inbox.is_empty() {
            log::info!("sleep postponed: inbound work pending");
            return Ok(false);
        }
    }
    if !acknowledged {
        log::warn!("sleep refused: no PUBACK for packet_id={id}");
        return Ok(false);
    }
    node.cycle.announcement_acknowledged();
    node.daily_clock
        .tick(&mut node.state, &mut node.nvs, monotonic_ms());
    if node.nvs.store(&node.state).is_err() {
        log::error!("sleep refused: the state could not be persisted");
        return Ok(false);
    }
    match node.cycle.request_sleep() {
        Ok(()) => Ok(true),
        Err(refused) => {
            log::info!("sleep refused: {refused:?}");
            Ok(false)
        }
    }
}

/// The one place the core is powered down: the wake machine must authorise
/// it. Returns only if it did not; a refusal by POWMAN restarts the chip.
pub async fn sleep(node: &mut Node) {
    use rhizo_node_app::ports::Pump as _;
    let action = node.cycle.step(monotonic_ms(), 0);
    if action != rhizo_node_app::power::WakeAction::Sleep {
        return;
    }
    node.daily_clock
        .tick(&mut node.state, &mut node.nvs, monotonic_ms());
    if node.nvs.store(&node.state).is_err() {
        log::error!("sleep refused: the state could not be persisted");
        return;
    }
    // A Node that would not wake does not sleep (sleep.rs).
    if let Err(refused) = crate::sleep::alarm_self_test() {
        log::error!("sleep refused: {refused:?}; staying awake");
        node.cycle.set_mode(PowerMode::AlwaysOn, monotonic_ms());
        return;
    }
    node.lights.all_off();
    node.pump.off();
    crate::led::sleeping();
    let seconds = config::wake_interval_seconds(&node.state);
    let report = node.wake.report();
    log::info!(
        "WAKE_END count={} awake_ms={} failure={:?}; sleeping {seconds} s",
        report.wake_count,
        node.cycle.awake_ms(monotonic_ms()),
        node.wake.failure(),
    );
    // Time for the line to leave over USB, if a terminal is open.
    Timer::after_millis(150).await;
    let sealed = rhizo_node_app::power::RtcSleepState::seal(
        crate::sleep::aon_ms(),
        node.identity.boot_generation,
        node.state.offline_runtime.cooldown_remaining_ms,
    );
    let refused = crate::sleep::enter(u64::from(seconds) * 1000, sealed, node.wake.log_at_sleep());
    crate::diag::note(crate::diag::Restart::Software, "POWMAN refused the sleep");
    log::error!("POWMAN refused the sleep: {refused:?}; restarting");
    cortex_m::peripheral::SCB::sys_reset();
}

async fn publish_status(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    now_mono: u64,
) -> Result<(), SessionError> {
    let status = node.status(now_mono);
    let envelope = node.envelope(MessageKind::NodeStatus, now_mono, status);
    send(client, &Topic::Status(node.node_id.clone()), &envelope).await
}

async fn publish_result(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    result: &CommandResult,
    now_mono: u64,
) -> Result<(), SessionError> {
    let envelope = node.envelope(MessageKind::CommandResult, now_mono, result.clone());
    send(
        client,
        &Topic::CommandResult(node.node_id.clone()),
        &envelope,
    )
    .await?;
    node.state
        .pending_results
        .mark_published(result.command_id, now_mono);
    let _ = node.nvs.store(&node.state);
    Ok(())
}

/// The one snapshot the status LED gets (led.rs), on every pass of a loop.
pub fn indicate(node: &Node, connected: bool) {
    let inputs = node.gate_inputs(monotonic_ms());
    crate::led::health(rhizo_node_app::indicator::Health {
        connected,
        recoverable: node.config_rejected.is_some() || node.wake.report().failed_streak >= 2,
        critical: inputs.pump_faulted
            || inputs.leak == rhizo_mqtt_contract::safety::LeakState::Detected,
        pump_active: false,
    });
}

/// Handles one water dose end to end: the gate, the pump and the result.
///
/// The run is stepped asynchronously ([`dose`]) so the MQTT session keeps
/// reading while the pump runs: a configuration that disables the pump stops
/// it within one poll, as the ESP image's receive callback does.
async fn run_water(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    command: &WaterCommand,
    now_mono: u64,
) -> Result<(), SessionError> {
    let inputs = node.gate_inputs(now_mono);
    let started = monotonic_ms();
    // Watering first: no picture while this runs (camera.rs).
    crate::camera::dose(true);
    crate::led::dose_starts().await;
    let mut broken = false;
    let handled = match start_water(&mut node.state, &mut node.nvs, command, &inputs) {
        WaterStart::Finished(handled) => handled,
        WaterStart::Dose(water) => {
            let (outcome, lost) = dose(&mut node.pump, client, &water).await;
            broken = lost;
            finish_water(&mut node.state, &mut node.nvs, water, outcome)
        }
    };
    crate::camera::dose(false);
    crate::led::dose_ended();
    log::info!(
        "water: {:?} {:?} ran={} took_ms={}",
        handled.result.status,
        handled.result.reason,
        handled.actuated,
        monotonic_ms().saturating_sub(started)
    );
    if handled.saturation_raised {
        log::error!(
            "pending-result ledger saturated: actuation refused until results are acknowledged"
        );
    }
    if broken {
        // The result is ledgered; it is published again after the reconnect.
        log::warn!("mqtt session lost during the dose; reconnecting");
        return Err(SessionError::Mqtt);
    }
    publish_result(node, client, &handled.result, monotonic_ms()).await
}

/// One bounded run, stepped with async waits while MQTT is read alongside
/// (node-app `stepped::run_dose`, which also stops the output if this
/// future is dropped before the run ends).
///
/// The reader takes every packet the broker sends and yields after each, so
/// traffic never starves the run. A stop needs nothing from it: the client's
/// receipt hook disarmed as the packet was decoded, and the run's wait ends
/// at once. A stop queued behind a publication whose PUBACK cannot leave is
/// never decoded; the run ends once that acknowledgement has waited
/// `ACK_STALL_MS` (`hw::ACK_WATCH`). Every message waits in `DEFERRED` for the session loop, which
/// handles it after the dose, so a water command received now never
/// overlaps this dose. A read that stalls or fails never delays a step.
/// Returns the run's outcome (the pump stopped) and whether the session must
/// reconnect (the reader failed, or was cut in the middle of a packet when
/// the run ended).
async fn dose(
    pump: &mut hw::ServoPump,
    client: &mut Mqtt<'_, '_>,
    water: &rhizo_node_app::command::WaterDose,
) -> (Result<u32, rhizo_node_app::ports::PumpError>, bool) {
    let in_packet = core::cell::Cell::new(false);
    // Whatever the session loop's last poll left noted was handed over.
    hw::ACK_WATCH.reset();
    let reader = async {
        loop {
            let Ok(header) = client.poll_header().await else {
                return;
            };
            in_packet.set(true);
            let was = ARMING.is_armed();
            let body = client.poll_body(header).await;
            hw::ACK_WATCH.delivered(monotonic_ms());
            let Ok(event) = body else {
                return;
            };
            if was && !ARMING.is_armed() {
                log::warn!("stop received during the dose");
            }
            let mut got = Vec::new();
            if take_publish(event, &mut got).is_err() {
                return;
            }
            in_packet.set(false);
            for message in got {
                defer(message);
            }
            rhizo_node_app::stepped::yield_now().await;
        }
    };
    let (outcome, reader_ended) = rhizo_node_app::stepped::run_dose(
        pump,
        water,
        |ms| Timer::after_millis(u64::from(ms)),
        || !rhizo_node_app::pump_run::may_continue(&ARMING, &hw::ACK_WATCH, monotonic_ms()),
        reader,
    )
    .await;
    (outcome, reader_ended || in_packet.get())
}

async fn dispatch(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    message: &Inbound,
    now_mono: u64,
) -> Result<(), SessionError> {
    let topic = match Topic::parse(&message.topic) {
        Ok(topic) if topic.node_id() == &node.node_id => topic,
        _ => {
            log::warn!("ignoring {}", message.topic);
            return Ok(());
        }
    };
    let payload = message.payload.as_slice();
    match topic {
        Topic::Time(_) => {
            if let Ok(envelope) = Envelope::<HubTime>::from_json(payload) {
                let was_synced = node.clock.is_synced(now_mono);
                if node.clock.apply(envelope.data.hub_time_ms, now_mono) {
                    log::info!("clock synchronised from the Hub");
                    if !was_synced {
                        publish_status(node, client, now_mono).await?;
                    }
                }
            }
        }
        Topic::Config(_) => {
            if let Ok(envelope) = Envelope::<NodeConfig>::from_json(payload) {
                // The hardware the Hub sets (M13-057), checked against this
                // board's table and never while a dose is in flight.
                let dose_open = node.state.in_flight_dose.is_some();
                let had_config = node.state.config_version.is_some();
                let (outcome, rebuild) = config::apply_with_peripherals(
                    &mut node.state,
                    &envelope.data,
                    Some(&crate::resources::RESOURCES),
                    dose_open,
                );
                if node
                    .cycle
                    .set_mode(config::power_mode(&node.state), now_mono)
                {
                    log::info!("power mode is now {:?}", node.cycle.mode());
                    node.wake.restart(now_mono);
                }
                if matches!(outcome, config::ConfigOutcome::Applied { .. }) {
                    ARMING.applied_after(&envelope.data, had_config);
                    node.config_rejected = None;
                } else if let Some(r) = outcome.rejection(envelope.data.config_version) {
                    node.config_rejected = Some(r);
                }
                log::info!("config: {outcome:?}; pump armed: {}", ARMING.is_armed());
                if outcome.must_store(&node.state) || rebuild {
                    let _ = node.nvs.store(&node.state);
                }
                publish_status(node, client, now_mono).await?;
                if rebuild {
                    // Buses and outputs are built once at boot. Pump and lights
                    // go off first; the status after the restart confirms.
                    use rhizo_node_app::ports::Pump as _;
                    node.pump.off();
                    node.lights.all_off();
                    log::info!("hardware changed; restarting to apply it");
                    crate::diag::note(crate::diag::Restart::Software, "hardware changed");
                    embassy_time::Timer::after_millis(300).await;
                    cortex_m::peripheral::SCB::sys_reset();
                }
            }
        }
        Topic::Policy(_) => {
            log::warn!("offline policy received; this image does not run offline policies");
        }
        Topic::CommandWater(_) => {
            if let Ok(envelope) = Envelope::<WaterCommand>::from_json(payload) {
                run_water(node, client, &envelope.data, now_mono).await?;
            }
        }
        Topic::CommandCalibrate(_) => {
            if let Ok(envelope) = Envelope::<CalibrateCommand>::from_json(payload) {
                let rate = config::pump_ml_per_second(&node.state);
                match rhizo_node_app::command::calibration_dose(&envelope.data, rate) {
                    Ok(dose) => run_water(node, client, &dose, now_mono).await?,
                    Err(reason) => {
                        let result = rhizo_node_app::command::result_for(
                            envelope.data.command_id,
                            0.0,
                            node.state.daily_usage.delivered_ml(),
                            CommandOrigin::HubCommand,
                            ResultOutcome::Rejected(reason),
                        );
                        publish_result(node, client, &result, now_mono).await?;
                    }
                }
            }
        }
        Topic::CommandResultAck(_) => {
            if let Ok(envelope) = Envelope::<CommandResultAck>::from_json(payload) {
                if rhizo_node_app::command::acknowledge_result(
                    &mut node.state,
                    envelope.data.command_id,
                ) {
                    log::info!("pending-result ledger recovered; actuation permitted again");
                }
                let _ = node.nvs.store(&node.state);
            }
        }
        Topic::EventsAck(_) => {
            if let Ok(envelope) = Envelope::<EventAck>::from_json(payload) {
                let outcome = node.state.buffer.acknowledge(
                    envelope.data.boot_id,
                    node.identity.boot_id,
                    envelope.data.through_node_seq,
                );
                log::info!("event.ack: {outcome:?}");
                let _ = node.nvs.store(&node.state);
            }
        }
        Topic::CommandTare(_) => log::info!("tare received; no scale fitted"),
        // Lights are not irrigation: no gate, no pump, no ledger.
        Topic::CommandLight(_) => {
            if let Ok(envelope) = Envelope::<LightCommand>::from_json(payload) {
                let at = ClockAt::capture(&node.clock, now_mono);
                let wall = rhizo_node_app::ports::Clock::now_ms(&at).map(UtcMillis);
                match node.lights.handle(&envelope.data, wall, now_mono) {
                    Ok(level) => {
                        log::info!("light {}: {level}%", envelope.data.actuator_id.as_str())
                    }
                    Err(refusal) => log::warn!(
                        "light {} refused: {refusal:?}",
                        envelope.data.actuator_id.as_str()
                    ),
                }
            }
        }
        // Cameras: handed to core 1 (camera.rs), never handled here.
        Topic::CameraConfig(_) | Topic::CommandCamera(_) | Topic::CameraGrant(_) => {
            use rhizo_mqtt_contract::payload::{CameraCommand, CameraConfig, CameraGrant};
            let message = match topic {
                Topic::CameraConfig(_) => Envelope::<CameraConfig>::from_json(&message.payload)
                    .ok()
                    .map(|e| crate::camera::In::Config(e.data)),
                Topic::CommandCamera(_) => Envelope::<CameraCommand>::from_json(&message.payload)
                    .ok()
                    .map(|e| crate::camera::In::Command(e.data)),
                _ => Envelope::<CameraGrant>::from_json(&message.payload)
                    .ok()
                    .map(|e| crate::camera::In::Grant(e.data)),
            };
            if let Some(m) = message {
                crate::camera::inbound(m);
            }
        }
        Topic::CommandManage(_) => {
            if let Ok(envelope) = Envelope::<ManageCommand>::from_json(payload) {
                manage(node, client, &envelope.data, now_mono).await?;
            }
        }
        Topic::Telemetry(_)
        | Topic::Actuator(_)
        | Topic::Events(_)
        | Topic::Status(_)
        | Topic::CameraCaptured(_)
        | Topic::Diagnostics(_)
        | Topic::CommandResult(_) => {}
    }
    Ok(())
}

/// One management command: the shared `Updater` decides, this acts.
async fn manage(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    cmd: &ManageCommand,
    now_mono: u64,
) -> Result<(), SessionError> {
    let now = node.clock.now_ms_at(now_mono).map(UtcMillis);
    // A dose runs synchronously, so none is running while this is handled;
    // an open one (interrupted, unreported) still refuses a restart.
    let activity = rhizo_firmware::update::Activity {
        pump_on: false,
        dose_open: node.state.in_flight_dose.is_some(),
    };
    let decision = node.manage.command(cmd, now, activity);
    log::info!("manage {:?}: {decision:?}", cmd.action);
    publish_status(node, client, now_mono).await?;
    match decision {
        Decision::Restart => {
            use rhizo_node_app::ports::Pump as _;
            node.pump.off();
            node.lights.all_off();
            log::warn!("restart requested by the Hub");
            crate::diag::note(crate::diag::Restart::Requested, "requested by the Hub");
            Timer::after_millis(300).await;
            cortex_m::peripheral::SCB::sys_reset();
        }
        Decision::Download(download) => {
            if update(node, client, &download).await? {
                restart(node, "update installed").await;
            }
        }
        Decision::Identify => crate::led::identify(),
        Decision::Diagnostics => {
            let answer = node.manage.diagnostics(
                cmd,
                node.clock.is_synced(now_mono),
                node.rssi_dbm,
                node.identity.boot_generation,
                (node.free_heap)(),
                node.ipv4,
            );
            let envelope = node.envelope(MessageKind::NodeDiagnostics, now_mono, answer);
            send(client, &Topic::Diagnostics(node.node_id.clone()), &envelope).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Pump and lights off, a note for the next start, the restart.
async fn restart(node: &mut Node, why: &str) -> ! {
    use rhizo_node_app::ports::Pump as _;
    node.pump.off();
    node.lights.all_off();
    log::warn!("restarting: {why}");
    crate::diag::note(crate::diag::Restart::Software, why);
    Timer::after_millis(300).await;
    cortex_m::peripheral::SCB::sys_reset()
}

/// Downloads, checks and selects a signed release (M13-028). Returns whether
/// the new image is selected and the Node must restart into it. The pump and
/// lights are off for all of it; the MQTT session is kept alive in between.
async fn update(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    d: &rhizo_mqtt_contract::payload::FirmwareDownload,
) -> Result<bool, SessionError> {
    use rhizo_node_app::ports::Pump as _;
    node.pump.off();
    node.lights.all_off();
    publish_status(node, client, monotonic_ms()).await?;
    let Some((stack, host)) = node.net.clone() else {
        node.manage.fail("no_network");
        publish_status(node, client, monotonic_ms()).await?;
        return Ok(false);
    };
    let address = match resolve(stack, &host).await {
        Ok(a) => a,
        Err(_) => {
            node.manage.fail("hub_unresolved");
            publish_status(node, client, monotonic_ms()).await?;
            return Ok(false);
        }
    };
    log::info!(
        "update: download {} ({} bytes) from port {}",
        d.release_id,
        d.size,
        d.port
    );
    let mut rx = alloc::vec![0u8; 4096];
    let mut tx = alloc::vec![0u8; 1024];

    // The manifest, then its check: hash, signatures, board, release, epoch.
    let manifest = match crate::download::get(
        stack,
        address,
        d.port,
        &d.manifest_path,
        &d.token,
        &mut rx,
        &mut tx,
    )
    .await
    {
        Ok(mut r) => r.all(rhizo_firmware::MAX_SIGNED_BYTES).await,
        Err(code) => Err(code),
    };
    let manifest = match manifest {
        Ok(bytes) => bytes,
        Err(code) => {
            log::warn!("update failed: manifest download: {code}");
            node.manage.fail(code);
            publish_status(node, client, monotonic_ms()).await?;
            return Ok(false);
        }
    };
    let revision = crate::diag::chip_revision();
    let started = monotonic_ms();
    let checked = {
        let running = node.manage.running(&revision);
        node.manage.manifest(&manifest, &running)
    };
    log::info!(
        "manifest checked in {} ms: {checked:?}",
        monotonic_ms().saturating_sub(started)
    );
    publish_status(node, client, monotonic_ms()).await?;
    if checked.is_err() {
        return Ok(false);
    }

    // The image into DFU, with progress in the status.
    let mut response = match crate::download::get(
        stack,
        address,
        d.port,
        &d.image_path,
        &d.token,
        &mut rx,
        &mut tx,
    )
    .await
    {
        Ok(r) => r,
        Err(code) => {
            log::warn!("update failed: image download: {code}");
            node.manage.fail(code);
            publish_status(node, client, monotonic_ms()).await?;
            return Ok(false);
        }
    };
    let mut buf = alloc::vec![0u8; 2048];
    let mut last_ping = monotonic_ms();
    let mut last_look = monotonic_ms();
    loop {
        let n = match response.next(&mut buf).await {
            Ok(n) => n,
            Err(code) => {
                log::warn!("update stopped: image download: {code}");
                node.manage.fail(code);
                publish_status(node, client, monotonic_ms()).await?;
                return Ok(false);
            }
        };
        if n == 0 {
            break;
        }
        match node.manage.chunk(&buf[..n]) {
            Ok(true) => publish_status(node, client, monotonic_ms()).await?,
            Ok(false) => {}
            Err(code) => {
                log::warn!("update stopped: {code}");
                publish_status(node, client, monotonic_ms()).await?;
                return Ok(false);
            }
        }
        if monotonic_ms().saturating_sub(last_ping) >= PING_MS {
            last_ping = monotonic_ms();
            client.ping().await.map_err(|_| SessionError::Mqtt)?;
        }
        if monotonic_ms().saturating_sub(last_look) >= LOOK_MS {
            last_look = monotonic_ms();
            if cancel_requested(node, client).await? {
                log::warn!("update cancelled by the Hub during the download");
                publish_status(node, client, monotonic_ms()).await?;
                return Ok(false);
            }
        }
    }
    drop(response);
    let done = node.manage.image_done();
    match done {
        Ok(()) => log::info!("image verified and selected; restarting into it"),
        Err(code) => log::warn!("update failed: {code}"),
    }
    publish_status(node, client, monotonic_ms()).await?;
    Ok(done.is_ok())
}

/// How often the download looks at the broker for a cancel.
const LOOK_MS: u64 = 500;

/// Reads what the broker has sent, briefly. A cancel goes to the `Updater`
/// at once (it aborts the slot and reports `cancelled`); everything else
/// waits in `DEFERRED` for the session loop.
async fn cancel_requested(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
) -> Result<bool, SessionError> {
    let mut arrived = Vec::new();
    if let Ok(Ok(header)) = with_timeout(Duration::from_millis(20), client.poll_header()).await {
        let event = client
            .poll_body(header)
            .await
            .map_err(|_| SessionError::Mqtt)?;
        take_publish(event, &mut arrived)?;
    }
    let mut cancelled = false;
    for message in arrived {
        let cancel = matches!(Topic::parse(&message.topic), Ok(Topic::CommandManage(id)) if id == node.node_id)
            .then(|| Envelope::<ManageCommand>::from_json(&message.payload).ok())
            .flatten()
            .filter(|e| e.data.action == rhizo_mqtt_contract::payload::ManageAction::CancelUpdate);
        if let Some(envelope) = cancel {
            let now = node.clock.now_ms_at(monotonic_ms()).map(UtcMillis);
            let activity = rhizo_firmware::update::Activity {
                pump_on: false,
                dose_open: node.state.in_flight_dose.is_some(),
            };
            let decision = node.manage.command(&envelope.data, now, activity);
            log::info!("manage CancelUpdate: {decision:?}");
            cancelled |= decision == Decision::Cancelled;
        } else {
            defer(message);
        }
    }
    Ok(cancelled)
}

/// Readings while the broker is out of reach, buffered with their age.
pub fn sample_offline(node: &mut Node, next_due_ms: &mut u64) {
    let now = monotonic_ms();
    node.daily_clock.tick(&mut node.state, &mut node.nvs, now);
    node.lights.tick(now);
    node.refresh_display(false, now);
    let interval = u64::from(config::telemetry_interval_seconds(&node.state)) * 1000;
    if now >= *next_due_ms {
        *next_due_ms = now.saturating_add(interval);
        if let Some(batch) = node.read_batch(now) {
            node.ring.push(batch, now);
        }
    }
}

/// Feeds core 1 the clock, the connection and the lamps; publishes its notices
/// and persists its ledger. Never waits on the camera.
async fn camera_exchange(
    node: &mut Node,
    client: &mut Mqtt<'_, '_>,
    now_mono: u64,
) -> Result<(), SessionError> {
    if !crate::camera::running() {
        return Ok(());
    }
    crate::camera::clock(node.clock.now_ms_at(now_mono), true);
    let lit: Vec<rhizo_mqtt_contract::payload::SensorId> = (1
        ..=rhizo_node_app::env::Peripherals::MAX_LIGHTS)
        .filter(|c| node.lights.level(*c).is_some_and(|l| l > 0))
        .filter_map(|c| {
            rhizo_mqtt_contract::payload::SensorId::parse(&alloc::format!("light-{c}")).ok()
        })
        .collect();
    crate::camera::inbound(crate::camera::In::Light(lit));
    while let Some(out) = crate::camera::outbound() {
        match out {
            crate::camera::Out::Publish(notice) => {
                let envelope = node.envelope(MessageKind::CameraCaptured, now_mono, *notice);
                send(
                    client,
                    &Topic::CameraCaptured(node.node_id.clone()),
                    &envelope,
                )
                .await?;
            }
            crate::camera::Out::Ledger(ledger) => {
                node.state.camera_ledger = Some(ledger);
                let _ = node.nvs.store(&node.state);
            }
        }
    }
    Ok(())
}
