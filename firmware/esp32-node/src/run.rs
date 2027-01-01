//! The Node loop: connect, publish, dispatch, and - in battery mode - sleep.
//!
//! # Where the decisions are not
//!
//! Nothing here decides whether to water, whether a configuration is
//! acceptable, whether a policy may activate, or how much budget is left. Every
//! one of those is a call into `rhizo-node-app`, which has no ESP-IDF
//! dependency and is covered by host tests with fake adapters. This module
//! moves bytes and time.
//!
//! # Ordering that is load-bearing
//!
//! * an interrupted dose is reported **before** anything network-related, and
//!   that already happened in `main` before this function is called;
//! * a `command.result` is published and acknowledged **before** buffered
//!   events are flushed and before sleep is announced, because a result still
//!   in flight when the radio goes down for fifteen minutes turns a completed
//!   dose into an unknown one (M9-021);
//! * the sleep announcement's PUBACK is observed **before** `deep_sleep`
//!   (F-090-52), and sleep is refused while an awake hold is outstanding.

use esp_idf_hal::delay::FreeRtos;
use esp_idf_svc::mqtt::client::EspMqttClient;

use rhizo_mqtt_contract::payload::{
    CalibrateCommand, CommandResult, CommandResultAck, EventAck, HubTime, LightCommand, NodeConfig,
    NodeStatus, NodeStatusValue, OfflinePolicySet, PowerMode, PowerStatus, TelemetryBatch,
    WaterCommand,
};
#[cfg(feature = "bench-virtual-actuator")]
use rhizo_mqtt_contract::safety::LeakState;
use rhizo_mqtt_contract::{CommandId, Envelope, EventId, MessageKind, NodeId, Topic, UtcMillis};

use rhizo_node_app::command::{handle_water, GateInputs};
use rhizo_node_app::isolation::{plant_to_evaluate, seam_inputs, IsolationDriver};
use rhizo_node_app::offline::AutonomousOutcome;
use rhizo_node_app::persist::{BootIdentity, PersistedState};
use rhizo_node_app::policy::UpdateStep;
use rhizo_node_app::ports::{NvsStore, Pump, Watchdog};
use rhizo_node_app::power::{WakeCycle, WakeReason};
use rhizo_node_app::telemetry::TelemetryRing;
#[cfg(not(feature = "bench-sensors"))]
use rhizo_node_app::telemetry::{ChemistryCurve, Sensors};
use rhizo_node_app::wake::WakeWork;
use rhizo_node_app::{config, identity, policy, telemetry};

use crate::hal::clock::{monotonic_ms, ClockAt, HubClock};
use crate::hal::rng::EspRng;
use crate::net::mqtt::{retain_for, BrokerSettings, QOS};
use crate::net::session::{Inbound, Session};

/// How often the loop wakes to do its housekeeping.
const TICK_MS: u32 = 250;

/// Everything the loop needs that is not a peripheral.
pub struct Context<'a, N: NvsStore, P: Pump> {
    /// Boot-selected soil adapters, shared by connected and isolated sampling.
    pub soil: &'a mut rhizo_node_app::sensors::SoilAdapters,
    /// Persisted state.
    pub state: &'a mut PersistedState,
    /// Durable storage.
    pub nvs: &'a mut N,
    /// Optional offline telemetry, independent of safety storage.
    pub journal:
        Option<&'a mut rhizo_node_app::telemetry_journal::Journal<crate::hal::nvs::History>>,
    /// Observed time for the daily limit.
    pub daily_clock: &'a mut rhizo_node_app::budget::DailyClock,
    /// The pump.
    pub pump: &'a mut P,
    /// Tank and leak contact levels.
    pub contacts: &'a dyn Fn() -> rhizo_node_app::inputs::Contacts,
    /// This boot's identity.
    pub identity: BootIdentity,
    /// The Node's own id.
    pub node_id: NodeId,
    /// Randomness for identifier generation.
    pub rng: EspRng,
    /// Provisioned environment and power sensors; empty when none are.
    pub env: &'a mut rhizo_node_app::env::EnvSensors,
    /// Light channels, all off until commanded and off again when a lease ends.
    pub lights: &'a mut rhizo_node_app::lights::LightBank,
    /// The board's I2C bus, constructed only when a sensor on it is provisioned.
    pub i2c: Option<&'a mut (dyn rhizo_node_app::ports::I2cBus + 'static)>,
    /// The RS485 Modbus bus, shared with the soil adapters.
    pub modbus: Option<rhizo_node_app::sensors::SharedBus>,
    /// What this wake has done so far, for the status and the decision to sleep.
    pub wake: &'a mut WakeWork,
    /// The optional status display; monitoring only.
    pub display: &'a mut rhizo_node_app::display::StatusDisplay,
    /// The last valid batch, for the display.
    pub last_batch: &'a mut Option<TelemetryBatch>,
    /// The camera thread, when a camera is provisioned and runs on this image.
    #[cfg(feature = "spi-camera")]
    pub camera: Option<&'a crate::camera::Link>,
    /// Firmware updates and diagnostics. `None` only while a management
    /// command has it (see [`manage`]).
    pub ota: &'a mut Option<crate::ota::Ota>,
}

/// Whether a firmware update keeps the pump, lights and sleep off now.
fn updating<N: NvsStore, P: Pump>(context: &Context<'_, N, P>) -> bool {
    context
        .ota
        .as_ref()
        .is_some_and(crate::ota::Ota::blocks_pump)
}

/// Restarts with the pump and lights off, after the record is stored.
fn restart_now<N: NvsStore, P: Pump>(context: &mut Context<'_, N, P>) -> ! {
    context.pump.off();
    context.lights.all_off();
    log::warn!("restarting on request or for an update: pump and lights off");
    FreeRtos::delay_ms(500);
    // SAFETY: the pump is off and every record is stored.
    unsafe { esp_idf_sys::esp_restart() }
}

/// The self-test and the download limit of an update, on every tick.
fn ota_tick<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    clock: &HubClock,
    connected: bool,
    now_mono: u64,
) -> bool {
    let now = clock.now_ms_at(now_mono).map(UtcMillis);
    let Some(ota) = context.ota.as_mut() else {
        return false;
    };
    let (changed, restart) = ota.tick(now, connected, clock.hub_online(now_mono));
    if restart {
        restart_now(context);
    }
    changed
}

/// The loop's side of an update: status, safe outputs, the watchdog.
struct Hooks<'x, 'a, N: NvsStore, P: Pump> {
    context: &'x mut Context<'a, N, P>,
    session: &'x mut Session,
    clock: &'x HubClock,
    cycle: &'x WakeCycle,
    feed: &'x mut dyn FnMut(),
}

impl<N: NvsStore, P: Pump> crate::ota::Hooks for Hooks<'_, '_, N, P> {
    fn safe(&mut self) {
        self.context.pump.off();
        self.context.lights.all_off();
    }

    fn status(&mut self, ota: &crate::ota::Ota) {
        let now_mono = monotonic_ms();
        let mut status = status_for(
            self.context,
            self.clock,
            self.cycle,
            now_mono,
            NodeStatusValue::Online,
            None,
        );
        if let Some(fw) = status.firmware.as_mut() {
            ota.fill(fw);
        }
        // The update client is out of the context while it runs, so
        // `status_for` cannot see it: without this the Hub refused the next
        // command as unsupported (found on board #1, 2026-12-24).
        if let Some(commands) = status.commands.as_mut() {
            if !commands.iter().any(|c| c == "manage") {
                commands.push("manage".to_owned());
            }
        }
        status.update = ota.report().map(Box::new);
        let envelope = envelope_for(
            self.context,
            self.clock,
            MessageKind::NodeStatus,
            now_mono,
            status,
        );
        publish(
            self.session.client(),
            &Topic::Status(self.context.node_id.clone()),
            &envelope,
        );
    }

    fn diagnostics(
        &mut self,
        ota: &mut crate::ota::Ota,
        cmd: &rhizo_mqtt_contract::payload::ManageCommand,
    ) {
        let now_mono = monotonic_ms();
        let mut data = ota.diagnostics(
            cmd,
            self.clock.is_synced(now_mono),
            crate::net::wifi::rssi_dbm(),
        );
        data.boot_generation = Some(self.context.identity.boot_generation);
        let counters = self.context.soil.counters();
        data.components = self
            .context
            .soil
            .capabilities()
            .into_iter()
            .chain(self.context.env.capabilities())
            .filter(|s| {
                !s.healthy
                    || s.errors > 0
                    || counters.iter().any(|(id, _)| id == s.sensor_id.as_str())
            })
            .map(|s| rhizo_mqtt_contract::payload::ComponentHealth {
                id: s.sensor_id.as_str().to_owned(),
                healthy: s.healthy,
                errors: s.errors,
                bus: counters
                    .iter()
                    .find(|(id, _)| id == s.sensor_id.as_str())
                    .map(|(_, c)| *c),
            })
            .collect();
        // Which known I2C addresses answer, never during a dose (M13-057).
        if self.context.state.in_flight_dose.is_none() {
            if let Some(bus) = self.context.i2c.as_deref_mut() {
                data.i2c_found = Some(rhizo_node_app::env::probe_known(bus));
            }
        }
        let envelope = envelope_for(
            self.context,
            self.clock,
            MessageKind::NodeDiagnostics,
            now_mono,
            data,
        );
        publish(
            self.session.client(),
            &Topic::Diagnostics(self.context.node_id.clone()),
            &envelope,
        );
    }

    fn feed(&mut self) {
        (self.feed)();
    }

    fn cancel_requested(
        &mut self,
    ) -> Option<(
        rhizo_mqtt_contract::payload::ManageCommand,
        Option<UtcMillis>,
    )> {
        use rhizo_mqtt_contract::payload::{ManageAction, ManageCommand};
        let mut found = None;
        let mut keep = Vec::new();
        for event in self.session.drain() {
            if found.is_none() {
                if let Inbound::Message {
                    topic: Some(Topic::CommandManage(_)),
                    payload,
                } = &event
                {
                    if let Ok(e) = Envelope::<ManageCommand>::from_json(payload) {
                        if e.data.action == ManageAction::CancelUpdate {
                            found = Some(e.data);
                            continue;
                        }
                    }
                }
            }
            keep.push(event);
        }
        self.session.requeue(keep);
        let now_mono = monotonic_ms();
        found.map(|c| (c, self.clock.now_ms_at(now_mono).map(UtcMillis)))
    }
}

/// `command.manage`: updates, rollback, diagnostics, log level (§5.17).
fn manage<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    cycle: &WakeCycle,
    payload: &[u8],
    now_mono: u64,
    feed: &mut dyn FnMut(),
) {
    let Ok(envelope) = Envelope::<rhizo_mqtt_contract::payload::ManageCommand>::from_json(payload)
    else {
        return;
    };
    let Some(mut ota) = context.ota.take() else {
        return;
    };
    let activity = rhizo_firmware::update::Activity {
        // A dose runs inside `run_water`, so the pump is never on here.
        pump_on: false,
        dose_open: context.state.in_flight_dose.is_some(),
    };
    let host = context
        .state
        .provisioning
        .mqtt_host
        .clone()
        .unwrap_or_default();
    let revision = chip_revision();
    let (slot_size, epoch) = (ota.slot_size(), ota.epoch());
    let hardware = crate::ota::running(
        crate::board::PROFILE,
        CHIP,
        revision.as_deref(),
        slot_size,
        epoch,
    );
    let now = clock.now_ms_at(now_mono).map(UtcMillis);
    let restart = {
        let mut hooks = Hooks {
            context: &mut *context,
            session,
            clock,
            cycle,
            feed,
        };
        ota.command(
            &envelope.data,
            now,
            activity,
            rhizo_firmware::broker_host(&host),
            &hardware,
            &mut hooks,
        )
    };
    *context.ota = Some(ota);
    if restart {
        restart_now(context);
    }
}

/// Why [`serve`] returned.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionEnd {
    /// The connection ended; the caller reconnects.
    Dropped,
    /// Sleep is announced and authorised; the caller closes the session and
    /// calls [`sleep`].
    Sleep,
}

/// Runs one connected session until it drops.
///
/// Returns when the session ends, so the caller can back off and reconnect -
/// **without limit**, because a Node that gives up needs a human. In battery
/// mode it also returns when the wake is over.
pub fn serve<N: NvsStore, P: Pump, W: Watchdog>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &mut HubClock,
    cycle: &mut WakeCycle,
    ring: &mut TelemetryRing,
    driver: &mut IsolationDriver,
    watchdog: &mut W,
) -> SessionEnd {
    let mut connected = false;
    // Replays go out on connection and then with a backoff, never per tick.
    let mut replays = rhizo_node_app::buffer::ReplayPacer::default();

    loop {
        watchdog.feed();
        let now_mono = monotonic_ms();
        context
            .daily_clock
            .tick(context.state, context.nvs, now_mono);
        context.lights.tick(now_mono);
        let online = connected && clock.hub_online(now_mono);
        camera_exchange(context, session, clock, online, now_mono);
        refresh_display(context, online, clock.is_synced(now_mono), now_mono);
        cycle.sync_holds();
        keep_awake(context, cycle, now_mono);
        indicate(context, clock, online, now_mono);
        if ota_tick(context, clock, connected, now_mono) && connected {
            publish_online_status(context, session, clock, cycle, now_mono);
        }

        for event in session.drain() {
            match event {
                Inbound::Connected => {
                    if let Err(error) = session.subscribe() {
                        log::warn!("mqtt subscriptions failed ({error}); reconnecting");
                        return SessionEnd::Dropped;
                    }
                    connected = true;
                    if let Some(ota) = context.ota.as_mut() {
                        ota.mqtt_connects = ota.mqtt_connects.saturating_add(1);
                    }
                    context.wake.session_up(now_mono);
                    clock.session_started(now_mono);
                    if let Some(journal) = context.journal.as_mut() {
                        journal.session_started();
                    }
                    replays.kick(now_mono);
                    publish_online_status(context, session, clock, cycle, now_mono);
                }
                Inbound::Disconnected => {
                    // The session is gone. Return so the caller reconnects; the
                    // pump is untouched and buffered work is still buffered.
                    log::warn!("mqtt session dropped");
                    return SessionEnd::Dropped;
                }
                Inbound::Message { topic, payload } => {
                    if let Some(topic) = topic {
                        context.wake.activity(now_mono);
                        dispatch(
                            context,
                            session,
                            clock,
                            cycle,
                            &topic,
                            &payload,
                            now_mono,
                            &mut replays,
                            driver,
                            &mut || watchdog.feed(),
                        );
                    }
                }
                // Logged and otherwise ignored. A broker PUBACK is not
                // delivery: only `command.result.ack` retires a result and only
                // `event.ack` retires history.
                Inbound::PublishAcknowledged(id) => {
                    log::debug!("broker acknowledged publish {id} (not delivery)");
                    context.wake.acknowledged(id, now_mono);
                    if let Some(journal) = context.journal.as_mut() {
                        if let Err(error) = journal.acknowledged(id) {
                            log::warn!("telemetry journal retirement failed: {error:?}");
                        }
                    }
                }
            }
        }

        let interval_ms = u64::from(config::telemetry_interval_seconds(context.state)) * 1000;
        let budget = config::awake_budget_seconds(context.state);
        let battery = cycle.mode() == PowerMode::Battery;
        let online = connected && clock.hub_online(now_mono);
        let due = now_mono >= ring.next_due(interval_ms);
        // The status on wake already asks for a reply. Never resample a
        // sleeping Node on every tick while that reply is outstanding.
        let wake_reading = battery && context.wake.needs_reading();
        if connected && clock.request_status(now_mono, due && !wake_reading) {
            publish_online_status(context, session, clock, cycle, now_mono);
        }
        // MQTT may keep retrying here indefinitely, or stay up with no Hub.
        // Neither case may starve the same local evaluator used without Wi-Fi.
        if due
            && clock.hub_timed_out(now_mono)
            && driver.due(now_mono, interval_ms)
            && !updating(context)
        {
            isolated_cycle(context, clock, cycle, ring, driver, now_mono);
        } else if (due && !battery)
            || (battery && connected && clock.can_send_telemetry(now_mono) && (due || wake_reading))
        {
            sample_telemetry(context, ring, battery, now_mono);
        }
        if !connected {
            if cycle.reach_hub_left_ms(now_mono, budget) == Some(0) {
                log::warn!("no broker session in this wake's time");
                return SessionEnd::Dropped;
            }
            FreeRtos::delay_ms(TICK_MS);
            continue;
        }

        republish_due_results(context, session, clock, now_mono);
        if !context.state.buffer.is_empty() && replays.due(now_mono) {
            replays.sent(now_mono);
            replay_history(context, session, clock, now_mono);
        }

        if clock.can_send_telemetry(now_mono)
            && !ring.is_empty()
            && !publish_telemetry(context, session, clock, ring, now_mono)
        {
            return SessionEnd::Dropped;
        }

        // Live samples and safety results go first. Pace flash replay by
        // PUBACK, using this boot for the envelope and the original batch id.
        if let Some(journal) = context.journal.take() {
            let result = journal.replay(clock, now_mono, |batch| {
                let envelope =
                    envelope_for(context, clock, MessageKind::TelemetryBatch, now_mono, batch);
                let topic = Topic::Telemetry(context.node_id.clone());
                publish_with_id(session.client(), &topic, &envelope)
            });
            context.journal = Some(journal);
            if let Err(error) = result {
                log::warn!("telemetry journal replay failed: {error:?}");
            }
        }

        // Battery mode: announce and sleep once the reading is delivered and
        // the Hub has had its say, or when the budget is spent without that.
        // The hold is what makes an active watering cycle immune to this.
        if battery && !cycle.must_stay_awake(now_mono) && !updating(context) {
            let owes_hub =
                !context.state.pending_results.is_empty() || !context.state.buffer.is_empty();
            let finished = context.wake.finished(now_mono, online, owes_hub);
            let spent = cycle.idle_budget_spent(now_mono, budget)
                && cycle.reach_hub_left_ms(now_mono, budget) == Some(0);
            if (finished || spent) && announce_sleep(context, session, clock, cycle, now_mono) {
                return SessionEnd::Sleep;
            }
            let now = monotonic_ms();
            if cycle.overstayed(now, budget) && cycle.request_unannounced_sleep(now, budget).is_ok()
            {
                log::warn!("sleep could not be announced; sleeping unannounced");
                return SessionEnd::Sleep;
            }
        }

        FreeRtos::delay_ms(TICK_MS);
    }
}

/// Runs autonomous operation for up to `for_ms` while the Node is isolated
/// (M9-016, ADR-015, SAFETY-013).
///
/// # Why this exists at all
///
/// Without it the loop's answer to a dead router is to sleep and retry, and a
/// Node provisioned with a validated policy does nothing for its plant -
/// which is the whole of what ADR-015 promises. The safety logic was written
/// and host-tested from the start; this is the wiring that lets the image reach
/// it.
///
/// # It samples as well as evaluates
///
/// An isolated Node is still a fully functioning sensor node (protocol §5.12).
/// Readings go to the ring so a reconnection replays them, and the evaluation
/// runs on the batch that was **just read** rather than on whatever the
/// connected path last published - one reading, one decision, no window in
/// which a decision rests on a reading the Node no longer believes.
///
/// # It returns on a deadline rather than on a connection
///
/// The caller owns the backoff. Returning when the budget is spent keeps the
/// retry schedule in `main`, where it is already written, and means nothing
/// here has to reason about how long a Wi-Fi association takes.
pub fn serve_isolated<N: NvsStore, P: Pump, W: Watchdog>(
    context: &mut Context<'_, N, P>,
    clock: &HubClock,
    cycle: &mut WakeCycle,
    ring: &mut TelemetryRing,
    driver: &mut IsolationDriver,
    watchdog: &mut W,
    for_ms: u64,
) {
    let started = monotonic_ms();
    let interval_ms = u64::from(config::telemetry_interval_seconds(context.state)) * 1000;

    loop {
        watchdog.feed();
        let now_mono = monotonic_ms();
        context
            .daily_clock
            .tick(context.state, context.nvs, now_mono);
        // A lease ends whether or not the Hub is reachable.
        context.lights.tick(now_mono);
        camera_offline(context, clock, now_mono);
        refresh_display(context, false, clock.is_synced(now_mono), now_mono);
        indicate(context, clock, false, now_mono);
        if now_mono.saturating_sub(started) >= for_ms {
            return;
        }
        // The cadence belongs to the ring, not to this call: a full-jitter
        // backoff re-enters here every second or two while the radio flaps, and
        // a deadline local to one call would evaluate on every one of them.
        // An update on trial without the Hub returns after its time limit.
        ota_tick(context, clock, false, now_mono);
        // No offline watering while an update runs (ADR-026 §5).
        if now_mono >= ring.next_due(interval_ms)
            && driver.due(now_mono, interval_ms)
            && !updating(context)
        {
            isolated_cycle(context, clock, cycle, ring, driver, now_mono);
        }
        FreeRtos::delay_ms(TICK_MS);
    }
}

/// One isolated sample-and-decide cycle.
fn isolated_cycle<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    clock: &HubClock,
    cycle: &mut WakeCycle,
    ring: &mut TelemetryRing,
    driver: &mut IsolationDriver,
    now_mono: u64,
) {
    // The reading first, and it is buffered whatever the decision turns out to
    // be: the evidence an operator needs to understand an autonomous dose is
    // the same evidence the decision was made on.
    let batch = read_batch(context, now_mono);
    // A checkpoint goes through the journal instead of the RAM send queue.
    // Both paths advance the same cadence and evaluate the same fresh batch.
    let saved = match (&mut context.journal, &batch) {
        (Some(journal), Some(reading)) if cycle.mode() != PowerMode::Battery => journal
            .checkpoint(clock, now_mono, reading)
            .unwrap_or_else(|error| {
                log::warn!("telemetry checkpoint failed ({error:?}); keeping RAM sample");
                false
            }),
        _ => false,
    };
    ring.sampled(if saved { None } else { batch.clone() }, now_mono);

    let Some(plant_id) = plant_to_evaluate(context.state).map(ToOwned::to_owned) else {
        // SAFETY-013. No activated policy is not permission; it is the
        // documented behaviour of an unprovisioned Node, which is a data
        // logger. Nothing is buffered here because there is no policy to name
        // and the connected path already reports the absence in `node.status`.
        return;
    };
    let Some(policy) = rhizo_node_app::policy::active_for_plant(context.state, &plant_id).cloned()
    else {
        return;
    };

    let mut inputs = seam_inputs(
        &policy,
        batch.as_ref().unwrap_or(&TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: Vec::new(),
        }),
        pump_ml_per_second(context.state),
        Some(!context.pump.is_faulted() && pump_armed()),
    );

    let at = ClockAt::capture(clock, now_mono);
    let node_time_ms = rhizo_node_app::ports::Clock::now_ms(&at).map(UtcMillis);
    let (rain_defer, rain_changed) = context.env.rain_defers_offline(
        &mut context.state.rain_hold_since_ms,
        now_mono,
        node_time_ms.map(|t| t.0),
    );
    inputs.rain_defer = rain_defer;
    if rain_changed && context.nvs.store(context.state).is_err() {
        // Not stored: a reboot could restart the limit, so do not postpone.
        inputs.rain_defer = false;
        log::warn!("rain postponement not stored; offline watering is not postponed");
    }

    // The hold keeps a battery Node awake across its own dose, exactly as the
    // commanded path does, and releases on drop so no error path below can
    // leave it awake for ever - or let it sleep mid-dose.
    let hold = cycle.acquire_hold();
    let outcome = driver.step(
        context.state,
        context.nvs,
        context.pump,
        &plant_id,
        &inputs,
        now_mono,
        node_time_ms,
        // `EspRng` is a zero-sized handle on the hardware generator, so each
        // closure takes its own rather than contending for one borrow.
        || CommandId::from_uuid(identity::mint_message_id(node_time_ms, &mut EspRng).as_uuid()),
        || EventId::from_uuid(identity::mint_message_id(node_time_ms, &mut EspRng).as_uuid()),
    );
    drop(hold);
    cycle.sync_holds();
    log::info!("isolated evaluation for {plant_id}: {outcome:?}");

    // Persisted when the evaluation produced something durable to remember - a
    // dose, a buffered refusal, a fault - and not for a plain `Waiting`, which
    // only advances counters. A Node sitting idle through a week-long outage
    // would otherwise write NVS once per sampling interval for nothing, and
    // this part has a flash-endurance limit.
    //
    // What that loses on a reboot is accumulated confirmation time, and losing
    // it is the *conservative* direction: SAFETY-015 already says a reboot
    // credits zero, so the plant waits longer rather than being watered sooner.
    // `evaluate_and_act` performs its own commit before actuating, so an
    // in-flight dose is durable whatever this decides.
    if outcome != AutonomousOutcome::Waiting {
        if let Err(error) = context.nvs.store(context.state) {
            log::error!("could not persist the offline runtime state: {error}");
        }
    }
}

/// Routes one inbound message to the application logic that owns it.
#[allow(
    clippy::too_many_arguments,
    reason = "each argument is a distinct piece of loop state the handlers mutate"
)]
fn dispatch<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &mut HubClock,
    cycle: &mut WakeCycle,
    topic: &Topic,
    payload: &[u8],
    now_mono: u64,
    replays: &mut rhizo_node_app::buffer::ReplayPacer,
    driver: &mut IsolationDriver,
    feed: &mut dyn FnMut(),
) {
    match topic {
        Topic::CommandManage(_) => manage(context, session, clock, cycle, payload, now_mono, feed),
        Topic::Time(_) => {
            if let Ok(envelope) = Envelope::<HubTime>::from_json(payload) {
                if envelope.node_id != context.node_id || envelope.kind != MessageKind::HubTime {
                    return;
                }
                let was_synced = clock.is_synced(now_mono);
                if clock.apply(envelope.data.hub_time_ms, now_mono) {
                    driver.on_hub_control();
                    log::info!(
                        "clock synchronised from the Hub; main stack never used: {} bytes",
                        stack_never_used_bytes()
                    );
                    // Hub responds to status with time; announce only the
                    // transition to synchronised to avoid a feedback loop.
                    if !was_synced {
                        publish_online_status(context, session, clock, cycle, now_mono);
                    }
                }
                // An ignored `hub.time` updates nothing at all - not the
                // clock, not the last applied value, and not the validity
                // window. The shared `TimeSyncState` is what guarantees that.
            }
        }
        Topic::Config(_) => {
            if let Ok(envelope) = Envelope::<NodeConfig>::from_json(payload) {
                // Monitoring-only peripherals too (PRD 132): checked like
                // `provision`, persisted with the version, built at the restart.
                // Checked against this board's own resource table, and never
                // while a dose is recorded as in flight (M13-057).
                let dose_open = context.state.in_flight_dose.is_some();
                #[cfg(not(feature = "bench-virtual-actuator"))]
                let had_config = context.state.config_version.is_some();
                let (outcome, rebuild) = config::apply_with_peripherals(
                    context.state,
                    &envelope.data,
                    Some(&crate::board::RESOURCES),
                    dose_open,
                );
                // The refusal goes into the next status with its reason; an
                // applied configuration clears it (mqtt-v1 §5.7).
                if let Ok(mut last) = CONFIG_REJECTED.lock() {
                    match outcome.rejection(envelope.data.config_version) {
                        Some(r) => *last = Some(r),
                        None if matches!(outcome, config::ConfigOutcome::Applied { .. }) => {
                            *last = None
                        }
                        None => {}
                    }
                }
                #[cfg(not(feature = "bench-virtual-actuator"))]
                if matches!(outcome, config::ConfigOutcome::Applied { .. }) {
                    crate::hal::pump::ARMING.applied_after(&envelope.data, had_config);
                }
                log::info!("config: {outcome:?}; pump armed: {}", pump_armed());
                if cycle.set_mode(config::power_mode(context.state), now_mono) {
                    log::info!("power mode is now {:?}", cycle.mode());
                    context.wake.restart(now_mono);
                }
                if outcome.must_store(context.state) {
                    let _ = context.nvs.store(context.state);
                }
                publish_online_status(context, session, clock, cycle, now_mono);
                if rebuild {
                    // Buses and sensors are built once at boot. The pump goes
                    // off first; the status after the restart carries the new
                    // manifest and the applied version, which the Hub takes as
                    // the confirmation. Nothing here can enable a pump or light.
                    context.pump.off();
                    context.lights.all_off();
                    log::info!("peripherals changed; restarting to apply them");
                    esp_idf_hal::delay::FreeRtos::delay_ms(500);
                    // SAFETY: after the durable store, with the pump off.
                    unsafe {
                        esp_idf_sys::esp_restart();
                    }
                }
            }
        }
        Topic::Policy(_) => {
            if let Ok(envelope) = Envelope::<OfflinePolicySet>::from_json(payload) {
                let outcome = policy::apply(context.state, &envelope.data, UpdateStep::Complete);
                log::info!("policy: {outcome:?}");
                if outcome.must_store(context.state) {
                    let _ = context.nvs.store(context.state);
                }
                publish_online_status(context, session, clock, cycle, now_mono);
            }
        }
        Topic::CommandWater(_) => {
            if let Ok(envelope) = Envelope::<WaterCommand>::from_json(payload) {
                run_water(context, session, clock, cycle, &envelope.data, now_mono);
            }
        }
        Topic::CommandResultAck(_) => {
            if let Ok(envelope) = Envelope::<CommandResultAck>::from_json(payload) {
                #[cfg(feature = "bench-virtual-actuator")]
                log::warn!("VIRTUAL_ACK command_id={}", envelope.data.command_id);
                let cleared = rhizo_node_app::command::acknowledge_result(
                    context.state,
                    envelope.data.command_id,
                );
                if cleared {
                    log::info!("pending-result ledger recovered; actuation permitted again");
                }
                let _ = context.nvs.store(context.state);
            }
        }
        Topic::EventsAck(_) => {
            if let Ok(envelope) = Envelope::<EventAck>::from_json(payload) {
                let outcome = context.state.buffer.acknowledge(
                    envelope.data.boot_id,
                    context.identity.boot_id,
                    envelope.data.through_node_seq,
                );
                log::info!("event.ack: {outcome:?}");
                let _ = context.nvs.store(context.state);
                // Progress with more to send: send the rest now.
                if matches!(outcome, rhizo_node_app::buffer::AckOutcome::Applied { .. })
                    && !context.state.buffer.is_empty()
                {
                    replays.kick(now_mono);
                }
            }
        }
        // `tare` and `calibrate` are subscribed to so the subscription set is
        // the normative eight, and are answered in M11 when there is a scale
        // and a calibrated pump to answer for. Receiving and not executing is
        // the conservative behaviour: an unimplemented command is not an
        // executed one.
        // A calibration is a fixed-duration dose through the same gate.
        Topic::CommandCalibrate(_) => {
            if let Ok(envelope) = Envelope::<CalibrateCommand>::from_json(payload) {
                let rate = pump_ml_per_second(context.state);
                match rhizo_node_app::command::calibration_dose(&envelope.data, rate) {
                    Ok(dose) => run_water(context, session, clock, cycle, &dose, now_mono),
                    Err(reason) => {
                        let result = rhizo_node_app::command::result_for(
                            envelope.data.command_id,
                            0.0,
                            context.state.daily_usage.delivered_ml(),
                            rhizo_mqtt_contract::payload::CommandOrigin::HubCommand,
                            rhizo_node_app::command::ResultOutcome::Rejected(reason),
                        );
                        log::info!("calibrate: rejected {reason:?}");
                        publish_result(context, session, clock, &result, now_mono);
                    }
                }
            }
        }
        // There is no scale on these boards. Receiving and not executing is
        // the conservative behaviour: an unimplemented command is not an
        // executed one.
        Topic::CommandTare(_) => {
            log::info!("received {topic:?}; no scale fitted");
        }
        // Lights are not irrigation: no gate, no pump, no ledger.
        Topic::CommandLight(_) if updating(context) => {
            log::info!("light command ignored: a firmware update runs");
        }
        Topic::CommandLight(_) => {
            if let Ok(envelope) = Envelope::<LightCommand>::from_json(payload) {
                let at = ClockAt::capture(clock, now_mono);
                let wall = rhizo_node_app::ports::Clock::now_ms(&at).map(UtcMillis);
                match context.lights.handle(&envelope.data, wall, now_mono) {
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
        // Cameras (PRD 200): handed to the camera thread, never handled here.
        Topic::CameraConfig(_) | Topic::CommandCamera(_) | Topic::CameraGrant(_) => {
            #[cfg(feature = "spi-camera")]
            if let Some(link) = context.camera {
                use rhizo_mqtt_contract::payload::{CameraCommand, CameraConfig, CameraGrant};
                let message = match topic {
                    Topic::CameraConfig(_) => Envelope::<CameraConfig>::from_json(payload)
                        .ok()
                        .map(|e| crate::camera::In::Config(e.data)),
                    Topic::CommandCamera(_) => Envelope::<CameraCommand>::from_json(payload)
                        .ok()
                        .map(|e| crate::camera::In::Command(e.data)),
                    _ => Envelope::<CameraGrant>::from_json(payload)
                        .ok()
                        .map(|e| crate::camera::In::Grant(e.data)),
                };
                if let Some(m) = message {
                    link.send(m);
                }
            }
        }
        // Never subscribed to: the Node publishes all of these. Since the
        // subscriptions became exact topics the broker cannot deliver one here
        // at all, and refusing again costs nothing.
        Topic::Telemetry(_)
        | Topic::Actuator(_)
        | Topic::Events(_)
        | Topic::Status(_)
        | Topic::CameraCaptured(_)
        | Topic::Diagnostics(_)
        | Topic::CommandResult(_) => {}
    }
}

/// Handles one water dose end to end: the gate, the pump and the result.
///
/// The one place a dose is executed from a command. `command.water` and
/// `command.calibrate` both arrive here, so calibration passes the same gate,
/// limits, ledger and result path as any dose (M11-004).
fn run_water<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &mut HubClock,
    cycle: &mut WakeCycle,
    command: &WaterCommand,
    now_mono: u64,
) {
    // The hold is acquired before actuation and released when the
    // guard drops, so no error path can leave a battery Node
    // awake for ever - or asleep mid-dose.
    if updating(context) {
        let handled = rhizo_node_app::command::refuse_water(
            context.state,
            context.nvs,
            command,
            rhizo_mqtt_contract::payload::RejectReason::Updating,
        );
        log::info!("water: refused, a firmware update runs");
        publish_result(context, session, clock, &handled.result, now_mono);
        return;
    }
    let hold = cycle.acquire_hold();
    let mut inputs = gate_inputs(context, clock, now_mono);
    // Keep deduplication and the full gate, with a veto during isolation.
    inputs.pump_enabled &= clock.hub_online(now_mono);
    let started_mono = monotonic_ms();
    #[cfg(feature = "bench-virtual-actuator")]
    log::warn!(
        "VIRTUAL_DELIVERY generation={} command_id={}",
        context.state.boot_generation,
        command.command_id
    );
    // Watering first: the camera takes no picture while this runs.
    #[cfg(feature = "spi-camera")]
    if let Some(link) = context.camera {
        link.dose(true);
    }
    // The LED's own thread shows the dose; nothing here waits for it.
    crate::hal::status_led::dose(true);
    let handled = handle_water(context.state, context.nvs, context.pump, command, &inputs);
    crate::hal::status_led::dose(false);
    #[cfg(feature = "spi-camera")]
    if let Some(link) = context.camera {
        link.dose(false);
    }
    #[cfg(feature = "bench-virtual-actuator")]
    {
        log::warn!(
            "VIRTUAL_HANDLED command_id={} actuated={} unledgered={}",
            command.command_id,
            handled.actuated,
            handled.unledgered
        );
        crate::bench::snapshot("handled", context.state);
    }
    log::info!(
        "water: {:?} {:?} ran={} took_ms={}",
        handled.result.status,
        handled.result.reason,
        handled.actuated,
        monotonic_ms().saturating_sub(started_mono)
    );
    if handled.saturation_raised {
        log::error!(
            "pending-result ledger saturated: actuation refused until the Hub \
                     acknowledges results ({} ml unaccounted)",
            context.state.pending_results.unacknowledged_ml()
        );
    }
    publish_result(context, session, clock, &handled.result, now_mono);
    drop(hold);
    cycle.sync_holds();
}

/// Applies the guaranteed awake time (M14-016). No ESP32 board profile measures
/// its battery yet, so a low one cannot end it early; the owner can, by cable.
pub fn keep_awake<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
    cycle: &mut WakeCycle,
    now_mono: u64,
) {
    let owed = rhizo_node_app::hub_limits::awake_owed_ms(
        context.state,
        cycle.wake_reason(),
        now_mono,
        None,
    );
    cycle.keep_awake(now_mono, owed);
}

/// The gate inputs, read once so every check in one pass sees the same instant.
/// The one snapshot the status LED gets (hal::status_led), on every pass.
fn indicate<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
    clock: &HubClock,
    connected: bool,
    now_mono: u64,
) {
    let inputs = gate_inputs(context, clock, now_mono);
    crate::hal::status_led::health(rhizo_node_app::indicator::Health {
        connected,
        recoverable: context.wake.report().failed_streak >= 2,
        critical: inputs.pump_faulted
            || inputs.leak == rhizo_mqtt_contract::safety::LeakState::Detected,
        pump_active: false,
    });
}

fn gate_inputs<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
    clock: &HubClock,
    now_mono: u64,
) -> GateInputs {
    let config = context.state.config;
    #[cfg(not(feature = "bench-virtual-actuator"))]
    let contacts = (context.contacts)();
    let at = ClockAt::capture(clock, now_mono);
    let now_ms = rhizo_node_app::ports::Clock::now_ms(&at);
    GateInputs {
        clock_synced: now_ms.is_some(),
        now_ms: UtcMillis(now_ms.unwrap_or(0)),
        // Unfitted inputs stay unknown, and the shared gate refuses unknown: a
        // Node with no leak detector or tank switch cannot water.
        #[cfg(not(feature = "bench-virtual-actuator"))]
        leak: context.state.provisioning.water_inputs.leak(contacts),
        #[cfg(not(feature = "bench-virtual-actuator"))]
        tank_percent: context
            .state
            .provisioning
            .water_inputs
            .tank_percent(contacts),
        #[cfg(feature = "bench-virtual-actuator")]
        leak: LeakState::Clear,
        #[cfg(feature = "bench-virtual-actuator")]
        tank_percent: Some(75.0),
        tank_min_percent: config.map_or(15.0, |c| c.tank.min_percent),
        // Disabled for the whole of an update (ADR-026 §5).
        pump_enabled: config.is_some_and(|c| c.pump.enabled) && pump_armed() && !updating(context),
        pump_faulted: context.pump.is_faulted(),
        pump_ml_per_second: pump_ml_per_second(context.state),
    }
}

/// The usable pump rate. The virtual bench has no pump whose range could be set.
fn pump_ml_per_second(state: &rhizo_node_app::persist::PersistedState) -> f32 {
    #[cfg(not(feature = "bench-virtual-actuator"))]
    return config::pump_ml_per_second(state);
    #[cfg(feature = "bench-virtual-actuator")]
    state.config.map_or(0.0, |c| c.pump.ml_per_second)
}

/// Whether an operator has enabled the pump since this boot.
fn pump_armed() -> bool {
    #[cfg(not(feature = "bench-virtual-actuator"))]
    return crate::hal::pump::ARMING.is_armed();
    #[cfg(feature = "bench-virtual-actuator")]
    true
}

/// Publishes on a topic with the retention and QoS the topic requires.
fn publish<T: serde::Serialize>(
    client: &mut EspMqttClient<'static>,
    topic: &Topic,
    envelope: &Envelope<T>,
) {
    let _ = publish_with_id(client, topic, envelope);
}

/// Returns the actual broker packet ID, or refuses the handshake on failure.
fn publish_with_id<T: serde::Serialize>(
    client: &mut EspMqttClient<'static>,
    topic: &Topic,
    envelope: &Envelope<T>,
) -> Option<u32> {
    let Ok(payload) = envelope.to_json() else {
        log::error!("failed to encode a {:?} payload", envelope.kind);
        return None;
    };
    match client.publish(
        &topic.as_string(),
        QOS,
        retain_for(topic),
        payload.as_bytes(),
    ) {
        Ok(id) => Some(id),
        Err(error) => {
            log::warn!("publish to {topic:?} failed: {error}");
            None
        }
    }
}

/// Wraps a payload in the envelope every message carries.
fn envelope_for<T, N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    clock: &HubClock,
    kind: MessageKind,
    now_mono: u64,
    data: T,
) -> Envelope<T> {
    let now_ms = clock.now_ms_at(now_mono).map(UtcMillis);
    // v7 when synchronised, v4 when not: a v7 identifier embeds a timestamp,
    // and minting one from an unsynchronised clock would put a fabricated
    // instant into an id the Hub sorts by.
    let message_id = identity::mint_message_id(now_ms, &mut context.rng);
    Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind,
        message_id,
        node_id: context.node_id.clone(),
        boot_id: Some(context.identity.boot_id),
        sequence: Some(now_mono),
        node_time_ms: now_ms,
        clock_synced: Some(now_ms.is_some()),
        data,
    }
}

/// The newest refused configuration and why. Not persisted: a restart
/// reports none, as the protocol allows.
static CONFIG_REJECTED: std::sync::Mutex<Option<rhizo_mqtt_contract::payload::ConfigRejection>> =
    std::sync::Mutex::new(None);

/// The retained `node.status`.
fn status_for<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
    clock: &HubClock,
    cycle: &WakeCycle,
    now_mono: u64,
    value: NodeStatusValue,
    reason: Option<String>,
) -> NodeStatus {
    let mut actuators = context
        .state
        .provisioning
        .water_inputs
        .actuators(!context.pump.is_faulted());
    actuators.extend(context.lights.actuators());
    NodeStatus {
        boot_generation: context.identity.boot_generation,
        status: value,
        reason,
        firmware_version: Some(if cfg!(feature = "bench-virtual-actuator") {
            format!(
                "{}-VIRTUAL-ACTUATOR-BENCH",
                rhizo_node_app::FIRMWARE_VERSION
            )
        } else if cfg!(feature = "bench-sensors") {
            format!("{}-bench", rhizo_node_app::FIRMWARE_VERSION)
        } else {
            rhizo_node_app::FIRMWARE_VERSION.to_owned()
        }),
        protocol_version: Some(rhizo_mqtt_contract::PROTOCOL_VERSION),
        applied_config_version: context.state.config_version,
        uptime_ms: Some(now_mono),
        free_heap_bytes: Some(free_heap_bytes()),
        rssi_dbm: crate::net::wifi::rssi_dbm(),
        applied_policy_versions: policy::applied_versions(context.state),
        connectivity: None,
        power: Some(Box::new(PowerStatus {
            mode: cycle.mode(),
            wake_interval_seconds: (cycle.mode() == PowerMode::Battery)
                .then(|| config::wake_interval_seconds(context.state)),
            expected_wake_ms: None,
            wake_reason: Some(cycle.wake_reason()),
            battery_mv: None,
            awake_ms: Some(cycle.awake_ms(now_mono)),
            cycle: (cycle.mode() == PowerMode::Battery).then(|| context.wake.report()),
        })),
        capabilities: rhizo_mqtt_contract::payload::NodeCapabilities {
            sensors: {
                let mut sensors = context.soil.capabilities();
                sensors.extend(context.state.provisioning.water_inputs.sensors());
                sensors.extend(rhizo_node_app::inputs::tank_high_sensor(
                    context.state.provisioning.peripherals.tank_high,
                ));
                sensors.extend(context.env.capabilities());
                sensors.extend(context.lights.sensors());
                sensors
            },
            displays: context.display.capabilities(),
            actuators: actuators.clone(),
            cameras: camera_snapshot(context)
                .map(|(c, _)| vec![c])
                .unwrap_or_default(),
        },
        limits: Some(rhizo_node_app::reported_limits()),
        hardware: Some(rhizo_node_app::hardware_info(
            crate::board::PROFILE,
            CHIP,
            chip_revision(),
            [flash_bytes(), Some(heap_bytes())],
            Some(context.state),
        )),
        firmware: Some(Box::new({
            let mut info = firmware_info();
            if let Some(ota) = context.ota.as_ref() {
                ota.fill(&mut info);
            }
            info
        })),
        commands: Some({
            let mut commands = rhizo_node_app::accepted_commands(&actuators);
            commands.push(rhizo_mqtt_contract::payload::PERIPHERALS_FEATURE.to_owned());
            commands.push(rhizo_mqtt_contract::payload::HARDWARE_FEATURE.to_owned());
            commands.push(rhizo_mqtt_contract::payload::GAUGE_FEATURE.to_owned());
            if context.ota.is_some() {
                commands.push("manage".to_owned());
            }
            if crate::hal::status_led::running() {
                commands.push("identify".to_owned());
            }
            if camera_snapshot(context).is_some() {
                commands.push("camera".to_owned());
            }
            commands
        }),
        water_usage: rhizo_node_app::water_usage(context.state, &actuators),
        pump_blocks: rhizo_node_app::pump_blocks(
            context.state,
            &gate_inputs(context, clock, now_mono),
            &actuators,
        ),
        memory: Some(rhizo_mqtt_contract::payload::MemoryInfo {
            // SAFETY: reads an allocator counter; no preconditions.
            min_free_heap_bytes: Some(unsafe { esp_idf_sys::esp_get_minimum_free_heap_size() }),
            min_free_stack_bytes: Some(stack_never_used_bytes()),
        }),
        cameras: camera_snapshot(context).map(|(_, s)| vec![s]),
        update: context
            .ota
            .as_ref()
            .and_then(crate::ota::Ota::report)
            .map(Box::new),
        config_rejected: CONFIG_REJECTED.lock().ok().and_then(|r| r.clone()),
    }
}

fn publish_online_status<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    cycle: &WakeCycle,
    now_mono: u64,
) {
    let status = status_for(
        context,
        clock,
        cycle,
        now_mono,
        NodeStatusValue::Online,
        None,
    );
    let envelope = envelope_for(context, clock, MessageKind::NodeStatus, now_mono, status);
    let topic = Topic::Status(context.node_id.clone());
    publish(session.client(), &topic, &envelope);
}

/// Reads one batch from whatever sensors are fitted.
///
/// The one place the sensor set is assembled, so the connected path and the
/// isolated path can never read *different* sensors - which would make an
/// autonomous decision rest on inputs no published telemetry ever showed.
///
/// The explicit bench-sensors build feeds advisory fake samples through this
/// same path. The default build reports no sensors until physical ones exist.
fn read_batch<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    now_mono: u64,
) -> Option<TelemetryBatch> {
    #[cfg(not(feature = "bench-sensors"))]
    let mut sensors = Sensors {
        soil: None,
        tank: None,
        leak: None,
        scale: None,
        battery: None,
    };
    #[cfg(not(feature = "bench-sensors"))]
    let curve: Option<ChemistryCurve> = None;
    let batch_id = uuid::Uuid::from_u64_pair(now_mono, context.identity.boot_generation);
    #[cfg(not(feature = "bench-sensors"))]
    let (batch, errors) = telemetry::sample(batch_id, &mut sensors, curve);
    #[cfg(feature = "bench-sensors")]
    let (batch, errors) =
        telemetry::bench_sample(batch_id, context.state.config.map_or_default(|c| c.sensors));
    let mut batch = batch;
    // Explicit provisioning takes precedence over the legacy bench feature.
    if context.state.provisioning.soil.kind != "none" {
        batch.samples.retain(|sample| {
            !matches!(
                sample.kind,
                rhizo_mqtt_contract::payload::MeasurementKind::SoilMoisture
                    | rhizo_mqtt_contract::payload::MeasurementKind::SoilTemperature
                    | rhizo_mqtt_contract::payload::MeasurementKind::SoilEc
            )
        });
    }
    context
        .state
        .provisioning
        .water_inputs
        .append((context.contacts)(), &mut batch);
    let soil_errors = context.soil.sample(&mut batch);
    context.wake.sampled(soil_errors.total());
    rhizo_node_app::inputs::append_tank_high(
        context.state.provisioning.peripherals.tank_high,
        (context.contacts)(),
        &mut batch,
    );
    {
        let mut modbus = context.modbus.as_ref().map(|bus| bus.borrow_mut());
        // Reborrowed inside closures so the trait objects' lifetimes can
        // shorten; through `Option` alone they cannot.
        // `as_deref_mut` cannot shorten the object lifetime; this closure can.
        #[allow(clippy::option_as_ref_deref)]
        let i2c = context
            .i2c
            .as_mut()
            .map(|bus| -> &mut dyn rhizo_node_app::ports::I2cBus { &mut **bus });
        let exchange = modbus
            .as_mut()
            .map(|bus| -> &mut rhizo_node_app::sensors::Exchange { &mut ***bus });
        context.env.sample(now_mono, i2c, exchange, &mut batch);
    }
    context.lights.append(&mut batch);
    if soil_errors.total() > 0 {
        log::warn!("soil sensor errors this cycle: {soil_errors:?}");
    }
    if errors.total() > 0 {
        log::warn!("sensor errors this cycle: {errors:?}");
    }
    if batch.validate().is_ok() {
        *context.last_batch = Some(batch.clone());
        Some(batch)
    } else {
        None
    }
}

/// Redraws the status display when it is due. Never fails the loop.
fn refresh_display<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    online: bool,
    clock_synced: bool,
    now_mono: u64,
) {
    use rhizo_node_app::display::{Glance, PumpGlance};
    if !context.display.configured() {
        return;
    }
    let pump = if context.pump.is_faulted() {
        PumpGlance::Faulted
    } else if pump_armed() && context.state.config.is_some_and(|c| c.pump.enabled) {
        PumpGlance::Ready
    } else {
        PumpGlance::Disarmed
    };
    let node_id = context.node_id.to_string();
    let glance = Glance {
        node_id: &node_id,
        online,
        clock_synced,
        pump,
        batch: context.last_batch.as_ref(),
    };
    #[allow(clippy::option_as_ref_deref)]
    let i2c = context
        .i2c
        .as_mut()
        .map(|bus| -> &mut dyn rhizo_node_app::ports::I2cBus { &mut **bus });
    let failures = context.display.failures();
    context.display.tick(i2c, now_mono, &glance);
    if context.display.failures() > failures {
        log::warn!("status display did not respond; retrying later");
    }
}

fn sample_telemetry<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    ring: &mut TelemetryRing,
    retry_soil: bool,
    now_mono: u64,
) {
    let mut batch = read_batch(context, now_mono);
    // A sleeping node has one reading per wake, so one bad exchange right after
    // start-up gets a second try. A continuous one just reads again later.
    if retry_soil && context.wake.report().sensor_errors != Some(0) {
        log::warn!("soil read failed; trying once more in this wake");
        FreeRtos::delay_ms(TICK_MS);
        batch = read_batch(context, now_mono);
    }
    if batch.is_none() && ring.is_empty() {
        context.wake.published(&[None], now_mono);
    }
    ring.sampled(batch, now_mono);
}

fn publish_telemetry<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    ring: &mut TelemetryRing,
    now_mono: u64,
) -> bool {
    let mut packets = Vec::new();
    while let Some(batch) = ring.oldest(now_mono) {
        let envelope = envelope_for(context, clock, MessageKind::TelemetryBatch, now_mono, batch);
        let topic = Topic::Telemetry(context.node_id.clone());
        let Some(id) = publish_with_id(session.client(), &topic, &envelope) else {
            return false;
        };
        packets.push(Some(id));
        ring.queued();
    }
    context.wake.published(&packets, monotonic_ms());
    true
}

fn publish_result<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    result: &CommandResult,
    now_mono: u64,
) {
    let envelope = envelope_for(
        context,
        clock,
        MessageKind::CommandResult,
        now_mono,
        result.clone(),
    );
    #[cfg(feature = "bench-virtual-actuator")]
    log::warn!(
        "VIRTUAL_RESULT command_id={} monotonic_ms={now_mono}",
        result.command_id
    );
    let topic = Topic::CommandResult(context.node_id.clone());
    publish(session.client(), &topic, &envelope);
    context
        .state
        .pending_results
        .mark_published(result.command_id, now_mono);
    let _ = context.nvs.store(context.state);
}

/// Republishes every unacknowledged result whose retry interval has elapsed.
///
/// On a timer, not only on reconnect: the failure this covers is a Hub that
/// crashes and restarts while the Node's socket never drops (protocol §5.14).
fn republish_due_results<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    now_mono: u64,
) {
    let due: Vec<CommandResult> = context
        .state
        .pending_results
        .due(now_mono)
        .into_iter()
        .cloned()
        .collect();
    for result in due {
        publish_result(context, session, clock, &result, now_mono);
    }
}

/// Replays buffered history, sealing any pending gap first.
fn replay_history<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    now_mono: u64,
) {
    if context.state.buffer.is_empty() {
        return;
    }
    // Sealed immediately before the replay is built, which is what fixes its
    // range and gives it a sequence above anything the Hub can have
    // acknowledged.
    context.state.buffer.seal_gap();
    for batch in context
        .state
        .buffer
        .replay_batches(rhizo_node_app::buffer::REPLAY_BATCH)
    {
        let envelope = envelope_for(context, clock, MessageKind::NodeEvents, now_mono, batch);
        let topic = Topic::Events(context.node_id.clone());
        publish(session.client(), &topic, &envelope);
    }
    let _ = context.nvs.store(context.state);
}

/// Announces sleep, waits for its acknowledgement, and authorises it.
///
/// Returns whether the Node may now sleep. The refusals are the whole of "the
/// Node does not sleep with a pump running or a result unreported".
fn announce_sleep<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    cycle: &mut WakeCycle,
    now_mono: u64,
) -> bool {
    crate::hal::status_led::event(rhizo_node_app::indicator::Event::EnteringSleep);
    let status = status_for(
        context,
        clock,
        cycle,
        now_mono,
        NodeStatusValue::Offline,
        Some("sleeping".to_owned()),
    );
    // A sleep announcement that would not open a wake window is not an
    // announcement - the Hub would read it as an unexplained absence. Better
    // to stay awake than to disappear unannounced.
    if status.announced_sleep_interval_seconds().is_none() {
        log::warn!("sleep announcement would not open a wake window; staying awake");
        return false;
    }
    let envelope = envelope_for(context, clock, MessageKind::NodeStatus, now_mono, status);
    let topic = Topic::Status(context.node_id.clone());
    let Some(packet_id) = publish_with_id(session.client(), &topic, &envelope) else {
        return false;
    };
    log::info!("sleep announcement published packet_id={packet_id}");

    // F-090-52: the PUBACK is observed before sleep is entered. The broker's
    // acknowledgement is enough *here* - unlike a `command.result`, a sleep
    // announcement is a retained message the broker will serve to the Hub
    // whenever it asks, so the broker having it is the guarantee that matters.
    let deadline = monotonic_ms().saturating_add(5_000);
    let mut acknowledged = false;
    while monotonic_ms() < deadline {
        let batch = crate::net::sleep_ack::classify(packet_id, session.drain());
        if !batch.pending.is_empty() {
            // Dispatch commands, result/event ACKs, time/config and connection
            // changes normally before considering another sleep announcement.
            session.defer(batch.pending);
            log::info!("sleep postponed: inbound work pending");
            return false;
        }
        if batch.acknowledged {
            acknowledged = true;
            break;
        }
        FreeRtos::delay_ms(50);
    }
    if !acknowledged {
        log::warn!("sleep refused: no PUBACK for packet_id={packet_id}");
        return false;
    }
    log::info!("sleep announcement PUBACK packet_id={packet_id}");
    cycle.announcement_acknowledged();

    // Persist before sleeping: RTC memory does not survive a power cut, and the
    // budget floor must.
    context
        .daily_clock
        .tick(context.state, context.nvs, monotonic_ms());
    if let Err(error) = context.nvs.store(context.state) {
        log::error!("sleep refused: accounting could not be persisted: {error}");
        return false;
    }

    match cycle.request_sleep() {
        Ok(()) => true,
        Err(refused) => {
            log::info!("sleep refused: {refused:?}");
            false
        }
    }
}

/// Puts the outputs in their sleeping state and enters deep sleep.
///
/// Called with the MQTT session already closed, so the broker saw a clean
/// disconnect and publishes no Last Will over the announcement. Returns only if
/// the wake machine did not authorise sleep or the state could not be saved.
pub fn sleep<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    cycle: &mut WakeCycle,
    stop_radio: impl FnOnce(),
) {
    let action = cycle.step(monotonic_ms(), 0);
    if action != rhizo_node_app::power::WakeAction::Sleep {
        return;
    }
    context
        .daily_clock
        .tick(context.state, context.nvs, monotonic_ms());
    if let Err(error) = context.nvs.store(context.state) {
        log::error!("sleep refused: accounting could not be persisted: {error}");
        return;
    }
    context.lights.all_off();
    context.pump.park();
    crate::hal::status_led::sleeping();
    stop_radio();
    let report = context.wake.report();
    log::info!(
        "WAKE_END count={} awake_ms={} failure={:?} {report:?}",
        report.wake_count,
        cycle.awake_ms(monotonic_ms()),
        context.wake.failure(),
    );
    crate::hal::rtc_store::write_wake_log(&context.wake.log_at_sleep());
    let _ = crate::hal::sleep::enter(
        action,
        config::wake_interval_seconds(context.state),
        context.identity.boot_generation,
        context.state.offline_runtime.cooldown_remaining_ms,
    );
}

/// The part of the calling task's stack that has never been used. A stack that
/// is too small only shows on the board, as a panic at start.
fn stack_never_used_bytes() -> u32 {
    // SAFETY: a null handle means the calling task; the call only reads.
    unsafe { esp_idf_sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) }
}

/// Free heap, reported in status.
const CHIP: &str = if cfg!(rhizo_mcu = "esp32c6") {
    "esp32c6"
} else {
    "esp32c3"
};

/// The silicon revision, as `major.minor`.
fn chip_revision() -> Option<String> {
    extern "C" {
        /// ESP-IDF `hal/efuse_hal.h`, which has no generated binding.
        fn efuse_hal_chip_revision() -> u32;
    }
    // SAFETY: reads fuses into a number; no preconditions.
    let revision = unsafe { efuse_hal_chip_revision() };
    Some(format!("{}.{}", revision / 100, revision % 100))
}

/// Which slot runs, and whether a second one exists.
fn firmware_info() -> rhizo_mqtt_contract::payload::FirmwareInfo {
    use rhizo_mqtt_contract::payload::{FirmwareInfo, FirmwareSlot, UpdateSupport};
    // SAFETY: `describe` only reads flash; the rest only reads the partition
    // table. A returned partition points into a table that lives for the whole
    // program, and its label is a terminated string.
    let slot = |p: *const esp_idf_sys::esp_partition_t| unsafe {
        let mut description = esp_idf_sys::esp_app_desc_t::default();
        let read = esp_idf_sys::esp_ota_get_partition_description(p, &mut description);
        p.as_ref().map(|p| FirmwareSlot {
            slot: core::ffi::CStr::from_ptr(p.label.as_ptr())
                .to_string_lossy()
                .into_owned(),
            size_bytes: p.size,
            has_image: read == esp_idf_sys::ESP_OK,
        })
    };
    // SAFETY: both calls only read the partition table. A returned partition
    // points into a table that lives for the whole program, and its label is a
    // terminated string.
    let (running, next) = unsafe {
        (
            esp_idf_sys::esp_ota_get_running_partition(),
            esp_idf_sys::esp_ota_get_next_update_partition(core::ptr::null()),
        )
    };
    let spare = !next.is_null() && !core::ptr::eq(next, running);
    let active = slot(running);
    let active_slot = active.as_ref().map(|s| s.slot.clone());
    let mut slots: Vec<FirmwareSlot> = active.into_iter().collect();
    if spare {
        slots.extend(slot(next));
        slots.sort_by(|a, b| a.slot.cmp(&b.slot));
    }
    FirmwareInfo {
        update: if spare {
            UpdateSupport::TwoSlot
        } else {
            UpdateSupport::None
        },
        active_slot,
        slots,
        release: None,
        security_epoch: None,
        git_commit: None,
        built_at: None,
        update_client: None,
        pending_verify: false,
    }
}

/// The size the flash chip itself reports, not the one the image was built for.
fn flash_bytes() -> Option<u32> {
    let mut size = 0;
    // SAFETY: a null chip means the main flash; the call writes one number.
    let result =
        unsafe { esp_idf_sys::esp_flash_get_physical_size(core::ptr::null_mut(), &mut size) };
    (result == esp_idf_sys::ESP_OK).then_some(size)
}

/// Memory the allocator manages. Static data and the radio's share come on top,
/// so this is less than the RAM of the chip.
fn heap_bytes() -> u32 {
    // SAFETY: reads an allocator counter; no preconditions.
    let total = unsafe { esp_idf_sys::heap_caps_get_total_size(esp_idf_sys::MALLOC_CAP_8BIT) };
    u32::try_from(total).unwrap_or(u32::MAX)
}

fn free_heap_bytes() -> u32 {
    // SAFETY: reads an allocator counter; no preconditions.
    unsafe { esp_idf_sys::esp_get_free_heap_size() }
}

/// Assembles the broker settings from provisioned credentials.
#[must_use]
pub fn broker_url(host: &str) -> String {
    if host.contains("://") {
        host.to_owned()
    } else {
        format!("mqtt://{host}:1883")
    }
}

/// Builds the settings the session needs, or `None` when unprovisioned.
#[must_use]
pub fn settings<'a>(
    state: &'a PersistedState,
    url: &'a str,
    node_id: &'a NodeId,
) -> BrokerSettings<'a> {
    BrokerSettings {
        url,
        node_id,
        username: state.provisioning.mqtt_user.as_deref(),
        password: state.provisioning.mqtt_pass.as_deref(),
    }
}

/// The wake cycle this boot runs under, timed from the start of the firmware.
#[must_use]
pub fn wake_cycle(state: &PersistedState, wake_reason: WakeReason) -> WakeCycle {
    WakeCycle::new(config::power_mode(state), wake_reason, 0)
}

/// The camera's manifest entry and status, when one runs.
fn camera_snapshot<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
) -> Option<(
    rhizo_mqtt_contract::payload::CameraCapability,
    rhizo_mqtt_contract::payload::CameraStatus,
)> {
    #[cfg(feature = "spi-camera")]
    return context.camera.and_then(crate::camera::Link::snapshot);
    #[cfg(not(feature = "spi-camera"))]
    {
        let _ = context;
        None
    }
}

/// Lamp state for the camera's pictures.
#[cfg(feature = "spi-camera")]
fn camera_lights<N: NvsStore, P: Pump>(
    context: &Context<'_, N, P>,
) -> Vec<rhizo_mqtt_contract::payload::SensorId> {
    (1..=rhizo_node_app::env::Peripherals::MAX_LIGHTS)
        .filter(|c| context.lights.level(*c).is_some_and(|l| l > 0))
        .filter_map(|c| rhizo_mqtt_contract::payload::SensorId::parse(&format!("light-{c}")).ok())
        .collect()
}

/// Feeds the camera thread the clock, the connection and the lamps, and
/// publishes or persists what it hands back. Never waits.
fn camera_exchange<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    session: &mut Session,
    clock: &HubClock,
    connected: bool,
    now_mono: u64,
) {
    #[cfg(feature = "spi-camera")]
    {
        let Some(link) = context.camera else {
            return;
        };
        let at = ClockAt::capture(clock, now_mono);
        link.clock(rhizo_node_app::ports::Clock::now_ms(&at), connected);
        link.send(crate::camera::In::Light(camera_lights(context), Vec::new()));
        while let Some(out) = link.poll() {
            match out {
                crate::camera::Out::Publish(notice) => {
                    if connected {
                        let topic = Topic::CameraCaptured(context.node_id.clone());
                        let envelope = envelope_for(
                            context,
                            clock,
                            MessageKind::CameraCaptured,
                            now_mono,
                            *notice,
                        );
                        publish(session.client(), &topic, &envelope);
                    }
                }
                crate::camera::Out::Ledger(ledger) => {
                    context.state.camera_ledger = Some(ledger);
                    if context.nvs.store(context.state).is_err() {
                        log::warn!("camera ledger not stored");
                    }
                }
            }
        }
    }
    #[cfg(not(feature = "spi-camera"))]
    let _ = (context, session, clock, connected, now_mono);
}

/// Offline: the camera keeps its clock and persists its ledger; notices wait.
fn camera_offline<N: NvsStore, P: Pump>(
    context: &mut Context<'_, N, P>,
    clock: &HubClock,
    now_mono: u64,
) {
    #[cfg(feature = "spi-camera")]
    {
        let Some(link) = context.camera else {
            return;
        };
        let at = ClockAt::capture(clock, now_mono);
        link.clock(rhizo_node_app::ports::Clock::now_ms(&at), false);
        while let Some(out) = link.poll() {
            if let crate::camera::Out::Ledger(ledger) = out {
                context.state.camera_ledger = Some(ledger);
                let _ = context.nvs.store(context.state);
            }
        }
    }
    #[cfg(not(feature = "spi-camera"))]
    let _ = (context, clock, now_mono);
}
