//! The Node core.
//!
//! A sans-I/O state machine: it consumes connection events, inbound payloads,
//! and elapsed virtual time, and it produces [`Publication`]s. It never touches
//! a socket, a clock, or a file directly.
//!
//! That shape is not decoration. Every protocol and safety property in PRD 020
//! is then assertable in a unit test with no broker and no sleeping, and the
//! MQTT driver reduces to "hand it events, publish what comes back" - which is
//! the part that would otherwise be untestable.

use rhizo_mqtt_contract::hub_limits;
use rhizo_mqtt_contract::payload::{
    ActuatorKind, ActuatorState, CommandOrigin, CommandResult, CommandStatus, ComponentHardware,
    Connectivity, FirmwareInfo, HardwareInfo, HubTime, MANIFEST_VERSION, MeasurementKind,
    NodeConfig, NodeStatus, NodeStatusValue, PowerMode, ReportedLimits, TelemetryBatch,
    UpdateSupport, WaterUsage,
};
use rhizo_mqtt_contract::payload::{EventAck, EventDetail, EventKind, EventTier};
use rhizo_mqtt_contract::safety::{
    FIRMWARE_MAX_DAILY_ML, FIRMWARE_MAX_ML_PER_RUN, FIRMWARE_MAX_RUN_SECONDS, LeakState,
};
use rhizo_mqtt_contract::{
    BootId, DecodeError, Envelope, EventId, NodeId, PROTOCOL_VERSION, Topic,
};
use std::collections::BTreeMap;

use crate::buffer::{AckOutcome, Buffered};
use crate::capabilities::Capabilities;
use crate::cli::{Cli, SensorGroup};
use crate::clock::MonotonicClock;
use crate::config::{ConfigOutcome, EffectiveConfig};
use crate::envelope::{Identity, Publication};
use crate::environment::Environment;
use crate::fault::FaultSet;
use crate::isolation::IsolationState;
use crate::offline_state::RecentSamples;
use crate::pump::{Pump, PumpStep};
use crate::state::{PersistentStateFault, StateStore};
use crate::telemetry::{self, SensorHealth, TelemetryRing};
use crate::time_sync::{TimeSync, UNSYNCED_STATUS_INTERVAL_MS};

/// The firmware version the simulator reports.
///
/// It reports the crate version rather than inventing one, so a Node on the
/// broker can be traced back to a build.
pub const FIRMWARE_VERSION: &str = env!("RHIZO_BUILD_VERSION");

/// The simulated free heap, in bytes.
///
/// A plausible constant rather than a model: nothing in the system reasons
/// about it, and a fabricated downward trend would invite something to.
const SIMULATED_FREE_HEAP_BYTES: u32 = 142_336;

/// The simulated Wi-Fi signal strength, in dBm.
const SIMULATED_RSSI_DBM: i16 = -58;

/// How much observed virtual time may accumulate before the offline runtime
/// state is written to the store.
///
/// One virtual minute. Discarding up to a minute of observed time on a crash is
/// conservative in the only direction that matters: the cooldown stays longer
/// and the budget window shorter than reality, so a crash can never buy a dose.
const OFFLINE_RUNTIME_PERSIST_MS: u64 = 60_000;

/// How much virtual time a deferred offline-state change may wait before it is
/// written.
///
/// Fifteen virtual minutes. The countdown of a cooldown, the growth of a
/// confirmation, and the crediting of the budget window are deferred
/// ([`StateStore::mutate_deferred`]); everything whose loss would be permissive
/// is written at once. At `--time-scale 3600` this is four writes a real second
/// rather than the hundred-odd that writing every 60-second step cost, which a
/// slow disk could not sustain. A crash discards at most this much observed
/// time, and discarding observed time leaves the cooldown longer and the budget
/// window less credited than reality (SAFETY-015).
const OFFLINE_RUNTIME_FLUSH_MS: u64 = 15 * 60_000;

/// The Node.
#[derive(Debug)]
pub struct Node {
    identity: Identity,
    monotonic: MonotonicClock,
    time_sync: TimeSync,
    config: EffectiveConfig,
    connected: bool,
    /// Monotonic instant of the last status publication, for the heartbeat and
    /// for bounding the unsynchronised republication rate.
    last_status_ms: u64,
    /// The synchronisation state at the last status publication, so a
    /// transition can be announced rather than waiting for the next heartbeat.
    last_reported_sync: bool,
    /// What this Node declares it can sense and actuate.
    capabilities: Capabilities,
    /// The simulated pot, reservoir, and probes.
    environment: Environment,
    /// Cycles buffered while disconnected.
    telemetry_ring: TelemetryRing,
    /// Monotonic instant of the last sampling cycle.
    last_sample_ms: u64,
    /// Leak state at the last cycle, so a change can force one immediately.
    last_leak: LeakState,
    /// The actuator state last published, so only changes are published.
    last_actuator: Option<ActuatorState>,
    /// Whether the actuator is currently energised.
    actuator_active: bool,
    /// Duration of the previous actuator run.
    actuator_last_run_ms: Option<u32>,
    /// Whether the actuator reports a hardware fault.
    actuator_faulted: bool,
    /// The NVS-equivalent store: everything that survives a restart.
    store: StateStore,
    /// The pump mechanism. It decides nothing; it only runs.
    pump: Pump,
    /// Diagnostic detail carried from the accepted command to its result.
    pub(crate) pending_detail: Option<String>,
    /// Whether a hard limit changed the accepted request.
    pub(crate) pending_clamped: bool,
    /// Who authorised the dose in flight.
    pub(crate) pending_origin: CommandOrigin,
    /// Whether a running pump actually moves water.
    pump_delivers: bool,
    /// The faults currently injected.
    faults: FaultSet,
    /// Board name for the manifest.
    board: String,
    /// Behave like a firmware from before the manifest.
    no_manifest: bool,
    /// The newest configuration refused and why (mqtt-v1 §5.7), until one
    /// is applied. Not persisted, as on the firmware.
    config_rejected: Option<rhizo_mqtt_contract::payload::ConfigRejection>,
    /// Modbus exchanges of each SEN0601 since this start, as the firmware
    /// counts them for `node.diagnostics`.
    soil_bus: std::collections::BTreeMap<String, rhizo_mqtt_contract::payload::BusCounters>,
    /// The settings this Node was started with, so it can restart itself.
    settings: std::sync::Arc<Cli>,
    /// The readings frozen by `stuck-sensor`, captured when it was enabled.
    stuck_readings: Option<BTreeMap<String, rhizo_mqtt_contract::payload::MeasurementValue>>,
    /// Set when a fault restarted the Node, so the run loop rebuilds the
    /// broker connection the way a real restart would.
    restart_notice: bool,
    /// Virtual milliseconds of isolation still owed by the `disconnect` fault.
    isolation_remaining_ms: u64,
    /// The Node's own view of whether it can reach the Hub.
    isolation: IsolationState,
    /// Per-kind last readings, for the staleness checks M6-019 will make.
    recent_samples: RecentSamples,
    /// The most recent policy rejection, kept so it is observable.
    pub(crate) last_policy_rejection: Option<crate::policy::PolicyRejection>,
    /// Observed monotonic time not yet folded into the persisted runtime state.
    unpersisted_runtime_ms: u64,
    /// Observed time not yet added to the daily limit.
    unobserved_daily_ms: u64,
    /// Virtual time since a deferred store change was first left unwritten.
    deferred_state_ms: u64,
    /// What the most recent `event.ack` did.
    last_ack_outcome: Option<AckOutcome>,
    /// The wake cycle. Always-on Nodes carry an inert one.
    power: crate::power::PowerState,
    /// Set when the Node has announced its sleep and is ready to leave the
    /// broker, so the run loop drops the socket *after* the publication.
    sleep_notice: bool,
    /// Whether that sleep was announced. An announced sleep leaves cleanly so
    /// the retained announcement survives; an unannounced one drops the socket
    /// so the will fires, which is the whole point of the fault.
    sleep_announced: bool,
    /// The owner switched off the guaranteed awake time (M14-016).
    no_service_window: bool,
    /// Awake time since the last power-on or reset.
    awake_since_start_ms: u64,
    /// The offline refusal most recently recorded, so a persistent condition
    /// buffers one audit event rather than one per tick (M6-019).
    last_offline_refusal: Option<rhizo_policy::RefuseReason>,
    /// Monotonic instant of the last `command.result` publication attempt.
    ///
    /// A result is retried until the **Hub** acknowledges it, not until the
    /// broker does, so the Node needs its own retry clock. In memory rather
    /// than in the store because losing it costs one early retry and nothing
    /// else, while a reboot republishes from `pending_results` anyway.
    last_result_publish_ms: u64,
    /// Timer wakes whose validated monotonic elapsed time was credited.
    credited_timer_wakes: u64,
    /// Non-timer resets that conservatively credited no elapsed time.
    zero_credit_resets: u64,
    /// Explicit RTC checksum failures that conservatively credited no time.
    zero_credit_checksum_failures: u64,
    /// The camera Component, with `--camera` (PRD 200).
    pub(crate) camera: Option<crate::camera::SimCamera>,
    /// Firmware slots, the update in progress and diagnostics (M13-027).
    pub(crate) ota: crate::ota::SimOta,
    /// When the last dose ended, monotonic, for the camera's settling time.
    last_dose_end_ms: Option<u64>,
    /// Whether the pump ran at the previous camera step.
    pump_was_running: bool,
}

impl Node {
    /// Builds a Node from validated command-line settings.
    #[must_use]
    pub fn new(cli: &Cli) -> Self {
        Self::with_store(cli, StateStore::load(cli.resolved_state_file()))
    }

    /// Rebuilds this Node as a fresh boot of the same configuration.
    ///
    /// A real restart: the state file is reloaded, the boot count advances, the
    /// `boot_id` is fresh, the sequence restarts, the pump is off, and a dose
    /// that was in flight is reported as interrupted. Anything less would make
    /// `--fault restart-mid-dose` a simulation of a restart rather than one.
    ///
    /// **The plant does not reboot.** The soil, the reservoir, and the pot keep
    /// their state across a restart, because they are outside the Node. A
    /// restart that reset moisture to its starting value would hide every
    /// consequence of the dose that was interrupted - the one thing the
    /// interrupted-dose path exists to make visible.
    ///
    /// Injected faults carry across too, for the same reason: a leak does not
    /// dry up because the Node rebooted. One-shot faults disable themselves
    /// before restarting, so a `--fault restart` cannot loop forever.
    pub fn restart(&mut self) {
        // A deferred write is an I/O batching decision, not a model of RAM
        // loss: the state a restart reloads is what the Node had committed
        // before batching existed. Losing it here would only make the
        // simulator's reboot depend on how recently the batch was written.
        self.flush_state();
        let settings = std::sync::Arc::clone(&self.settings);
        let environment = self.environment.clone();
        let faults = self.faults.clone();
        let credited_timer_wakes = self.credited_timer_wakes;
        let zero_credit_resets = self.zero_credit_resets.saturating_add(1);
        let zero_credit_checksum_failures = self.zero_credit_checksum_failures;
        *self = Self::new(&settings);
        self.environment = environment;
        self.faults = faults;
        self.credited_timer_wakes = credited_timer_wakes;
        self.zero_credit_resets = zero_credit_resets;
        self.zero_credit_checksum_failures = zero_credit_checksum_failures;
        self.apply_faults();
        self.restart_notice = true;
    }

    /// Whether a fault restarted the Node since this was last asked.
    ///
    /// The run loop uses it to rebuild the connection. Consuming the flag means
    /// a restart is acted on once, not on every poll.
    pub const fn take_restart_notice(&mut self) -> bool {
        let notice = self.restart_notice;
        self.restart_notice = false;
        notice
    }

    /// Builds a Node around an already-loaded state store.
    #[must_use]
    pub fn with_store(cli: &Cli, mut store: StateStore) -> Self {
        let invalid_policy = store
            .state()
            .policy_active
            .as_ref()
            .is_some_and(|policy| !policy.verify())
            || store
                .state()
                .policy_staging
                .as_ref()
                .is_some_and(|policy| !policy.verify());
        if invalid_policy {
            let _ = store.mutate(|state| {
                state.policy_active = None;
                state.policy_staging = None;
                state.applied_policy_versions.clear();
            });
        }
        let environment = Environment::from_cli(cli);
        let mut config = EffectiveConfig::from_cli(cli);
        // A restart resumes the configuration it was running, so a Node that
        // reboots does not silently regress to its command-line defaults and
        // then accept a republished retained config it had already applied.
        config.applied_version = store.state().applied_config_version;
        // As the firmware's arming: a Node that has applied a configuration
        // before starts disarmed after a reset, until a newer one enables the
        // pump (M13-057). Only a fresh Node keeps the command-line default.
        if config.applied_version.is_some() {
            config.pump.enabled = false;
        }
        let peripherals = store.state().peripherals;
        let boot_fault = store.fault().map(|fault| {
            tracing::error!(
                reason = %fault.reason,
                detail = %fault.detail,
                "starting in diagnostic mode: sensing and reporting continue, actuation is disabled"
            );
            fault.reason.clone()
        });
        // The bootloader's choice first: which image runs decides the version.
        let ota = crate::ota::SimOta::boot(
            store.state().firmware_slots.clone(),
            store.state().ota_record.clone(),
        );
        let (slots, record) = ota.persisted();
        let _ = store.mutate(|state| {
            state.firmware_slots = slots;
            state.ota_record = record;
        });
        let mut node = Self {
            identity: Identity::new(cli.node_id.clone()),
            monotonic: MonotonicClock::start(),
            time_sync: TimeSync::default(),
            config,
            connected: false,
            last_status_ms: 0,
            last_reported_sync: false,
            capabilities: Capabilities::from_cli(cli),
            last_leak: environment.tank.leak(),
            environment,
            telemetry_ring: TelemetryRing::default(),
            last_sample_ms: 0,
            last_actuator: None,
            actuator_active: false,
            actuator_last_run_ms: None,
            actuator_faulted: false,
            store,
            pump: Pump::new(),
            pending_detail: None,
            pending_clamped: false,
            pending_origin: CommandOrigin::HubCommand,
            pump_delivers: true,
            faults: FaultSet::from_flags(&cli.faults),
            board: cli.board.clone(),
            no_manifest: cli.no_manifest,
            config_rejected: None,
            soil_bus: std::collections::BTreeMap::new(),
            settings: std::sync::Arc::new(cli.clone()),
            stuck_readings: None,
            restart_notice: false,
            isolation_remaining_ms: 0,
            isolation: IsolationState::default(),
            recent_samples: RecentSamples::default(),
            last_policy_rejection: None,
            unpersisted_runtime_ms: 0,
            unobserved_daily_ms: 0,
            deferred_state_ms: 0,
            last_offline_refusal: None,
            last_ack_outcome: None,
            last_result_publish_ms: 0,
            credited_timer_wakes: 0,
            zero_credit_resets: 0,
            zero_credit_checksum_failures: 0,
            camera: cli.camera.then(crate::camera::SimCamera::new),
            ota,
            last_dose_end_ms: None,
            pump_was_running: false,
            power: if cli.power_mode.is_battery() {
                crate::power::PowerState::battery(
                    cli.wake_interval_seconds,
                    cli.awake_budget_seconds,
                    cli.sensor_warmup_ms,
                )
            } else {
                crate::power::PowerState::always_on()
            },
            sleep_notice: false,
            sleep_announced: false,
            no_service_window: cli.no_service_window,
            awake_since_start_ms: 0,
        };
        // A boot always begins with the pump off, and a dose that was in flight
        // when the power went is reported before anything else happens
        // (SAFETY-011).
        node.report_interrupted_dose();
        if let Some(power) = node.store.state().power {
            node.power.reconfigure(
                power.mode,
                power
                    .wake_interval_seconds
                    .map(|s| s.min(hub_limits::MAX_HUB_SLEEP_SECONDS)),
                power.sensor_warmup_ms,
                power.awake_budget_seconds,
            );
        }
        node.apply_faults();
        if let Some(reason) = boot_fault {
            // An audit event, so the lockout appears in the plant's history
            // rather than only in a log nobody reads.
            node.record_event(
                EventTier::Audit,
                EventKind::LockoutSet,
                EventDetail::Lockout { reason },
            );
        }
        if invalid_policy {
            node.last_policy_rejection = Some(crate::policy::PolicyRejection::Malformed(
                "persisted policy checksum mismatch",
            ));
            node.record_event(
                EventTier::Audit,
                EventKind::OfflineRefused,
                EventDetail::Refused {
                    reason: "policy_invalid".to_owned(),
                },
            );
        }
        // Peripherals the Hub set survive a restart, as they do in NVS.
        if let Some(p) = peripherals {
            node.apply_peripherals(p);
        }
        node
    }

    /// Mutable access to the persistent store.
    pub(crate) const fn store_mut(&mut self) -> &mut StateStore {
        &mut self.store
    }

    /// Whether the pump is currently energised.
    #[must_use]
    pub const fn pump_running(&self) -> bool {
        self.pump.is_running()
    }

    /// Makes the pump fail to de-energise, for the `pump-stuck-on` fault.
    pub const fn set_pump_stuck_on(&mut self, stuck: bool) {
        self.pump.set_stuck_on(stuck);
    }

    /// Whether the Node samples a measurement kind at all.
    pub(crate) fn samples_kind(&self, kind: &MeasurementKind) -> bool {
        self.capabilities
            .sensors()
            .iter()
            .any(|sensor| sensor.kinds.iter().any(|k| k == kind))
    }

    /// Starts the pump for an already-authorised run.
    ///
    /// Called from exactly one place: the accept arm of the shared gate. It
    /// takes an authorisation, never a request - there is nothing here that
    /// could decide to run.
    pub(crate) fn start_pump(
        &mut self,
        command_id: rhizo_mqtt_contract::CommandId,
        run_ms: u32,
        effective_ml: f32,
    ) -> Vec<Publication> {
        self.pump.start(command_id, run_ms, effective_ml);
        self.actuator_active = true;
        // The actuator state change is published on the next tick, through the
        // same change-detection path as any other transition.
        Vec::new()
    }

    /// Reports a dose that a restart interrupted.
    ///
    /// `delivered_ml: null` - the volume is genuinely unknown, and inventing a
    /// number would put a fiction into the plant's history. The daily total is
    /// charged the **full authorised volume** instead, because a Node that
    /// cannot know what it delivered must assume the worst (protocol §5.10).
    fn report_interrupted_dose(&mut self) {
        let Some(dose) = self.store.state().in_flight_dose.clone() else {
            return;
        };
        tracing::warn!(
            command_id = %dose.command_id,
            requested_ml = dose.requested_ml,
            "a dose was in flight at the last shutdown; reporting it as interrupted"
        );
        if let Err(e) = self.store.mutate(|state| {
            state.daily_usage.charge(dose.effective_ml, dose.run_ms);
            state.in_flight_dose = None;
        }) {
            tracing::error!(error = %e, "could not clear the interrupted dose");
        }
        let result = CommandResult {
            command_id: dose.command_id,
            status: CommandStatus::Interrupted,
            requested_ml: dose.requested_ml,
            delivered_ml: None,
            duration_ms: None,
            clamped: false,
            reason: None,
            delivered_today_ml: self.store.state().daily_usage.delivered_ml(),
            origin: CommandOrigin::HubCommand,
            detail: Some(String::from("Node restarted during actuation")),
        };
        // Recorded in the ring so a redelivery of the same command is
        // deduplicated rather than run a second time, and queued so the Hub
        // learns about it as soon as there is a connection.
        let _ = self.record_and_queue(result);
    }

    /// The persistent store.
    #[must_use]
    pub const fn store(&self) -> &StateStore {
        &self.store
    }

    /// Monotonic milliseconds since this boot, for the retry clocks.
    pub(crate) const fn elapsed_ms(&self) -> u64 {
        self.monotonic.elapsed_ms()
    }

    /// When results were last handed to the broker.
    pub(crate) const fn last_result_publish_ms(&self) -> u64 {
        self.last_result_publish_ms
    }

    /// Records a publication attempt, restarting the retry interval.
    pub(crate) const fn note_result_publish(&mut self) {
        self.last_result_publish_ms = self.monotonic.elapsed_ms();
    }

    /// How many results the Hub has not yet acknowledged.
    ///
    /// Public so a test can assert the durability property directly: a result
    /// that has been published but not acknowledged is still held.
    #[must_use]
    pub fn unacknowledged_results(&self) -> usize {
        self.store.state().pending_results.len()
    }

    /// Seeds persisted state directly, for tests only.
    ///
    /// Compiled only under `cfg(test)` and for this crate's own test binaries.
    /// It exists so a test can start from a Node that has *already* been
    /// running for a day - a cooldown part-served, a budget part-spent - which
    /// is otherwise reachable only by simulating a day. It cannot start a dose:
    /// it reaches the store, and the only thing that moves the pump is the
    /// accept arm of the shared gate.
    ///
    /// # Errors
    ///
    /// Returns the write failure.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn store_mut_for_test<T>(
        &mut self,
        change: impl FnOnce(&mut crate::state::PersistentState) -> T,
    ) -> Result<T, crate::state::StateError> {
        self.store.mutate(change)
    }

    /// Holds a dose open (or ends the hold), as if a run were in flight, so a
    /// test can send configuration during a dose without a timing window.
    /// Moves no pump: only the "dose open" state the refusals read.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn hold_dose_open_for_test(&mut self, open: bool) {
        self.actuator_active = open;
    }

    /// Whether actuation is permitted at all.
    ///
    /// `false` while a persistent-state fault stands. Monitoring, telemetry, and
    /// diagnostics continue regardless - a Node that cannot trust its stored
    /// safety state is still a working sensor node, it simply must not water.
    #[must_use]
    pub const fn actuation_permitted(&self) -> bool {
        self.store.actuation_permitted()
    }

    /// The persistent-state fault, if the stored state could not be trusted.
    #[must_use]
    pub const fn persistent_state_fault(&self) -> Option<&PersistentStateFault> {
        self.store.fault()
    }

    /// Volume delivered against the compile-time daily cap.
    #[must_use]
    pub fn delivered_today_ml(&self) -> f32 {
        self.store.state().daily_usage.delivered_ml()
    }

    /// Volume charged to the current offline-policy rolling window.
    #[must_use]
    pub const fn offline_budget_used_ml(&self) -> f32 {
        self.store
            .state()
            .offline_runtime
            .budget_window
            .delivered_ml
    }

    /// Persisted cooldown remaining for offline autonomy.
    #[must_use]
    pub const fn offline_cooldown_remaining_ms(&self) -> u64 {
        self.store.state().offline_runtime.cooldown_remaining_ms
    }

    /// What this Node declares it can do.
    #[must_use]
    pub const fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Switches the monitoring-only sensors `node.config` names (PRD 132). An
    /// absent field keeps what the Node has; the display is not simulated.
    fn apply_peripherals(&mut self, p: rhizo_mqtt_contract::payload::PeripheralConfig) {
        // The same application the refusal check previews (MOD-12).
        if crate::components::apply_to(&mut self.capabilities, p) {
            tracing::info!("declared hardware changed by configuration");
        }
        if let Some(g) = p.battery_gauge {
            self.apply_gauge(g);
        }
    }

    /// The simulated world, for the control API and the fault injector.
    #[must_use]
    pub const fn environment(&self) -> &Environment {
        &self.environment
    }

    /// Mutable access to the simulated world.
    ///
    /// This is the **environment**, not the pump: it can flood a tray or empty
    /// a reservoir, and it cannot deliver a dose that skipped the validator,
    /// because the only caller that moves water is the actuation path in
    /// M2-008.
    pub const fn environment_mut(&mut self) -> &mut Environment {
        &mut self.environment
    }

    /// How many cycles are waiting for a connection.
    #[must_use]
    pub fn buffered_cycles(&self) -> usize {
        self.telemetry_ring.len()
    }

    /// Marks the actuator as faulted or healthy.
    ///
    /// Fault state, not actuation: a faulted actuator is one the validator will
    /// refuse to run, so this can only ever make the Node *less* permissive.
    pub const fn set_actuator_faulted(&mut self, faulted: bool) {
        self.actuator_faulted = faulted;
    }

    /// Whether the actuator reports a fault.
    #[must_use]
    pub const fn actuator_faulted(&self) -> bool {
        self.actuator_faulted
    }

    /// The faults currently injected.
    #[must_use]
    pub const fn faults(&self) -> &FaultSet {
        &self.faults
    }

    /// Enables a fault at runtime.
    pub fn enable_fault(&mut self, fault: crate::cli::Fault) {
        self.faults.enable(fault);
        self.apply_faults();
    }

    /// How much longer the `disconnect` fault should keep the Node isolated.
    ///
    /// The Node counts this down on its own monotonic clock rather than the
    /// driver holding a wall-clock timer, so an isolation lasts the same number
    /// of *virtual* seconds at any `--time-scale`.
    #[must_use]
    pub const fn isolation_remaining_ms(&self) -> u64 {
        self.isolation_remaining_ms
    }

    /// Whether the Node is being held off the broker by an injected fault.
    #[must_use]
    pub fn is_isolated_by_fault(&self) -> bool {
        self.isolation_remaining_ms > 0 || self.powered_off()
    }

    /// Whether the virtual power bank's output is off.
    #[must_use]
    pub fn powered_off(&self) -> bool {
        self.environment
            .power_bank
            .as_ref()
            .is_some_and(|b| !b.output_on())
            || self
                .environment
                .gauge
                .as_ref()
                .is_some_and(|g| g.ups_off() || g.charge_mah <= 0.0)
    }

    /// Fits, changes or removes the gauge as a `battery_gauge` block asks,
    /// keeping its pack: the battery outlives a configuration change.
    fn gauge_key(g: rhizo_mqtt_contract::payload::GaugeConfig) -> Option<&'static str> {
        use rhizo_mqtt_contract::payload::GaugeDriver;
        match g.driver {
            GaugeDriver::None => None,
            GaugeDriver::Max17043 => Some("max17043"),
            GaugeDriver::Dfr0528 => Some("dfr0528"),
            GaugeDriver::Bq27441 => Some(
                rhizo_board_resources::gauges::by_identity("bq27441", g.chem_id)
                    .map_or("bq27441-g1a", |f| f.key),
            ),
        }
    }

    fn apply_gauge(&mut self, g: rhizo_mqtt_contract::payload::GaugeConfig) {
        let key = Self::gauge_key(g);
        match key {
            None => self.environment.gauge = None,
            Some(k) => {
                let keep = self.environment.gauge.take();
                // A gauge fitted by configuration alone gets a 5000 mAh pack
                // at 80 % and the simulator's default currents.
                let (capacity, percent, awake, asleep) =
                    keep.as_ref().map_or((5000.0, 80.0, 60.0, 6.0), |m| {
                        (m.capacity_mah, m.percent(), m.awake_ma, m.asleep_ma)
                    });
                let mut m =
                    crate::model::gauge::GaugeModel::new(k, capacity, percent, awake, asleep);
                if let (Some(m), Some(old)) = (m.as_mut(), keep) {
                    m.charger_ma = old.charger_ma;
                    m.version = old.version.or(m.version);
                }
                if let Some(m) = m.as_mut().filter(|_| g.address != 0) {
                    m.address = g.address;
                }
                self.environment.gauge = m;
            }
        }
        let version = self.environment.gauge.as_ref().and_then(|m| m.version);
        if self.capabilities.set_gauge(key, version) {
            tracing::info!(gauge = ?key, "battery gauge switched by configuration");
        }
    }

    /// The simulated gauge and its pack, for the control API.
    pub const fn gauge_mut(&mut self) -> Option<&mut crate::model::gauge::GaugeModel> {
        self.environment.gauge.as_mut()
    }

    /// The virtual power bank, for the control API.
    pub const fn power_bank_mut(&mut self) -> Option<&mut crate::model::power_bank::PowerBank> {
        self.environment.power_bank.as_mut()
    }

    /// Disables a fault at runtime.
    pub fn disable_fault(&mut self, name: &str) {
        let canonical = name.split_once(':').map_or(name, |(name, _)| name);
        if self.faults.disable(canonical) {
            if canonical == "disconnect" {
                self.isolation_remaining_ms = 0;
            }
            self.apply_faults();
        }
    }

    /// Pushes the enabled faults into the mechanisms that carry them.
    ///
    /// Re-applied whenever the set changes, so disabling a fault really undoes
    /// it rather than leaving the Node stuck in the state it caused.
    fn apply_faults(&mut self) {
        let leak = self.faults.is_enabled("leak");
        self.environment.tank.set_leak(if leak {
            LeakState::Detected
        } else {
            LeakState::Clear
        });
        if self.faults.is_enabled("tank-empty") {
            self.environment.tank.set_percent(0.0);
        }
        self.pump_delivers = !self.faults.is_enabled("pump-no-delivery");
        self.pump
            .set_stuck_on(self.faults.is_enabled("pump-stuck-on"));
        if let Some(duration) = self.faults.disconnect_ms()
            && self.isolation_remaining_ms == 0
        {
            self.isolation_remaining_ms = duration;
            // Losing the broker is losing the connection, not losing the
            // Node: sampling, the physical model, and buffering all continue
            // (protocol §5.12).
            self.on_disconnected();
        }
        if let Some(count) = self.faults.miss_wakes() {
            // Consumed at the next sleep: the Node skips that many wakes and
            // says nothing at all about it, which is what makes the absence
            // unexplained from the Hub's side (SCEN-111).
            self.power.miss_wakes(count);
        }
        if !self.faults.is_enabled("stuck-sensor") {
            // Disabling really unfreezes. A fault that could not be undone
            // would make a scenario's later phases untestable - and a sensor
            // that stayed stuck after the fault was cleared would be a second,
            // undocumented fault.
            self.stuck_readings = None;
        }
    }

    /// Makes the pump run without moving water (`pump-no-delivery`).
    pub const fn set_pump_delivers(&mut self, delivers: bool) {
        self.pump_delivers = delivers;
    }

    /// The Node identity.
    #[must_use]
    pub fn node_id(&self) -> &NodeId {
        self.identity.node_id()
    }

    /// Milliseconds since this boot.
    #[must_use]
    pub const fn uptime_ms(&self) -> u64 {
        self.monotonic.elapsed_ms()
    }

    /// The configuration currently in force.
    #[must_use]
    pub const fn config(&self) -> &EffectiveConfig {
        &self.config
    }

    /// Whether the Node's wall clock is currently trustworthy.
    ///
    /// `clock-unsync` forces this false whatever the Hub has said, which makes
    /// every water command refuse with `clock_unsynced` - the fault's whole
    /// purpose.
    #[must_use]
    pub fn clock_synced(&self) -> bool {
        !self.faults.is_enabled("clock-unsync")
            && self.time_sync.is_synced(self.monotonic.elapsed_ms())
    }

    /// Whether the Node believes it is connected to the broker.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// The subscriptions to establish on every connect.
    ///
    /// Exact topics from the contract, never a wildcard: `commands/+` would
    /// also match `commands/result`, which this Node publishes.
    #[must_use]
    pub fn subscriptions(&self) -> [String; 13] {
        Topic::node_subscriptions(self.node_id())
    }

    /// Advances virtual time and returns whatever that made due.
    ///
    /// Takes the elapsed interval rather than reading a clock, so a test moves
    /// six hours in a microsecond and the whole schedule stays assertable.
    pub fn tick(&mut self, elapsed_ms: u64) -> Vec<Publication> {
        // `restart` reboots the Node once, at the first opportunity after it
        // is enabled, then disables itself. A fault that restarted forever
        // would be a Node that never runs, which is not a failure mode
        // anything needs to be tested against.
        if self.faults.is_enabled("restart") {
            tracing::warn!("restart: rebooting the Node");
            self.disable_fault("restart");
            self.restart();
            return Vec::new();
        }
        // A virtual power bank (PRD 210): with its output off the Node is dead.
        // The plant goes on drying; nothing runs, samples or publishes, and the
        // run loop drops the socket without a goodbye, so the will fires.
        // A battery behind a gauge (ADR-036): an empty pack or a UPS HAT that
        // cut its output at low charge is a dead Node, like a power bank.
        let asleep = self.power.is_sleeping();
        if let Some(gauge) = self.environment.gauge.as_mut() {
            if gauge.take_restored() {
                tracing::warn!("simulated UPS output is back: cold boot");
                self.restart();
                return Vec::new();
            }
            if !gauge.step(elapsed_ms, asleep) {
                self.environment.step(elapsed_ms);
                return Vec::new();
            }
        }
        if let Some(bank) = self.environment.power_bank.as_mut() {
            if bank.take_restored() {
                tracing::warn!("simulated power is back: cold boot");
                self.restart();
                return Vec::new();
            }
            if !bank.step(elapsed_ms, self.power.is_sleeping()) {
                self.environment.step(elapsed_ms);
                return Vec::new();
            }
        }
        self.monotonic.advance_ms(elapsed_ms);
        // Before the sleep check: a timer sleep is observed time (SAFETY-015).
        self.observe_daily(elapsed_ms);
        self.observe_limits(elapsed_ms);
        self.flush_deferred_if_due(elapsed_ms);
        self.environment.step(elapsed_ms);
        // The plant does not sleep. Soil, reservoir, and pot keep evolving while
        // the Node is off the air, which is what makes a missed wake visible
        // in the readings that follow it.
        if self.power.advance(elapsed_ms) {
            // One wake, one charge.
            self.credited_timer_wakes = self.credited_timer_wakes.saturating_add(1);
            self.environment.battery.drain_wake();
            tracing::debug!("woke from deep sleep");
        }
        if self.power.is_sleeping() {
            return Vec::new();
        }
        if self.isolation_remaining_ms > 0 {
            self.isolation_remaining_ms = self.isolation_remaining_ms.saturating_sub(elapsed_ms);
            if self.isolation_remaining_ms == 0 {
                tracing::info!("the injected isolation has elapsed; reconnecting");
                self.faults.disable("disconnect");
            }
        }
        if let Some(publications) = self.step_ota() {
            return publications;
        }
        self.advance_offline_runtime(elapsed_ms);
        let mut publications = self.step_pump(elapsed_ms);
        // Offline autonomy (M6-019). Isolation-only, opt-in, and bounded by the
        // shared evaluator; see `offline.rs` for why it is exactly one call.
        publications.extend(self.evaluate_offline_autonomy(elapsed_ms));
        publications.extend(self.step_camera());

        // Sampling, buffering, and physical evolution continue whether or not
        // the broker is reachable: an isolated Node is still a fully
        // functioning sensor node (protocol §5.12, ADR-015).
        if let Some(batch) = self.due_sample() {
            self.power.note_sampled();
            match self.telemetry_publication(batch.clone()) {
                Ok(p) if self.connected => publications.push(p),
                Ok(_) => {
                    let taken = self.elapsed_ms();
                    self.telemetry_ring.push(batch, taken);
                    if !self.power.is_battery() {
                        self.record_event(
                            EventTier::Telemetry,
                            EventKind::Unknown("telemetry.cycle".to_owned()),
                            EventDetail::Unknown,
                        );
                    }
                }
                Err(e) => tracing::error!(error = %e, "could not build a telemetry batch"),
            }
        }
        // An actuator change while isolated is not published and not queued:
        // the state itself is what matters, and the next connection republishes
        // whatever it is *then*, rather than a stale transition.
        if let Some(p) = self.actuator_publication_if_changed()
            && self.connected
        {
            publications.push(p);
        }

        if !self.connected {
            return publications;
        }
        // Results the Hub has not acknowledged are republished on a timer, not
        // only on reconnect. The failure this covers is a Hub that crashes
        // and restarts while the Node's own socket never drops, so nothing
        // else would ever prompt a retry (protocol §5.14).
        publications.extend(self.retry_unacknowledged_results());
        let now = self.monotonic.elapsed_ms();
        let synced = self.clock_synced();
        // An unsynchronised Node republishes its retained status at a bounded
        // rate: the status *is* the request for `hub.time` (protocol §5.12).
        // Adding a dedicated request topic would be a second way to say the
        // same thing.
        let due_after = if synced {
            self.config.heartbeat_interval_ms()
        } else {
            self.config
                .heartbeat_interval_ms()
                .min(UNSYNCED_STATUS_INTERVAL_MS)
        };
        if now.saturating_sub(self.last_status_ms) >= due_after || synced != self.last_reported_sync
        {
            match self.status_publication(NodeStatusValue::Online, None) {
                Ok(p) => publications.push(p),
                Err(e) => tracing::error!(error = %e, "could not build the status heartbeat"),
            }
        }
        // A battery Node goes back to sleep once its wake has done its work.
        // The announcement is published *before* the disconnect: the run loop
        // drops the socket only after this publication has gone out.
        let busy = self.actuator_active || self.pump.is_running() || self.must_stay_awake();
        if self.power.should_sleep(busy) {
            if self.faults.is_enabled("sleep-without-announcing") {
                // Leave without a word. The will fires, the Hub sees
                // `connection_lost`, and the absence is unexplained -- which is
                // exactly what SCEN-112 is about.
                tracing::warn!("sleep-without-announcing: leaving the broker silently");
                self.sleep_announced = false;
            } else {
                match self
                    .status_publication(NodeStatusValue::Offline, Some(String::from("sleeping")))
                {
                    Ok(p) => publications.push(p),
                    Err(e) => {
                        tracing::error!(error = %e, "could not build the sleep announcement");
                    }
                }
                self.sleep_announced = true;
            }
            self.power.sleep();
            self.sleep_notice = true;
        }
        publications
    }

    /// Records the conservative RTC-checksum failure branch used by battery tests.
    pub const fn mark_rtc_checksum_failure(&mut self) {
        self.zero_credit_checksum_failures = self.zero_credit_checksum_failures.saturating_add(1);
    }

    /// Credited timer wake count.
    pub const fn credited_timer_wakes(&self) -> u64 {
        self.credited_timer_wakes
    }

    /// Zero-credit cold-reset count.
    pub const fn zero_credit_resets(&self) -> u64 {
        self.zero_credit_resets
    }

    /// Zero-credit checksum-failure count.
    pub const fn zero_credit_checksum_failures(&self) -> u64 {
        self.zero_credit_checksum_failures
    }

    /// Whether the Node has announced its sleep and is waiting for the run
    /// loop to drop the socket. Consuming the flag means it is acted on once.
    pub const fn take_sleep_notice(&mut self) -> bool {
        let notice = self.sleep_notice;
        self.sleep_notice = false;
        notice
    }

    /// Whether the Node is currently off the air.
    #[must_use]
    pub const fn is_sleeping(&self) -> bool {
        self.power.is_sleeping()
    }

    /// Whether the sleep now beginning was announced.
    ///
    /// An announced sleep leaves the broker **cleanly**, so no will fires and
    /// the retained `sleeping` status stays the last word on the Node. An
    /// unannounced one drops the socket, the will fires, and the Hub sees
    /// `connection_lost` -- which is the distinction SAFETY-021 turns on.
    #[must_use]
    pub const fn sleep_was_announced(&self) -> bool {
        self.sleep_announced
    }

    /// The wake cycle, for tests and the control API.
    #[must_use]
    pub const fn power_state(&self) -> &crate::power::PowerState {
        &self.power
    }

    /// Sets the simulated state of charge, for a test that needs a low battery
    /// now rather than in a fortnight.
    pub fn set_battery_percent(&mut self, percent: f64) {
        self.environment.battery.set_percent(percent);
    }

    /// The simulated state of charge.
    #[must_use]
    pub fn battery_percent(&self) -> f64 {
        self.environment.battery.true_percent()
    }

    /// Advances the persisted offline runtime state by observed time.
    ///
    /// **M2 advances it; M2 does not act on it.** The cooldown counts down and
    /// the budget window fills from monotonic milliseconds the Node actually
    /// observed - never from a wall-clock difference across a reboot, which it
    /// cannot vouch for (SAFETY-015).
    ///
    /// The write is coalesced: persisting on every 100 ms tick would rewrite the
    /// state file ten times a second for a value that only matters across a
    /// restart. The in-memory value is always current; the file is brought up to
    /// date at least every `OFFLINE_RUNTIME_PERSIST_MS` of virtual time, which
    /// bounds how much observed time a crash can discard - and discarding
    /// observed time is conservative, since it leaves the cooldown *longer* and
    /// the budget window *shorter* than reality.
    /// A fresh identifier from the Node's own generator.
    ///
    /// Uses the wall clock when it has one (UUIDv7, so ids sort by issue time)
    /// and a v4 otherwise. An isolated Node must be able to name what it did
    /// without a Hub and without a calendar.
    pub fn next_local_uuid(&mut self) -> uuid::Uuid {
        let wall = self.wall_now();
        self.identity.next_uuid(wall)
    }

    /// The offline refusal most recently recorded.
    #[must_use]
    pub const fn last_offline_refusal(&self) -> Option<rhizo_policy::RefuseReason> {
        self.last_offline_refusal
    }

    /// Records the offline refusal now in force.
    pub const fn set_last_offline_refusal(&mut self, reason: Option<rhizo_policy::RefuseReason>) {
        self.last_offline_refusal = reason;
    }

    /// Adds observed time to the limits of M14-016, in memory.
    fn observe_limits(&mut self, elapsed_ms: u64) {
        let awake = !self.power.is_sleeping();
        if awake {
            self.awake_since_start_ms = self.awake_since_start_ms.saturating_add(elapsed_ms);
        }
        self.store
            .mutate_deferred(|state| state.hub_limits.observe(elapsed_ms, awake));
    }

    /// Why this Node would refuse a dose now, in the firmware's words.
    fn pump_blocks(&self) -> Option<Vec<String>> {
        self.capabilities.primary_actuator()?;
        let (leak, tank) = (self.leak_input(), self.tank_input());
        let minimum = self.config.tank.min_percent;
        let reasons = [
            (!self.clock_synced(), "clock_unsynced"),
            (leak == LeakState::Detected, "leak_detected"),
            (leak == LeakState::Unknown, "leak_unknown"),
            (tank.is_none(), "tank_unknown"),
            (tank.is_some_and(|t| t <= minimum), "tank_low"),
            (self.actuator_faulted(), "pump_fault"),
            (!self.config.pump.enabled, "pump_disabled"),
            (
                self.delivered_today_ml() >= FIRMWARE_MAX_DAILY_ML,
                "node_daily_limit",
            ),
        ];
        Some(
            reasons
                .into_iter()
                .filter(|(blocks, _)| *blocks)
                .map(|(_, code)| code.to_owned())
                .collect(),
        )
    }

    /// Whether the guaranteed awake time still holds the Node awake.
    fn must_stay_awake(&self) -> bool {
        !self.no_service_window
            && self
                .environment
                .battery
                .sample_millivolts()
                .ge(&hub_limits::LOW_BATTERY_MV)
            && self
                .store
                .state()
                .hub_limits
                .awake_owed_ms(self.power.woke_by_timer(), self.awake_since_start_ms)
                > 0
    }

    /// Adds observed time to the daily limit, in memory. Losing it to a crash
    /// only makes the Node wait longer.
    fn observe_daily(&mut self, elapsed_ms: u64) {
        if self.store.state().daily_usage.is_empty() {
            return;
        }
        self.unobserved_daily_ms = self.unobserved_daily_ms.saturating_add(elapsed_ms);
        if self.unobserved_daily_ms >= OFFLINE_RUNTIME_PERSIST_MS {
            let pending = std::mem::take(&mut self.unobserved_daily_ms);
            self.store.mutate_deferred(|state| {
                state.daily_usage.observe(pending);
            });
        }
    }

    fn advance_offline_runtime(&mut self, elapsed_ms: u64) {
        if elapsed_ms == 0 {
            return;
        }
        self.unpersisted_runtime_ms = self.unpersisted_runtime_ms.saturating_add(elapsed_ms);
        let window_ms = self.policy_window_ms();
        if self.unpersisted_runtime_ms < OFFLINE_RUNTIME_PERSIST_MS {
            return;
        }
        let pending = std::mem::take(&mut self.unpersisted_runtime_ms);
        // A Node with no activated policy has no window length to credit
        // against, so nothing is released. Zero is the conservative reading:
        // the budget it is holding was spent under *some* policy, and inventing
        // a window in which to forgive it would be the permissive one.
        let window_ms = window_ms.unwrap_or(0);
        // Deferred: crediting the window only ever releases budget, so losing
        // the credit to a crash leaves less water available, never more.
        self.store.mutate_deferred(|state| {
            state.offline_runtime.advance(pending, window_ms);
        });
    }

    /// Writes deferred state once it has waited `OFFLINE_RUNTIME_FLUSH_MS`.
    fn flush_deferred_if_due(&mut self, elapsed_ms: u64) {
        if !self.store.has_deferred_changes() {
            self.deferred_state_ms = 0;
            return;
        }
        self.deferred_state_ms = self.deferred_state_ms.saturating_add(elapsed_ms);
        if self.deferred_state_ms >= OFFLINE_RUNTIME_FLUSH_MS {
            self.flush_state();
        }
    }

    /// Writes any deferred state now.
    ///
    /// Called before a restart and at shutdown. A failure is logged and the
    /// change stays pending, exactly as a failed `mutate` keeps its change.
    pub fn flush_state(&mut self) {
        match self.store.flush() {
            Ok(()) => self.deferred_state_ms = 0,
            Err(e) => tracing::error!(error = %e, "could not write the deferred state"),
        }
    }

    /// The rolling window length of the first activated policy, if any.
    fn policy_window_ms(&self) -> Option<u64> {
        self.store
            .state()
            .policy_active
            .as_ref()
            .and_then(|stored| stored.payload.policies.first())
            .map(|policy| u64::from(policy.limits.window_ms))
    }

    /// Takes a sampling cycle if one is due.
    ///
    /// A leak state change forces a cycle immediately rather than waiting for
    /// the schedule: an hour-late leak notification is useless, and the leak
    /// input is a hard veto on actuation at both ends of the system.
    fn due_sample(&mut self) -> Option<TelemetryBatch> {
        let now = self.monotonic.elapsed_ms();
        let leak = self.environment.tank.leak();
        let leak_changed = leak != self.last_leak;
        // A reading taken before the peripherals have settled is not a reading
        // (ADR-018 section 5). A mains Node is always settled.
        if !self.power.readings_usable() {
            return None;
        }
        // A battery Node samples once per wake: the wake *is* the schedule.
        let scheduled = self.power.is_battery()
            || now.saturating_sub(self.last_sample_ms) >= self.config.telemetry_interval_ms();
        if !scheduled && !leak_changed {
            return None;
        }
        self.last_sample_ms = now;
        self.last_leak = leak;
        if self.capabilities.sensors().is_empty() {
            // An empty batch MUST NOT be published (protocol §5.2), and a
            // Node configured with no sensors is a legitimate thing to run.
            return None;
        }
        let batch_id = self.identity.next_uuid(self.wall_now());
        let stuck = self.stuck_readings.clone();
        let invalid_soil_rate = self.faults.rate("invalid-soil");
        let component = crate::components::component_faults(&self.faults);
        let unplugged = component.soil_unplugged;
        // A gauge without power reads as unplugged here, yet stays declared.
        let rain_unplugged = component.rain_unplugged || self.environment.rain.unpowered;
        let scale_unplugged = component.scale_unplugged;
        for s in self.environment_mut().scales_mut() {
            s.faults = component.scale;
        }
        let wall = self.wall_now().map(|w| w.0);
        let light_faults = component.light;
        {
            let lights = &mut self.environment_mut().lights;
            lights.wall_ms = wall;
            lights.faults = light_faults;
        }
        let batch = telemetry::sample_cycle(
            &self.capabilities,
            &mut self.environment,
            batch_id,
            |spec, _| {
                if (unplugged && spec.group == SensorGroup::Soil)
                    || (rain_unplugged && spec.group == SensorGroup::Rain)
                    || (scale_unplugged && is_scale(spec.group))
                {
                    SensorHealth::Faulted
                } else {
                    SensorHealth::Ok
                }
            },
            |kind, _reading| {
                // `stuck-sensor`: hand back the *memorised* value, bit for bit.
                // A value that merely changed slowly would still look alive to
                // stuck-sensor detection, which is the thing under test.
                stuck.as_ref().and_then(|m| m.get(kind.as_str())).copied()
            },
        );
        let mut batch = batch;
        // The `stale-*` faults withhold one kind while every other stream keeps
        // reporting, which is the shape SAFETY-005 and SAFETY-017 care about: a
        // Node that is plainly present with one input quietly ageing out.
        // Withholding everything would be the offline fault instead.
        for (fault, kind) in [
            ("stale-soil", MeasurementKind::SoilMoisture),
            ("stale-tank", MeasurementKind::TankLevel),
            ("stale-leak", MeasurementKind::LeakState),
            ("stale-weight", MeasurementKind::PotWeight),
            ("stale-light-sensor", MeasurementKind::Ppfd),
            ("stale-light-sensor", MeasurementKind::Illuminance),
            ("stale-rain", MeasurementKind::RainfallTotal),
            ("stale-rain", MeasurementKind::RainTips),
        ] {
            if self.faults.is_enabled(fault) {
                batch.samples.retain(|sample| sample.kind != kind);
            }
        }
        if invalid_soil_rate > 0.0 {
            self.spoil_soil_readings(&mut batch);
        }
        // Per-kind ages, for the staleness checks M6-019 will make. Kept in
        // RAM only: a reading that survived a reboot would carry an age the
        // Node cannot vouch for, and an unknown-age reading must count as
        // missing rather than as fresh (SAFETY-017).
        let taken_at = self.monotonic.elapsed_ms();
        for sample in &batch.samples {
            self.recent_samples
                .record(&sample.kind, sample.value, sample.quality, taken_at);
        }
        // One Modbus exchange per SEN0601 and cycle, counted as the firmware
        // counts it: an unplugged probe gives no answer, a spoiled reading a
        // wrong frame.
        for spec in self
            .capabilities
            .sensors()
            .iter()
            .filter(|s| matches!(s.group, SensorGroup::Soil | SensorGroup::Soil2))
        {
            let moisture = batch.samples.iter().find(|x| {
                x.sensor_id.as_ref() == Some(&spec.sensor_id)
                    && x.kind == MeasurementKind::SoilMoisture
            });
            let Some(moisture) = moisture else { continue };
            let c = self
                .soil_bus
                .entry(spec.sensor_id.as_str().to_owned())
                .or_default();
            let n = if moisture.value.is_some()
                && moisture.quality != rhizo_mqtt_contract::payload::Quality::Suspect
            {
                &mut c.ok
            } else if unplugged {
                &mut c.no_answer
            } else {
                &mut c.frame
            };
            *n = n.saturating_add(1);
        }
        if self.faults.is_enabled("stuck-sensor") && self.stuck_readings.is_none() {
            // Freeze on the first cycle after the fault is enabled, so the
            // frozen value is a real reading rather than an invented one.
            self.stuck_readings = Some(
                batch
                    .samples
                    .iter()
                    .filter_map(|s| s.value.map(|v| (s.kind.as_str().to_owned(), v)))
                    .collect(),
            );
        }
        Some(batch)
    }

    /// Spoils soil-moisture samples for `invalid-soil`.
    ///
    /// Two shapes, alternating on the deterministic draw, because the Hub has
    /// to handle both: an out-of-range but finite value (protocol §10 stores the
    /// message and nulls that field), and a failed read (`value: null` with
    /// `quality: "fault"`). Emitting `NaN` is **not** one of them - §4 forbids
    /// putting a non-finite number on the wire at all, so a real faulty sensor
    /// publishes null instead.
    fn spoil_soil_readings(&mut self, batch: &mut TelemetryBatch) {
        use rhizo_mqtt_contract::payload::{MeasurementValue, Quality};
        for sample in &mut batch.samples {
            if sample.kind != MeasurementKind::SoilMoisture {
                continue;
            }
            if !self.faults.fires("invalid-soil", &mut self.environment.rng) {
                continue;
            }
            if self.environment.rng.chance(0.5) {
                // Out of range for `soil_moisture`, and finite.
                sample.value = Some(MeasurementValue::Scalar(150.0));
                sample.quality = Quality::Suspect;
            } else {
                sample.value = None;
                sample.quality = Quality::Fault;
            }
        }
    }

    /// Seals a telemetry batch. Never retained - the flag comes from the topic.
    fn telemetry_publication(
        &mut self,
        batch: TelemetryBatch,
    ) -> Result<Publication, serde_json::Error> {
        let topic = Topic::Telemetry(self.node_id().clone());
        let wall = self.wall_now();
        let synced = wall.is_some();
        self.identity.seal(topic, batch, wall, synced)
    }

    /// Publishes actuator state, but only when it has changed.
    ///
    /// Actuator state is *state*, not a measurement, which is why it is not in
    /// the batch and why it is published on change rather than periodically
    /// (protocol §5.3).
    fn actuator_publication_if_changed(&mut self) -> Option<Publication> {
        let actuator = self.capabilities.primary_actuator()?;
        let current = ActuatorState {
            actuator_id: actuator.actuator_id.clone(),
            kind: actuator.kind,
            active: self.actuator_active,
            last_run_ms: self.actuator_last_run_ms,
            delivered_today_ml: self.store.state().daily_usage.delivered_ml(),
            faulted: self.actuator_faulted,
        };
        if self.last_actuator.as_ref() == Some(&current) {
            return None;
        }
        self.last_actuator = Some(current.clone());
        let topic = Topic::Actuator(self.node_id().clone());
        let wall = self.wall_now();
        let synced = wall.is_some();
        match self.identity.seal(topic, current, wall, synced) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::error!(error = %e, "could not build the actuator state");
                None
            }
        }
    }

    /// Monotonic time for the camera.
    pub(crate) fn monotonic_ms(&self) -> u64 {
        self.monotonic.elapsed_ms()
    }

    /// Whether a dose runs or is pending: the camera waits (PRD 200).
    pub(crate) fn dose_in_progress(&mut self) -> bool {
        let running = self.pump.is_running();
        if self.pump_was_running && !running {
            self.last_dose_end_ms = Some(self.monotonic.elapsed_ms());
        }
        self.pump_was_running = running;
        running
    }

    /// When the last dose ended.
    pub(crate) fn dose_ended_mono_ms(&self) -> Option<u64> {
        self.last_dose_end_ms
    }

    /// Whether a fault is injected, for modules outside this one.
    pub(crate) fn fault_on(&self, name: &str) -> bool {
        self.faults.is_enabled(name)
    }

    /// A fresh identifier.
    pub(crate) fn new_uuid(&mut self) -> uuid::Uuid {
        let wall = self.wall_now();
        self.identity.next_uuid(wall)
    }

    /// Seals a publication at the current time.
    pub(crate) fn seal_now<T: serde::Serialize>(
        &mut self,
        topic: Topic,
        data: T,
    ) -> Option<Publication> {
        let wall = self.wall_now();
        let synced = wall.is_some();
        self.identity.seal(topic, data, wall, synced).ok()
    }

    /// Light channels on now.
    pub(crate) fn lit_channels(&self) -> Vec<String> {
        self.capabilities
            .declaration(|_| (true, 0))
            .actuators
            .iter()
            .filter(|a| a.kind == ActuatorKind::GrowLight)
            .map(|a| a.actuator_id.as_str().to_owned())
            .filter(|id| self.environment.lights.output(id) > 0)
            .collect()
    }

    /// The latest light readings, each with the wall time it was taken.
    pub(crate) fn recent_light(&self) -> Vec<rhizo_mqtt_contract::payload::CaptureLight> {
        let Some(now) = self.wall_now() else {
            return Vec::new();
        };
        let mono = self.monotonic.elapsed_ms();
        let mut out = Vec::new();
        for (kind, id, name) in [
            (
                rhizo_mqtt_contract::payload::MeasurementKind::Illuminance,
                "lux-0",
                "illuminance",
            ),
            (
                rhizo_mqtt_contract::payload::MeasurementKind::Ppfd,
                "par-10",
                "ppfd",
            ),
        ] {
            // The sensor's own id, which follows its Modbus address.
            let actual = self
                .capabilities
                .sensors()
                .iter()
                .find(|s| s.kinds.contains(&kind))
                .map(|s| s.sensor_id.as_str().to_owned());
            let id = actual.as_deref().unwrap_or(id);
            if let Some(sample) = self.recent_samples.get(&kind)
                && let Some(rhizo_mqtt_contract::payload::MeasurementValue::Scalar(v)) =
                    sample.value
                && let Ok(sensor_id) = rhizo_mqtt_contract::payload::SensorId::parse(id)
            {
                let age =
                    i64::try_from(mono.saturating_sub(sample.taken_at_ms)).unwrap_or(i64::MAX);
                out.push(rhizo_mqtt_contract::payload::CaptureLight {
                    sensor_id,
                    kind: name.to_owned(),
                    value: v as f32,
                    at_ms: rhizo_mqtt_contract::UtcMillis(now.0.saturating_sub(age)),
                });
            }
        }
        out
    }

    /// The Node's wall time, present only while synchronised.
    pub(crate) fn wall_now(&self) -> Option<rhizo_mqtt_contract::UtcMillis> {
        if !self.clock_synced() {
            return None;
        }
        let now = self.time_sync.synced_now_ms(self.monotonic.elapsed_ms())?;
        // `clock-skew` offsets the Node's idea of the time. It is applied
        // here, at the one place wall time is read, so the skew reaches the
        // envelope *and* the expiry check together - a Node whose published
        // timestamps disagreed with the times it validated against would be a
        // fault nobody has.
        Some(rhizo_mqtt_contract::UtcMillis(
            now.0.saturating_add(self.faults.clock_skew_ms()),
        ))
    }

    /// Handles a message on one of the Node's subscriptions.
    pub fn on_message(&mut self, topic: &Topic, payload: &[u8]) -> Vec<Publication> {
        match topic {
            Topic::Config(_) => self.on_config(payload),
            Topic::Time(_) => self.on_time(payload),
            // Policy handling is M2-016; command handling is M2-008. Until then
            // the Node receives and ignores them, which is the conservative
            // behaviour: an unimplemented command is not an executed one.
            Topic::CommandWater(_) => self.on_water_command(payload),
            Topic::CommandTare(_) => self.on_tare_command(payload),
            Topic::CommandCalibrate(_) => self.on_calibrate_command(payload),
            Topic::CommandLight(_) => self.on_light_command(payload),
            Topic::Policy(_) => self.on_policy(payload),
            Topic::EventsAck(_) => self.on_event_ack(payload),
            Topic::CommandResultAck(_) => self.on_command_result_ack(payload),
            Topic::CommandCamera(_) => self.on_camera_command(payload),
            Topic::CameraGrant(_) => self.on_camera_grant(payload),
            Topic::CameraConfig(_) => self.on_camera_config(payload),
            Topic::CommandManage(_) => self.on_manage(payload),
            // Never subscribed to: the Node publishes all of these. Since the
            // subscriptions became exact topics, the broker cannot deliver one
            // here at all - refusing again is belt and braces, so no future call
            // site can route one in by mistake.
            Topic::CommandResult(_)
            | Topic::Telemetry(_)
            | Topic::Actuator(_)
            | Topic::Events(_)
            | Topic::CameraCaptured(_)
            | Topic::Diagnostics(_)
            | Topic::Status(_) => Vec::new(),
        }
    }

    /// Advances the pump and turns a completed run into water and a result.
    ///
    /// The delivery happens **after** the run finishes rather than at accept
    /// time, so a restart mid-dose really does leave the outcome unknown - the
    /// property `--fault restart-mid-dose` exists to exercise.
    fn step_pump(&mut self, elapsed_ms: u64) -> Vec<Publication> {
        let (command_id, duration_ms, effective_ml, status) = match self.pump.step(elapsed_ms) {
            PumpStep::Idle | PumpStep::Running => return Vec::new(),
            PumpStep::Finished {
                command_id,
                duration_ms,
                effective_ml,
            } => (
                command_id,
                duration_ms,
                effective_ml,
                CommandStatus::Completed,
            ),
            PumpStep::GuardTripped {
                command_id,
                duration_ms,
                effective_ml,
            } => {
                tracing::error!(
                    command_id = %command_id,
                    duration_ms,
                    "the pump failed to de-energise; the independent run guard stopped it"
                );
                // `failed`, not `completed`: the hardware misbehaved, and the
                // volume is credited conservatively (protocol §5.10).
                (command_id, duration_ms, effective_ml, CommandStatus::Failed)
            }
        };
        self.actuator_active = false;
        self.actuator_last_run_ms = Some(duration_ms);
        // The result reports what the *Hub asked for*, not what the gate
        // authorised: `requested_ml` plus `clamped` is how the Hub learns that
        // a hard limit reduced its request. Reporting the clamped figure as the
        // request would hide the clamp entirely.
        let requested_ml = self
            .store
            .state()
            .in_flight_dose
            .as_ref()
            .map_or(effective_ml, |dose| dose.requested_ml);

        let delivered = if self.pump_delivers {
            self.environment.deliver_water(f64::from(effective_ml))
        } else {
            // `pump-no-delivery`: the pump runs, the reservoir does not fall,
            // and the scale does not move. That divergence is the signature the
            // weight-based no-delivery detection has to find.
            self.environment.deliver_nothing()
        };
        let credited = match status {
            CommandStatus::Completed => delivered.delivered_ml as f32,
            // A failed run delivered an unknown amount; credit what was
            // authorised rather than what was observed.
            _ => effective_ml,
        };
        if let Err(e) = self.store.mutate(|state| {
            state.daily_usage.charge(credited, duration_ms);
            state.in_flight_dose = None;
        }) {
            tracing::error!(error = %e, "could not record the delivery");
        }
        let result = CommandResult {
            command_id,
            status,
            requested_ml,
            delivered_ml: match status {
                CommandStatus::Completed => Some(delivered.delivered_ml as f32),
                _ => None,
            },
            duration_ms: Some(duration_ms),
            clamped: self.pending_clamped,
            reason: None,
            delivered_today_ml: self.store.state().daily_usage.delivered_ml(),
            origin: self.pending_origin,
            detail: self.pending_detail.take(),
        };
        tracing::info!(
            command_id = %command_id,
            ?status,
            delivered_ml = delivered.delivered_ml,
            duration_ms,
            "dose finished"
        );
        self.record_and_queue(result)
    }

    /// The limits of M14-016, in the order of the firmware's `config::apply`.
    fn over_the_limits(&mut self, config: &NodeConfig) -> Option<&'static str> {
        let applied = self.config.applied_version;
        if applied.is_some_and(|v| config.config_version <= v) || config.validate().is_err() {
            return None; // decided by `consider`
        }
        if !hub_limits::version_step_ok(applied, config.config_version) {
            return Some("version_jump");
        }
        let safe_side = !config.pump.enabled
            && config
                .power
                .is_none_or(|p| p.effective_mode() == PowerMode::AlwaysOn);
        let mut admitted = false;
        self.store
            .mutate_deferred(|state| admitted = state.hub_limits.admit(safe_side));
        (!admitted).then_some("too_often")
    }

    /// Applies a retained `node.config`.
    fn on_config(&mut self, payload: &[u8]) -> Vec<Publication> {
        let envelope = match self.decode::<NodeConfig>(payload, "node.config") {
            Some(e) => e,
            None => return Vec::new(),
        };
        let offered = envelope.data.config_version;
        let newer = self.config.applied_version.is_none_or(|v| offered > v);
        // The firmware's order: the peripherals against what is provisioned
        // and against the board, before the version and rate limits.
        if newer && envelope.data.validate().is_ok() {
            let why = if self.faults.is_enabled("config-reject") {
                Some("resources")
            } else {
                envelope
                    .data
                    .peripherals
                    .and_then(|p| self.peripherals_refused(p))
            };
            if let Some(why) = why {
                return self.refuse_config(offered, why);
            }
        }
        if let Some(why) = self.over_the_limits(&envelope.data) {
            return self.refuse_config(offered, why);
        }
        let had_config = self.config.applied_version.is_some();
        match self.config.consider(&envelope.data) {
            ConfigOutcome::Applied { version } => {
                tracing::info!(config_version = version, "configuration applied");
                // As the firmware's `PumpArming::applied_after`: with no
                // configuration stored before, a retained pump permission may
                // be an obsolete one, so it does not arm; a newer one must.
                if !had_config && self.config.pump.enabled {
                    tracing::warn!(
                        config_version = version,
                        "first configuration since no stored one: pump stays disarmed until a newer one enables it"
                    );
                    self.config.pump.enabled = false;
                }
                self.config_rejected = None;
                // The Hub owns the wake cycle from here (M5-019). A
                // configuration changes what the *next* cycle does; it cannot
                // wake a sleeping Node or put an awake one to sleep mid-cycle,
                // because a retained message that could do either would be a way
                // to strand a Node.
                //
                // An **absent** `power` block declares nothing and changes
                // nothing - it is what every configuration written before
                // ADR-018 carries, and treating it as an explicit `always_on`
                // would let a stale retained config silently retire a battery
                // Node's sleep. That is not hypothetical: it is exactly what a
                // broker holding a pre-ADR-018 retained `node.config` does on
                // the Node's very first subscribe.
                if let Some(peripherals) = envelope.data.peripherals {
                    self.apply_peripherals(peripherals);
                    // What the Node holds after several blocks: an absent field
                    // keeps what an earlier one set.
                    let kept = self.store.state().peripherals.unwrap_or_default();
                    if let Err(e) = self
                        .store
                        .mutate(|state| state.peripherals = Some(kept.merged(peripherals)))
                    {
                        tracing::error!(error = %e, "could not persist the peripherals");
                    }
                }
                if let Some(power) = envelope.data.power {
                    if let Err(e) = self.store.mutate(|state| state.power = Some(power)) {
                        tracing::error!(error = %e, "could not persist the power configuration");
                    }
                    self.power.reconfigure(
                        power.mode,
                        power
                            .wake_interval_seconds
                            .map(|s| s.min(hub_limits::MAX_HUB_SLEEP_SECONDS)),
                        power.sensor_warmup_ms,
                        power.awake_budget_seconds,
                    );
                }
                // Persisted immediately: a config the Node is running but has
                // not stored would be silently forgotten by the next restart,
                // and the Hub would see no drift because the Node would
                // accept the retained republication again.
                if let Err(e) = self
                    .store
                    .mutate(|state| state.applied_config_version = Some(version))
                {
                    tracing::error!(error = %e, "could not persist the applied config version");
                }
                match self.status_publication(NodeStatusValue::Online, None) {
                    Ok(p) => vec![p],
                    Err(e) => {
                        tracing::error!(error = %e, "could not build the status after a config change");
                        Vec::new()
                    }
                }
            }
            ConfigOutcome::Rejected { error } => {
                // The previous configuration stays in force and the Node keeps
                // reporting the version it is actually running, so the Hub sees
                // drift rather than a silent acceptance, and the reason.
                tracing::warn!(?error, offered, "configuration invalid");
                self.refuse_config(offered, "invalid")
            }
            ConfigOutcome::IgnoredVersion { offered, applied } => {
                tracing::debug!(
                    offered,
                    applied,
                    "configuration ignored: not newer than the applied version"
                );
                Vec::new()
            }
        }
    }

    /// Keeps the previous configuration and reports the refusal in the next
    /// status (mqtt-v1 §5.7).
    fn refuse_config(&mut self, offered: u32, why: &str) -> Vec<Publication> {
        tracing::warn!(
            offered,
            applied = ?self.config.applied_version,
            why,
            "configuration refused; the previous one is retained"
        );
        self.config_rejected = Some(rhizo_mqtt_contract::payload::ConfigRejection {
            config_version: offered,
            reason: why.to_owned(),
        });
        match self.status_publication(NodeStatusValue::Online, None) {
            Ok(p) => vec![p],
            Err(e) => {
                tracing::error!(error = %e, "could not build the status after a refusal");
                Vec::new()
            }
        }
    }

    /// Whether the firmware of the board this simulator pretends to be would
    /// refuse this block (M13-057): a PAR address of a soil probe
    /// (`peripherals`), an open dose (`watering`), a pump range it does not
    /// have (`pump_limit`: the simulator has none, so it can only remove the
    /// pump), or no pins in the board's table (`resources`). The board
    /// `simulator` has no table and refuses nothing for resources.
    fn peripherals_refused(
        &self,
        p: rhizo_mqtt_contract::payload::PeripheralConfig,
    ) -> Option<&'static str> {
        use rhizo_board_resources::models::{Use, check};
        if !p.is_valid() {
            return Some("peripherals");
        }
        let has = |g: SensorGroup| self.capabilities.sensors().iter().any(|s| s.group == g);
        let soil: Vec<u8> = match p.soil {
            Some(a) => a.iter().copied().filter(|a| *a != 0).collect(),
            None => [(SensorGroup::Soil, 1u8), (SensorGroup::Soil2, 2)]
                .into_iter()
                .filter(|(g, _)| has(*g))
                .map(|(_, a)| a)
                .collect(),
        };
        let par = p.par.unwrap_or(u8::from(has(SensorGroup::Par)));
        if par != 0 && soil.contains(&par) {
            return Some("peripherals");
        }
        if p.pump_rate.is_some_and(|r| r != [0, 0]) {
            return Some("pump_limit");
        }
        let lights_now = self
            .capabilities
            .actuators()
            .iter()
            .filter(|a| a.kind == ActuatorKind::GrowLight)
            .filter_map(|a| {
                a.actuator_id
                    .as_str()
                    .strip_prefix("light-")?
                    .parse::<u8>()
                    .ok()
            })
            .fold(0u8, |m, c| m | (1 << (c.saturating_sub(1))));
        // The preview is the application itself, on a copy (MOD-12), and a
        // gauge the block fits, removes or moves is a hardware change as in
        // the firmware's `remote::next` (review P2).
        let mut after = self.capabilities.clone();
        let gauge_now = self
            .environment
            .gauge
            .as_ref()
            .map(|m| (m.key.as_str(), m.address));
        let gauge_changes = p.battery_gauge.is_some_and(|g| {
            let wanted = Self::gauge_key(g);
            match (wanted, gauge_now) {
                (None, None) => false,
                (Some(k), Some((now, address))) => {
                    k != now || (g.address != 0 && g.address != address)
                }
                _ => true,
            }
        });
        let changes = crate::components::apply_to(&mut after, p) || gauge_changes;
        if changes && (self.actuator_active || self.pump.is_running()) {
            return Some("watering");
        }
        let board = rhizo_board_resources::boards::by_id(&self.board)?;
        let mut uses: Vec<Use<'_>> = Vec::new();
        let mut add = |id: &'static str,
                       model: &'static str,
                       address: Option<u8>,
                       role: Option<&'static str>,
                       channel: Option<u8>| {
            uses.push(Use {
                id,
                model,
                address,
                channel,
                role,
            });
        };
        if !soil.is_empty() {
            add("soil", "sen0601", None, None, None);
        }
        let on = |field: Option<bool>, g: SensorGroup| field.unwrap_or(has(g));
        // The Boolean groups before the kits, as the firmware lists them.
        let (contacts, i2c): (Vec<_>, Vec<_>) = crate::components::SWITCHED
            .iter()
            .partition(|r| !matches!(r.group, SensorGroup::Air | SensorGroup::Lux));
        for row in contacts {
            if on((row.field)(&p), row.group) {
                add(row.use_id, row.model, None, row.role, None);
            }
        }
        let kits_now: Vec<u8> = self
            .capabilities
            .sensors()
            .iter()
            .filter(|s| s.group == SensorGroup::Kit0176)
            .filter_map(|s| {
                u8::from_str_radix(s.sensor_id.as_str().strip_prefix("scale-")?, 16).ok()
            })
            .collect();
        let kits = p
            .kit0176
            .map_or(kits_now, |k| k.into_iter().filter(|a| *a != 0).collect());
        for address in kits {
            let id = match address {
                0x64 => "scale-64",
                0x65 => "scale-65",
                0x66 => "scale-66",
                0x67 => "scale-67",
                _ => "scale-kit",
            };
            add(id, "kit0176", Some(address), None, None);
        }
        for row in i2c {
            if on((row.field)(&p), row.group) {
                add(row.use_id, row.model, None, row.role, None);
            }
        }
        if par != 0 {
            add("par", "sen0641", Some(par), None, None);
        }
        if let Some(oled) = p.oled.filter(|a| *a != 0) {
            add("oled", "sh1106", Some(oled), None, None);
        }
        // The gauge as the block leaves it, at its address (ADR-036).
        let gauge = match p.battery_gauge {
            Some(g) => Self::gauge_key(g).map(|k| {
                let a = (g.address != 0).then_some(g.address);
                (k, a)
            }),
            None => self.environment.gauge.as_ref().and_then(|m| {
                rhizo_board_resources::gauges::gauge(&m.key).map(|f| (f.key, Some(m.address)))
            }),
        };
        if let Some((key, address)) = gauge {
            add("gauge", key, address, None, None);
        }
        if self.capabilities.primary_actuator().is_some() && p.pump_rate != Some([0, 0]) {
            add("pump", "dfr0523", None, None, None);
        }
        let switch = p.pump_switch.unwrap_or_else(|| {
            self.capabilities
                .primary_actuator()
                .is_some_and(|a| a.supply_switch.is_some())
        });
        if switch {
            add("pump-switch", "dfr0457", None, Some("pump_switch"), None);
        }
        let mask = p.lights.unwrap_or(lights_now);
        for (i, id) in ["light-1", "light-2", "light-3", "light-4"]
            .into_iter()
            .enumerate()
        {
            if mask & (1 << i) != 0 {
                add(id, "dfr0457", None, None, u8::try_from(i + 1).ok());
            }
        }
        (!check(board.resources, &uses, false).found.is_empty()).then_some("resources")
    }

    /// Applies a `hub.time`.
    fn on_time(&mut self, payload: &[u8]) -> Vec<Publication> {
        let envelope = match self.decode::<HubTime>(payload, "hub.time") {
            Some(e) => e,
            None => return Vec::new(),
        };
        let now = self.monotonic.elapsed_ms();
        let was_synced = self.clock_synced();
        if !self.time_sync.apply(envelope.data, now) {
            tracing::debug!(
                offered_ms = envelope.data.hub_time_ms.0,
                last_applied_ms = ?self.time_sync.last_applied().map(|t| t.0),
                "hub.time ignored: not strictly newer than the last applied"
            );
            return Vec::new();
        }
        if was_synced {
            tracing::debug!(
                hub_time_ms = envelope.data.hub_time_ms.0,
                "wall clock synchronisation refreshed from the Hub"
            );
        } else {
            tracing::info!(
                hub_time_ms = envelope.data.hub_time_ms.0,
                "wall clock synchronised from the Hub"
            );
        }
        // Announce the transition rather than waiting for the next heartbeat:
        // `clock_synced` is what tells the Hub its commands will be accepted.
        if was_synced {
            return Vec::new();
        }
        match self.status_publication(NodeStatusValue::Online, None) {
            Ok(p) => vec![p],
            Err(e) => {
                tracing::error!(error = %e, "could not build the status after synchronising");
                Vec::new()
            }
        }
    }

    /// Decodes an inbound envelope, logging the typed reason on failure.
    ///
    /// A message whose *identity* is inconsistent is untrustworthy in its
    /// entirety and is rejected whole (protocol §10).
    /// Decodes an inbound command envelope.
    pub(crate) fn decode_command<T: serde::de::DeserializeOwned>(
        &self,
        payload: &[u8],
        kind: &'static str,
    ) -> Option<Envelope<T>> {
        self.decode(payload, kind)
    }

    /// Seals a `command.result`. Never retained - the flag comes from the topic.
    pub(crate) fn seal_result(
        &mut self,
        topic: Topic,
        result: CommandResult,
    ) -> Result<Publication, serde_json::Error> {
        let wall = self.wall_now();
        let synced = wall.is_some();
        self.identity.seal(topic, result, wall, synced)
    }

    pub(crate) fn decode<T: serde::de::DeserializeOwned>(
        &self,
        payload: &[u8],
        kind: &'static str,
    ) -> Option<Envelope<T>> {
        let envelope = match Envelope::<T>::from_json(payload) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(kind, reason = e.metric_reason(), "inbound message rejected");
                return None;
            }
        };
        if let Err(e) = envelope.check_identity(self.node_id()) {
            tracing::warn!(kind, reason = e.metric_reason(), "inbound message rejected");
            return None;
        }
        Some(envelope)
    }

    /// The Last Will and Testament, built **before** connecting.
    ///
    /// Setting a will after connecting silently does nothing, and the omission
    /// is invisible until a Node dies in a test.
    ///
    /// # Errors
    ///
    /// Returns a serialisation failure, which cannot happen for this payload.
    pub fn will(&mut self) -> Result<Publication, serde_json::Error> {
        let topic = Topic::Status(self.node_id().clone());
        let data = NodeStatus {
            status: NodeStatusValue::Offline,
            reason: Some(String::from("connection_lost")),
            ..self.status_skeleton()
        };
        self.identity.seal_will(topic, data)
    }

    /// Handles a successful connection: retained `status: online`.
    ///
    /// # Errors
    ///
    /// Returns a serialisation failure, which cannot happen for this payload.
    pub fn on_connected(&mut self) -> Result<Vec<Publication>, serde_json::Error> {
        self.connected = true;
        self.ota.mqtt_connects = self.ota.mqtt_connects.saturating_add(1);
        let isolated_ms = self.isolation.on_connected(self.monotonic.elapsed_ms());
        if isolated_ms > 0 {
            tracing::info!(isolated_ms, "reconnected after running alone");
        }
        // The Hub has control again, so the next isolation's first refusal is
        // always recorded, as the firmware's `IsolationDriver::on_hub_control`
        // does. Without this a refusal buffered before the first connect - and
        // acknowledged out of the buffer by its replay - silences the same
        // refusal in every later isolation, and the Hub never learns why
        // *that* isolation did not water.
        self.set_last_offline_refusal(None);
        let mut publications = vec![self.status_publication(NodeStatusValue::Online, None)?];
        // Flush the bounded ring, oldest first. A Node MUST NOT flush a
        // backlog beyond it (protocol §8 step 5) - the ring is the bound.
        let now = self.elapsed_ms();
        for batch in self.telemetry_ring.drain(now) {
            publications.push(self.telemetry_publication(batch)?);
        }
        // Republish any result that outlived a disconnect or a reboot. A result
        // is ledger data: the Hub's view of what happened to a plant depends on
        // it arriving eventually, not promptly.
        publications.extend(self.flush_results());
        // Replay buffered history, in `node_seq` order, ending with
        // `complete: true` (protocol §8 step 7).
        publications.extend(self.replay_publications());
        Ok(publications)
    }

    /// Handles a lost connection.
    ///
    /// Publishes nothing: the broker delivers the will. A Node that could
    /// publish its own `offline` on an *unclean* disconnect would not be a
    /// Node - that is precisely the case the will exists to cover.
    pub fn on_disconnected(&mut self) {
        self.isolation.on_disconnected(self.monotonic.elapsed_ms());
        self.connected = false;
    }

    /// The Node's own view of its connectivity (protocol §5.5).
    ///
    /// While isolated, `isolated_ms` is how long the current isolation has run.
    /// While connected it is how long the **most recent** isolation lasted -
    /// which is the only way the Hub can ever learn it, since a Node cannot
    /// publish while it is isolated. `mode` disambiguates the two, and the
    /// value is stable rather than reported once, so a lost status message does
    /// not lose the fact that a plant ran alone for six hours.
    #[must_use]
    pub fn connectivity(&self) -> Connectivity {
        self.isolation.connectivity(self.monotonic.elapsed_ms())
    }

    /// Applies an `event.ack` (protocol §5.13).
    ///
    /// Deletion is the *last* step and happens in one persisted mutation, so a
    /// crash between "decided to delete" and "wrote the file" leaves the events
    /// still buffered. Replaying history the Hub already has costs bandwidth;
    /// deleting history it does not have loses it for ever.
    fn on_event_ack(&mut self, payload: &[u8]) -> Vec<Publication> {
        let Some(envelope) = self.decode::<EventAck>(payload, "event.ack") else {
            return Vec::new();
        };
        let ack = envelope.data;

        // An acknowledgement names the boot whose replay it covers. A delayed
        // one from a previous run says nothing about the history this run is
        // holding - sequences continue across boots, so a stale acknowledgement
        // would silently cover events buffered since. Refuse it.
        if ack.boot_id != self.identity.boot_id() {
            tracing::warn!(
                acked_boot = %ack.boot_id,
                this_boot = %self.identity.boot_id(),
                "ignoring an acknowledgement for another boot"
            );
            return Vec::new();
        }

        let outcome = match self
            .store
            .mutate(|state| state.offline_events.acknowledge(ack.through_node_seq))
        {
            Ok(outcome) => outcome,
            Err(e) => {
                tracing::error!(error = %e, "could not persist the acknowledgement; history is kept");
                return Vec::new();
            }
        };
        match outcome {
            AckOutcome::Applied {
                through_seq,
                removed,
            } => tracing::info!(through_seq, removed, "replay acknowledged"),
            AckOutcome::NotNewer { through_seq } => tracing::debug!(
                through_seq,
                applied = ?self.store.state().offline_events.pending_ack_through_seq,
                "acknowledgement is not newer; ignored"
            ),
            AckOutcome::BeyondKnown {
                through_seq,
                highest,
            } => tracing::error!(
                through_seq,
                highest,
                "refusing an acknowledgement beyond any sequence this Node issued; \
                 nothing was deleted"
            ),
        }
        self.last_ack_outcome = Some(outcome);
        Vec::new()
    }

    /// This boot's `boot_id`.
    ///
    /// An acknowledgement names the boot it covers, so a caller has to be able
    /// to see which boot is current.
    #[must_use]
    pub const fn boot_id(&self) -> BootId {
        self.identity.boot_id()
    }

    /// The outcome of the most recent `event.ack`, for tests and diagnostics.
    #[must_use]
    pub const fn last_ack_outcome(&self) -> Option<AckOutcome> {
        self.last_ack_outcome
    }

    /// The sequence acknowledged through, if any.
    #[must_use]
    pub const fn acknowledged_through(&self) -> Option<u64> {
        self.store.state().offline_events.pending_ack_through_seq
    }

    /// Buffers a Node event, giving it its one and only `event_id`.
    ///
    /// The id is drawn **here**, at buffering time, and every replay reuses it.
    /// Generating it at publish time instead would give the Hub a different id
    /// for the same event on each replay, defeating deduplication and creating
    /// duplicate watering history - SAFETY-016's central failure.
    ///
    /// M2 produces the events it genuinely has: policy activation, and the
    /// lockout a persistent-state fault imposes. Autonomous outcomes arrive with
    /// the evaluator in M6-019 and go through this same method.
    pub fn record_event(
        &mut self,
        tier: EventTier,
        kind: EventKind,
        detail: EventDetail,
    ) -> Buffered {
        let wall = self.wall_now();
        let event_id = EventId::from_uuid(self.identity.next_uuid(wall));
        let monotonic_ms = self.monotonic.elapsed_ms();
        let outcome = self.store.mutate(|state| {
            state
                .offline_events
                .push(event_id, tier, kind, monotonic_ms, wall, detail)
        });
        match outcome {
            Ok(buffered) => {
                if let Buffered::Evicted {
                    lost_seq,
                    lost_tier,
                    ..
                } = buffered
                {
                    tracing::warn!(
                        lost_seq,
                        ?lost_tier,
                        "buffered history evicted; the loss is recorded as a gap"
                    );
                }
                buffered
            }
            Err(e) => {
                tracing::error!(error = %e, "could not persist a buffered event");
                Buffered::Stored { node_seq: 0 }
            }
        }
    }

    /// The highest `node_seq` this Node has ever allocated.
    ///
    /// The ceiling an acknowledgement may not exceed (protocol §5.13).
    #[must_use]
    pub const fn highest_allocated_seq(&self) -> Option<u64> {
        self.store.state().offline_events.highest_allocated_seq()
    }

    /// The ids a replay would carry, in order.
    ///
    /// These are fixed at buffering time and must be identical across replays;
    /// that is what lets the Hub deduplicate (SAFETY-016).
    #[must_use]
    pub fn buffered_event_ids(&self) -> Vec<EventId> {
        self.store
            .state()
            .offline_events
            .replay_events()
            .iter()
            .map(|e| e.event_id)
            .collect()
    }

    /// How many events are waiting to be replayed.
    #[must_use]
    pub fn buffered_events(&self) -> usize {
        self.store.state().offline_events.replay_events().len()
    }

    /// Discards history the Hub has acknowledged.
    ///
    /// The same path `event.ack` takes, minus the wire decode, so a test and the
    /// protocol cannot diverge about what an acknowledgement does.
    pub fn acknowledge_events(&mut self, through_seq: u64) -> AckOutcome {
        let outcome = self
            .store
            .mutate(|state| state.offline_events.acknowledge(through_seq))
            .unwrap_or(AckOutcome::NotNewer { through_seq });
        self.last_ack_outcome = Some(outcome);
        outcome
    }

    /// Builds the replay publications for a reconnection.
    ///
    /// Always at least one batch, and the last always carries `complete: true`:
    /// the Hub holds every plant on a reconnecting Node in `Uncertain` until
    /// it sees that flag, so a Node with nothing to say still has to say so
    /// (protocol §5.4, SAFETY-016).
    fn replay_publications(&mut self) -> Vec<Publication> {
        // Seal any still-growing gap first: once a marker is sent its range can
        // never change again, because the Hub deduplicates on `event_id` and
        // would keep the first version for ever.
        if let Err(e) = self.store.mutate(|state| state.offline_events.seal_gap()) {
            tracing::error!(error = %e, "could not seal the pending history gap");
        }
        let batches = self
            .store
            .state()
            .offline_events
            .replay_batches(crate::buffer::REPLAY_BATCH);
        let topic = Topic::Events(self.node_id().clone());
        let mut publications = Vec::new();
        for batch in batches {
            let wall = self.wall_now();
            let synced = wall.is_some();
            match self.identity.seal(topic.clone(), batch, wall, synced) {
                Ok(publication) => publications.push(publication),
                Err(e) => tracing::error!(error = %e, "could not encode a replay batch"),
            }
        }
        publications
    }

    /// Per-kind last readings, with their monotonic ages.
    #[must_use]
    pub const fn recent_samples(&self) -> &RecentSamples {
        &self.recent_samples
    }

    /// The leak reading, or `None` when this Node has no leak sensor.
    ///
    /// `None` rather than `Clear`: a Node with no leak sensor has no evidence
    /// the tray is dry, and the difference is the whole of SAFETY-012.
    #[must_use]
    pub fn leak_reading(&self) -> Option<LeakState> {
        self.samples_kind(&MeasurementKind::LeakState)
            .then(|| self.environment.tank.leak())
    }

    /// The reservoir level, or `None` when this Node has no level sensor.
    #[must_use]
    pub fn tank_reading(&self) -> Option<f32> {
        self.samples_kind(&MeasurementKind::TankLevel)
            .then(|| self.environment.tank.true_percent() as f32)
    }

    /// Whether the actuator reports healthy, or `None` when there is none.
    #[must_use]
    pub fn pump_health(&self) -> Option<bool> {
        self.capabilities
            .primary_actuator()
            .map(|_| !self.actuator_faulted && self.config.pump.enabled)
    }

    /// Whether the Node believes it is alone (connectivity mode C).
    #[must_use]
    pub const fn is_isolated(&self) -> bool {
        self.isolation.is_isolated()
    }

    /// Handles a deliberate stop: `status: offline` with `reason: "shutdown"`,
    /// so an operator can tell "I stopped it" from "it died".
    ///
    /// # Errors
    ///
    /// Returns a serialisation failure, which cannot happen for this payload.
    pub fn on_shutdown(&mut self) -> Result<Vec<Publication>, serde_json::Error> {
        let publication =
            self.status_publication(NodeStatusValue::Offline, Some(String::from("shutdown")))?;
        self.connected = false;
        Ok(vec![publication])
    }

    /// Builds a `node.status` publication and records that it happened.
    pub(crate) fn status_publication(
        &mut self,
        status: NodeStatusValue,
        reason: Option<String>,
    ) -> Result<Publication, serde_json::Error> {
        let topic = Topic::Status(self.node_id().clone());
        let data = NodeStatus {
            status,
            reason,
            ..self.status_skeleton()
        };
        let now = self.monotonic.elapsed_ms();
        // Use the public trust decision, not the raw synchroniser state.  The
        // `clock-unsync` fault deliberately makes an otherwise fresh clock
        // untrustworthy, and the retained status is what lets the Hub enforce
        // that fact before it sends a command.
        let synced = self.clock_synced();
        // `node_time_ms` is present only while synchronised, which is also
        // what makes `message_id` a UUIDv7 rather than a v4 (protocol §4).
        let wall = synced.then(|| self.time_sync.synced_now_ms(now)).flatten();
        self.last_status_ms = now;
        self.last_reported_sync = synced;
        self.identity.seal(topic, data, wall, synced)
    }

    /// The status this Node would publish now.
    #[must_use]
    pub fn status_now(&self) -> NodeStatus {
        self.status_skeleton()
    }

    /// The status fields every publication shares.
    ///
    /// `limits` reports the compile-time hard limits for observability.
    /// **Reporting is one-way**: no message can change them (SAFETY-007), which
    /// is why they are read straight from the contract crate's constants rather
    /// than from any field the Node holds.
    fn status_skeleton(&self) -> NodeStatus {
        let component = crate::components::component_faults(&self.faults);
        let (unplugged, rain_unplugged, scale_unplugged) = (
            component.soil_unplugged,
            component.rain_unplugged,
            component.scale_unplugged,
        );
        let gone = move |spec: &crate::capabilities::SensorSpec| {
            (unplugged && spec.group == SensorGroup::Soil)
                || (rain_unplugged && spec.group == SensorGroup::Rain)
                || (scale_unplugged && is_scale(spec.group))
        };
        let mut capabilities = self
            .capabilities
            .declaration(|spec| if gone(spec) { (false, 1) } else { (true, 0) });
        for (sensor, spec) in capabilities
            .sensors
            .iter_mut()
            .zip(self.capabilities.sensors())
        {
            sensor.present = !gone(spec);
        }
        let has_pump = self.capabilities.primary_actuator().is_some();
        let mut commands = Vec::new();
        if has_pump {
            commands.extend(["water".to_owned(), "calibrate".to_owned()]);
        }
        if capabilities
            .actuators
            .iter()
            .any(|a| a.kind == ActuatorKind::GrowLight)
        {
            commands.push("light".to_owned());
        }
        if self
            .capabilities
            .sensors()
            .iter()
            .any(|s| s.group == SensorGroup::Weight)
        {
            commands.push("tare".to_owned());
        }
        // Monitoring-only peripherals can be switched by `node.config`.
        commands.push(rhizo_mqtt_contract::payload::PERIPHERALS_FEATURE.to_owned());
        commands.push(rhizo_mqtt_contract::payload::HARDWARE_FEATURE.to_owned());
        commands.push(rhizo_mqtt_contract::payload::GAUGE_FEATURE.to_owned());
        // Updates, rollback and diagnostics, where the board has two slots.
        if !matches!(self.board.as_str(), "pico2w" | "simulator") {
            commands.push("manage".to_owned());
        }
        let manifest = !self.no_manifest;
        if !manifest {
            for sensor in &mut capabilities.sensors {
                sensor.hardware = ComponentHardware::default();
            }
            for actuator in &mut capabilities.actuators {
                actuator.hardware = ComponentHardware::default();
            }
        }
        let delivered = self.delivered_today_ml();
        let camera_fault = self.faults.is_enabled("camera-fault");
        if let Some(cam) = &self.camera {
            capabilities.cameras.push(cam.capability(camera_fault));
            commands.push("camera".to_owned());
        }
        let cameras = self
            .camera
            .as_ref()
            .map(|c| vec![c.status(self.wall_now().map(|w| w.0))]);
        NodeStatus {
            boot_generation: self.store.state().boot_count,
            status: NodeStatusValue::Online,
            reason: None,
            firmware_version: Some(self.ota.image().version),
            protocol_version: Some(PROTOCOL_VERSION),
            applied_config_version: self.config.applied_version,
            uptime_ms: Some(self.monotonic.elapsed_ms()),
            free_heap_bytes: Some(SIMULATED_FREE_HEAP_BYTES),
            rssi_dbm: Some(SIMULATED_RSSI_DBM),
            applied_policy_versions: self.store.state().applied_policy_versions.clone(),
            connectivity: Some(self.connectivity()),
            // A mains Node declares nothing at all, which is byte-for-byte
            // what every pre-ADR-018 Node published.
            power: self
                .power
                .status(Some(self.environment.battery.sample_millivolts()))
                .map(Box::new),
            capabilities,
            limits: Some(ReportedLimits {
                max_run_seconds: FIRMWARE_MAX_RUN_SECONDS,
                max_ml_per_run: FIRMWARE_MAX_ML_PER_RUN,
                max_daily_ml: FIRMWARE_MAX_DAILY_ML,
            }),
            hardware: manifest.then(|| {
                Box::new(HardwareInfo {
                    manifest_version: MANIFEST_VERSION,
                    board: self.board.clone(),
                    board_revision: None,
                    chip: sim_chip(&self.board).to_owned(),
                    chip_revision: None,
                    // Like the real boards: the Pico firmware cannot sleep.
                    power_modes: Some(if self.board == "pico2w" {
                        vec![PowerMode::AlwaysOn]
                    } else {
                        vec![PowerMode::AlwaysOn, PowerMode::Battery]
                    }),
                    // Nothing real to measure here, so nothing is claimed.
                    flash_bytes: None,
                    heap_bytes: None,
                    sleep_limits: (self.board != "pico2w" && !self.no_service_window)
                        .then(hub_limits::sleep_limits),
                    simulated: true,
                })
            }),
            // What the firmware of the named board would say. The Pico and the
            // simulator itself have no second slot.
            firmware: manifest.then(|| {
                let two = !matches!(self.board.as_str(), "pico2w" | "simulator");
                Box::new(FirmwareInfo {
                    update: if two {
                        UpdateSupport::TwoSlot
                    } else {
                        UpdateSupport::None
                    },
                    active_slot: two.then(|| self.ota.active_slot().to_owned()),
                    slots: Vec::new(),
                    release: Some(self.ota.release()),
                    security_epoch: Some(self.ota.security_epoch()),
                    git_commit: None,
                    built_at: None,
                    update_client: two
                        .then_some(rhizo_mqtt_contract::payload::UpdateClient::SignedV1),
                    pending_verify: self.ota.pending_verify(),
                })
            }),
            commands: manifest.then_some(commands),
            water_usage: (manifest && has_pump).then(|| WaterUsage {
                delivered_24h_ml: delivered,
                remaining_ml: (FIRMWARE_MAX_DAILY_ML - delivered).max(0.0),
                // It takes any rate the contract allows: 0.1 to 100 ml/s.
                pump_rate_ml_per_min: Some([6, 6000]),
            }),
            pump_blocks: if manifest { self.pump_blocks() } else { None },
            memory: None,
            cameras,
            update: self.ota.report(),
            config_rejected: self.config_rejected.clone(),
        }
    }
}

/// Convenience for tests and for the driver: the typed decode error a payload
/// produced, without needing the payload type.
#[must_use]
pub fn decode_reason(error: &DecodeError) -> &'static str {
    error.metric_reason()
}

/// The chip a simulated board stands for, as its firmware would report it.
fn sim_chip(board: &str) -> &'static str {
    match board {
        "devkitm1" => "esp32c3",
        "pico2w" => "rp2350",
        b if b.contains("esp32c6") => "esp32c6",
        b if b.contains("esp32s3") => "esp32s3",
        _ => "simulator",
    }
}

/// Firmware updates, rollback and diagnostics (M13-027, `ota.rs`).
impl Node {
    fn persist_ota(&mut self) {
        let (slots, record) = self.ota.persisted();
        if let Err(e) = self.store.mutate(|state| {
            state.firmware_slots = slots;
            state.ota_record = record;
        }) {
            tracing::error!(error = %e, "the update record could not be written");
        }
    }

    fn online_status(&mut self) -> Vec<Publication> {
        if !self.connected {
            return Vec::new();
        }
        self.status_publication(NodeStatusValue::Online, None)
            .map(|p| vec![p])
            .unwrap_or_default()
    }

    /// Restarts for an update, a rollback or a failed self-test, and lets the
    /// trial run its course otherwise. `None` means carry on with the tick.
    fn step_ota(&mut self) -> Option<Vec<Publication>> {
        if self.ota.restart_due {
            tracing::warn!("restarting into the selected firmware image");
            self.persist_ota();
            self.restart();
            return Some(Vec::new());
        }
        if self.ota.on_trial() && self.faults.is_enabled("ota-crash") {
            tracing::warn!("ota-crash: the new image stops before it confirms");
            self.restart();
            return Some(Vec::new());
        }
        let health = rhizo_firmware::update::Health {
            state_ok: self.store.fault().is_none(),
            mqtt_connected: self.connected,
            hub_time: self.clock_synced() && !self.faults.is_enabled("ota-trial-fail"),
        };
        let (changed, restart) =
            self.ota
                .tick(self.wall_now(), self.monotonic.elapsed_ms(), health);
        if changed {
            self.persist_ota();
        }
        if restart {
            self.restart();
            return Some(Vec::new());
        }
        changed
            .then(|| self.online_status())
            .filter(|p| !p.is_empty())
    }

    /// Handles `command.manage`: the decision is the shared updater's.
    pub(crate) fn on_manage(&mut self, payload: &[u8]) -> Vec<Publication> {
        let Ok(envelope) = rhizo_mqtt_contract::Envelope::<
            rhizo_mqtt_contract::payload::ManageCommand,
        >::from_json(payload) else {
            return Vec::new();
        };
        let activity = rhizo_firmware::update::Activity {
            pump_on: self.pump.is_running(),
            dose_open: self.store.state().in_flight_dose.is_some(),
        };
        let faults = (
            self.faults.is_enabled("ota-interrupt"),
            self.faults.is_enabled("ota-corrupt"),
        );
        let authority = self.download_authority(&envelope.data);
        let decision = self.ota.command(
            &envelope.data,
            self.wall_now(),
            self.monotonic.elapsed_ms(),
            activity,
            authority,
            faults,
        );
        self.persist_ota();
        // Not the decision itself: a download carries the bearer token.
        tracing::info!(action = ?envelope.data.action, "management command");
        match decision {
            rhizo_firmware::update::Decision::Diagnostics => {
                let mut out = self.online_status();
                out.extend(self.diagnostics_publication(envelope.data.command_id));
                out
            }
            _ => self.online_status(),
        }
    }

    /// `host:port` of the Hub's download listener: the broker's host, unless
    /// `--download-host` names another (the Hub and the broker are separate
    /// containers in Compose).
    fn download_authority(&self, cmd: &rhizo_mqtt_contract::payload::ManageCommand) -> String {
        let port = cmd.update.as_ref().map_or(0, |d| d.port);
        let host = self.settings.download_host.clone().unwrap_or_else(|| {
            let rest = self
                .settings
                .broker
                .split("://")
                .nth(1)
                .unwrap_or("localhost");
            rest.rsplit_once(':').map_or(rest, |(h, _)| h).to_owned()
        });
        format!("{host}:{port}")
    }

    /// The downloads queued since the last call, for the run loop.
    pub fn take_firmware_downloads(&mut self) -> Vec<crate::ota::DownloadJob> {
        self.ota.take_jobs()
    }

    /// The run loop reports how a download ended.
    pub fn firmware_download_done(
        &mut self,
        outcome: crate::ota::DownloadOutcome,
    ) -> Vec<Publication> {
        let board = self.board.clone();
        self.ota.download_done(
            outcome,
            &board,
            sim_chip(&board),
            self.monotonic.elapsed_ms(),
        );
        self.persist_ota();
        self.online_status()
    }

    fn diagnostics_publication(
        &mut self,
        command_id: rhizo_mqtt_contract::CommandId,
    ) -> Option<Publication> {
        let mono = self.monotonic.elapsed_ms();
        let (logs, logs_dropped) = self.ota.log.take();
        let image = self.ota.image();
        let components = self
            .capabilities
            .declaration(|_| (true, 0))
            .sensors
            .iter()
            .filter(|s| {
                !s.healthy || s.errors > 0 || self.soil_bus.contains_key(s.sensor_id.as_str())
            })
            .map(|s| rhizo_mqtt_contract::payload::ComponentHealth {
                id: s.sensor_id.as_str().to_owned(),
                healthy: s.healthy,
                errors: s.errors,
                bus: self.soil_bus.get(s.sensor_id.as_str()).copied(),
            })
            .collect();
        // What answers on the simulated I2C bus: the declared I2C parts, at
        // their addresses, and nothing while the pump runs (as the firmware).
        let i2c_found = (!self.actuator_active && !self.pump.is_running()).then(|| {
            let mut found: Vec<u8> = self
                .capabilities
                .sensors()
                .iter()
                .filter_map(|s| crate::components::i2c_address(s.group))
                .collect();
            found.sort_unstable();
            found.dedup();
            found
        });
        let data = rhizo_mqtt_contract::payload::NodeDiagnostics {
            i2c_found,
            command_id,
            firmware_version: image.version,
            release: image.release,
            git_commit: None,
            built_at: None,
            active_slot: Some(self.ota.active_slot()),
            uptime_ms: mono,
            reset_reason: Some(
                if self.store.state().boot_count > 1 {
                    "software"
                } else {
                    "power_on"
                }
                .to_owned(),
            ),
            last_panic: None,
            boot_generation: Some(self.store.state().boot_count),
            free_heap_bytes: Some(SIMULATED_FREE_HEAP_BYTES),
            min_free_heap_bytes: Some(SIMULATED_FREE_HEAP_BYTES),
            rssi_dbm: Some(SIMULATED_RSSI_DBM),
            mqtt_connects: Some(self.ota.mqtt_connects),
            ip_address: None,
            clock_synced: self.clock_synced(),
            log_level: self.ota.level.level(mono),
            components,
            update: self.ota.report().map(|r| *r),
            logs,
            logs_dropped,
        };
        let topic = Topic::Diagnostics(self.node_id().clone());
        self.seal_now(topic, data)
    }

    /// Whether an update keeps the pump disabled now.
    #[must_use]
    pub fn firmware_update_blocks_pump(&self) -> bool {
        self.ota.blocks_pump()
    }
}

/// Whether a sensor group is a scale component.
const fn is_scale(group: SensorGroup) -> bool {
    matches!(
        group,
        SensorGroup::Scale | SensorGroup::ScaleB | SensorGroup::Kit0176
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Fault;
    use crate::testutil::cli;
    use rhizo_mqtt_contract::payload::{PumpConfig, SensorConfig, TankConfig};
    use rhizo_mqtt_contract::{MessageId, UtcMillis};
    use uuid::Uuid;

    fn decode(p: &Publication) -> Envelope<NodeStatus> {
        let decoded = Envelope::<NodeStatus>::from_json(p.payload.as_bytes()).unwrap();
        decoded.check_topic(&p.topic).unwrap();
        decoded
    }

    /// A tick now yields telemetry and actuator state as well as status, so a
    /// test about the status schedule has to look only at status.
    fn statuses(published: &[Publication]) -> Vec<Envelope<NodeStatus>> {
        published
            .iter()
            .filter(|p| matches!(p.topic, Topic::Status(_)))
            .map(decode)
            .collect()
    }

    fn status_count(published: &[Publication]) -> usize {
        statuses(published).len()
    }

    fn telemetry(published: &[Publication]) -> Vec<Envelope<TelemetryBatch>> {
        published
            .iter()
            .filter(|p| matches!(p.topic, Topic::Telemetry(_)))
            .map(|p| {
                let decoded = Envelope::<TelemetryBatch>::from_json(p.payload.as_bytes()).unwrap();
                decoded.check_topic(&p.topic).unwrap();
                decoded
            })
            .collect()
    }

    /// MOD-12: the refusal check previews exactly what applying a block
    /// does, so preview and application cannot drift apart.
    #[test]
    fn the_preview_is_the_application() {
        use rhizo_mqtt_contract::payload::PeripheralConfig;
        let blocks = [
            PeripheralConfig {
                sht45: Some(true),
                veml7700: Some(true),
                ..PeripheralConfig::default()
            },
            PeripheralConfig {
                par: Some(12),
                oled: Some(0x3C),
                rain: Some(true),
                ..PeripheralConfig::default()
            },
            PeripheralConfig {
                scale: Some(true),
                scale_channel_b: Some(true),
                lights: Some(0b11),
                ..PeripheralConfig::default()
            },
            PeripheralConfig {
                scale: Some(false),
                tank: Some(false),
                leak: Some(true),
                ..PeripheralConfig::default()
            },
        ];
        let mut node = Node::new(&cli(&[]));
        for p in blocks {
            let mut preview = node.capabilities.clone();
            let changes = crate::components::apply_to(&mut preview, p);
            let before = node.capabilities.clone();
            node.apply_peripherals(p);
            assert_eq!(node.capabilities, preview, "{p:?}");
            assert_eq!(changes, node.capabilities != before, "{p:?}");
        }
    }

    /// Review P2: a block that only fits a fuel gauge is a hardware change
    /// too, so it is refused while a dose runs, as the firmware refuses it; the
    /// same gauge again is not a change.
    #[test]
    fn a_gauge_change_during_a_dose_is_refused() {
        use rhizo_mqtt_contract::payload::{GaugeConfig, GaugeDriver, PeripheralConfig};
        let mut node = Node::new(&cli(&[]));
        node.actuator_active = true;
        let max = PeripheralConfig {
            battery_gauge: Some(GaugeConfig {
                driver: GaugeDriver::Max17043,
                ..GaugeConfig::default()
            }),
            ..PeripheralConfig::default()
        };
        assert_eq!(node.peripherals_refused(max), Some("watering"));
        node.actuator_active = false;
        node.apply_peripherals(max);
        node.actuator_active = true;
        assert_ne!(node.peripherals_refused(max), Some("watering"));
        let none = PeripheralConfig {
            battery_gauge: Some(GaugeConfig::default()),
            ..PeripheralConfig::default()
        };
        assert_eq!(node.peripherals_refused(none), Some("watering"));
    }

    /// Like the firmware (`remote::next`), any change of declared hardware is
    /// refused while a dose runs, a PAR readdress included, which the old
    /// preview missed.
    #[test]
    fn a_hardware_change_during_a_dose_is_refused() {
        use rhizo_mqtt_contract::payload::PeripheralConfig;
        let mut node = Node::new(&cli(&[]));
        node.apply_peripherals(PeripheralConfig {
            par: Some(10),
            ..PeripheralConfig::default()
        });
        node.actuator_active = true;
        let readdress = PeripheralConfig {
            par: Some(12),
            ..PeripheralConfig::default()
        };
        assert_eq!(node.peripherals_refused(readdress), Some("watering"));
        let same = PeripheralConfig {
            par: Some(10),
            ..PeripheralConfig::default()
        };
        assert_ne!(node.peripherals_refused(same), Some("watering"));
    }

    fn connected(args: &[&str]) -> Node {
        let mut node = Node::new(&cli(args));
        node.on_connected().unwrap();
        node
    }

    fn config_payload(node_id: &str, version: u32, interval: u32) -> Vec<u8> {
        envelope_payload(
            node_id,
            "node.config",
            serde_json::to_value(NodeConfig {
                config_version: version,
                telemetry_interval_seconds: interval,
                pump: PumpConfig {
                    ml_per_second: 8.2,
                    enabled: true,
                    run_limit_seconds: None,
                    cooldown_seconds: None,
                },
                tank: TankConfig { min_percent: 15.0 },
                sensors: SensorConfig::default(),
                power: None,
                peripherals: None,
            })
            .unwrap(),
        )
    }

    fn time_payload(node_id: &str, hub_time_ms: i64) -> Vec<u8> {
        envelope_payload(
            node_id,
            "hub.time",
            serde_json::json!({ "hub_time_ms": hub_time_ms }),
        )
    }

    fn envelope_payload(node_id: &str, kind: &str, data: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "v": 1,
            "kind": kind,
            "message_id": MessageId::from_uuid(Uuid::nil()),
            "node_id": node_id,
            "data": data,
        }))
        .unwrap()
    }

    fn config_topic() -> Topic {
        Topic::Config(NodeId::parse("node-01").unwrap())
    }

    fn time_topic() -> Topic {
        Topic::Time(NodeId::parse("node-01").unwrap())
    }

    // ---------------------------------------------------------- connection

    /// PRD 210: a power bank that switches off under a sleeping Node leaves it
    /// silent; restoring power is a cold boot, and the plant kept drying.
    #[test]
    fn a_power_bank_that_switches_off_in_deep_sleep_silences_the_node_until_restored() {
        let mut node = connected(&[
            "--power-mode",
            "battery",
            "--wake-interval-seconds",
            "600",
            "--awake-budget-seconds",
            "5",
            "--no-service-window",
            "--power-bank-wh",
            "37",
            "--power-bank-auto-off-ma",
            "50",
            "--power-bank-auto-off-seconds",
            "60",
        ]);
        let boots = node.store().state().boot_count;
        let mut slept = false;
        for _ in 0..600 {
            node.tick(1_000);
            if node.is_sleeping() {
                slept = true;
                break;
            }
        }
        assert!(slept, "the Node went to sleep");
        let _ = node.take_sleep_notice();
        let before = node.environment().soil.true_vwc();
        for _ in 0..30 {
            assert!(node.tick(60_000).is_empty());
        }
        assert!(
            node.powered_off(),
            "6 mA asleep is below the 50 mA switch-off current"
        );
        assert!(node.is_isolated_by_fault());
        assert!(
            node.is_sleeping(),
            "no timer runs without power, so it never wakes"
        );
        assert!(
            node.environment().soil.true_vwc() < before,
            "the plant goes on drying"
        );
        node.power_bank_mut().unwrap().restore(false);
        node.tick(1_000);
        assert!(!node.powered_off() && !node.is_sleeping());
        assert_eq!(
            node.store().state().boot_count,
            boots + 1,
            "power back is a cold boot"
        );
        assert!(node.take_restart_notice());
    }

    /// ADR-036: a DFR0528 V1.1 cuts its output below 5 % and the Node goes
    /// dark; it comes back only after the button at 7 %, as a cold boot.
    #[test]
    fn a_ups_hat_cut_off_silences_the_node_until_its_restart() {
        let mut node = connected(&[
            "--battery-gauge",
            "dfr0528",
            "--gauge-capacity-mah",
            "1000",
            "--gauge-percent",
            "5.2",
            "--gauge-version",
            "17",
        ]);
        let boots = node.store().state().boot_count;
        let kinds: Vec<String> = node
            .capabilities()
            .sensors()
            .iter()
            .find(|s| s.sensor_id.as_str() == "gauge-0")
            .unwrap()
            .kinds
            .iter()
            .map(|k| k.as_str().to_owned())
            .collect();
        assert_eq!(
            kinds,
            ["battery_voltage", "battery_percent", "battery_gauge_event"]
        );
        for _ in 0..240 {
            node.tick(1_000);
        }
        assert!(node.powered_off(), "60 mA for 4 minutes takes it under 5 %");
        assert!(node.is_isolated_by_fault());
        assert!(node.tick(1_000).is_empty());
        let g = node.gauge_mut().unwrap();
        g.charger_ma = 500.0;
        assert!(!g.press_button(), "not before 7 %");
        node.tick(240_000);
        assert!(node.gauge_mut().unwrap().press_button());
        node.tick(1_000);
        assert!(!node.powered_off());
        assert_eq!(node.store().state().boot_count, boots + 1, "a cold boot");
    }

    /// ADR-036: a gauge fitted by configuration reports every reading its
    /// family has, current included, and no reading it lacks.
    #[test]
    fn a_gauge_fitted_by_configuration_publishes_its_readings() {
        let mut node = connected(&[]);
        node.apply_gauge(rhizo_mqtt_contract::payload::GaugeConfig {
            driver: rhizo_mqtt_contract::payload::GaugeDriver::Bq27441,
            chem_id: 0x0128,
            ..Default::default()
        });
        let batch = (0..100)
            .find_map(|_| telemetry(&node.tick(10_000)).into_iter().next())
            .unwrap()
            .data;
        let gauge: Vec<_> = batch
            .samples
            .iter()
            .filter(|s| {
                s.sensor_id
                    .as_ref()
                    .is_some_and(|i| i.as_str() == "gauge-0")
            })
            .collect();
        assert_eq!(gauge.len(), 9, "{gauge:?}");
        let current = gauge
            .iter()
            .find(|s| s.kind == MeasurementKind::BatteryCurrent)
            .unwrap();
        assert!(current.value.is_some(), "{current:?}");
        assert_eq!(current.quality, rhizo_mqtt_contract::payload::Quality::Ok);
    }

    /// ADR-036: a DFR0528 on the VEML7700's 0x10 is refused, as the firmware
    /// refuses it; moved to 0x11 it shares the bus.
    #[test]
    fn a_dfr0528_shares_the_bus_with_a_veml7700_only_off_0x10() {
        use rhizo_mqtt_contract::payload::{GaugeConfig, GaugeDriver, PeripheralConfig};
        let node = connected(&["--board", "devkitm1"]);
        let block = |address| PeripheralConfig {
            veml7700: Some(true),
            battery_gauge: Some(GaugeConfig {
                driver: GaugeDriver::Dfr0528,
                address,
                ..GaugeConfig::default()
            }),
            ..PeripheralConfig::default()
        };
        assert_eq!(node.peripherals_refused(block(0)), Some("resources"));
        assert_eq!(node.peripherals_refused(block(0x11)), None);
    }

    /// ADR-036: the Hub fits, changes and removes a gauge by configuration,
    /// and the pack stays the same battery.
    #[test]
    fn a_gauge_set_by_configuration_keeps_its_pack() {
        let mut node = connected(&["--battery-gauge", "max17043", "--gauge-percent", "64"]);
        let gauge = rhizo_mqtt_contract::payload::GaugeConfig {
            driver: rhizo_mqtt_contract::payload::GaugeDriver::Bq27441,
            chem_id: 0x0128,
            design_capacity_mah: 5000,
            ..Default::default()
        };
        node.apply_gauge(gauge);
        assert_eq!(node.capabilities().gauge(), Some("bq27441-g1a"));
        let g = node.gauge_mut().unwrap();
        assert!((g.percent() - 64.0).abs() < 0.5, "the same battery");
        assert_eq!(g.take_event(), 2, "configured");
        node.apply_gauge(rhizo_mqtt_contract::payload::GaugeConfig::default());
        assert!(node.capabilities().gauge().is_none() && node.gauge_mut().is_none());
    }

    /// PRD 210: the power mode the Hub set survives a cold boot, as the
    /// firmware's stored configuration does. Before, a reboot fell back to the
    /// command line's always-on while reporting the configuration as applied.
    #[test]
    fn the_power_mode_the_hub_set_survives_a_restart() {
        let state = crate::testutil::scratch_state_file();
        let path = state.display().to_string();
        let mut node = connected(&["--state-file", path.as_str(), "--no-service-window"]);
        let mut config: serde_json::Value =
            serde_json::from_slice(&config_payload("node-01", 4, 300)).unwrap();
        config["data"]["pump"]["enabled"] = serde_json::json!(false);
        config["data"]["power"] =
            serde_json::json!({"mode": "battery", "wake_interval_seconds": 900});
        node.on_message(&config_topic(), config.to_string().as_bytes());
        assert!(node.power_state().is_battery());
        node.restart();
        assert!(
            node.power_state().is_battery(),
            "still battery after the reboot"
        );
        assert_eq!(node.power_state().wake_interval_seconds(), 900);
    }

    #[test]
    fn a_depleted_power_bank_stops_an_always_on_node() {
        let mut node = connected(&[
            "--power-bank-wh",
            "0.5",
            "--power-bank-efficiency",
            "1.0",
            "--awake-ma",
            "100",
        ]);
        // 0.5 Wh at 0.5 W is one hour.
        for _ in 0..59 {
            node.tick(60_000);
        }
        assert!(!node.powered_off());
        node.tick(120_000);
        assert!(node.powered_off());
        assert_eq!(
            node.power_bank_mut().unwrap().off_reason(),
            Some(crate::model::power_bank::OffReason::Depleted)
        );
        assert!(node.tick(60_000).is_empty());
    }

    #[test]
    fn connecting_publishes_retained_status_online() {
        let mut node = Node::new(&cli(&[]));
        let published = node.on_connected().unwrap();
        // Status, then the replay batch every reconnection ends with
        // (protocol §8 step 7): the Hub holds the plant in `Uncertain` until
        // it sees `complete: true`, so a Node with nothing buffered still
        // sends one empty complete batch.
        assert_eq!(statuses(&published).len(), 1);
        let p = published
            .iter()
            .find(|p| matches!(p.topic, Topic::Status(_)))
            .unwrap();
        assert!(p.retain, "status is retained (protocol §3)");
        assert_eq!(p.topic_string(), "rhizo/v1/nodes/node-01/status");
        let status = decode(p);
        assert_eq!(status.data.status, NodeStatusValue::Online);
        assert_eq!(status.data.boot_generation, node.store().state().boot_count);
        assert!(status.data.boot_generation > 0);
        assert!(node.is_connected());
    }

    #[test]
    fn the_will_says_connection_lost_and_a_clean_stop_says_shutdown() {
        let mut node = Node::new(&cli(&[]));
        let will = decode(&node.will().unwrap());
        assert_eq!(will.data.status, NodeStatusValue::Offline);
        assert_eq!(will.data.reason.as_deref(), Some("connection_lost"));

        node.on_connected().unwrap();
        let stop = node.on_shutdown().unwrap();
        let stop = decode(&stop[0]);
        assert_eq!(stop.data.status, NodeStatusValue::Offline);
        assert_eq!(
            stop.data.reason.as_deref(),
            Some("shutdown"),
            "a deliberate stop must be distinguishable from a death"
        );
        assert!(!node.is_connected());
    }

    #[test]
    fn an_unclean_disconnect_publishes_nothing_because_the_broker_does() {
        let mut node = connected(&[]);
        node.on_disconnected();
        assert!(!node.is_connected());
        assert!(
            status_count(&node.tick(10_000_000)) == 0,
            "a disconnected Node publishes nothing; it buffers instead"
        );
    }

    #[test]
    fn status_reports_the_compile_time_limits_verbatim() {
        let mut node = Node::new(&cli(&[]));
        let limits = decode(&node.on_connected().unwrap()[0])
            .data
            .limits
            .unwrap();
        assert_eq!(limits.max_run_seconds, FIRMWARE_MAX_RUN_SECONDS);
        assert_eq!(limits.max_ml_per_run, FIRMWARE_MAX_ML_PER_RUN);
        assert_eq!(limits.max_daily_ml, FIRMWARE_MAX_DAILY_ML);
    }

    #[test]
    fn subscriptions_are_the_normative_exact_filters_and_exclude_results() {
        let node = Node::new(&cli(&[]));
        assert_eq!(
            node.subscriptions(),
            [
                "rhizo/v1/nodes/node-01/config",
                "rhizo/v1/nodes/node-01/policy",
                "rhizo/v1/nodes/node-01/time",
                "rhizo/v1/nodes/node-01/commands/water",
                "rhizo/v1/nodes/node-01/commands/tare",
                "rhizo/v1/nodes/node-01/commands/calibrate",
                "rhizo/v1/nodes/node-01/commands/light",
                "rhizo/v1/nodes/node-01/commands/result/ack",
                "rhizo/v1/nodes/node-01/events/ack",
                "rhizo/v1/nodes/node-01/commands/camera",
                "rhizo/v1/nodes/node-01/camera/grant",
                "rhizo/v1/nodes/node-01/camera/config",
                "rhizo/v1/nodes/node-01/commands/manage",
            ]
            .map(String::from)
        );
        assert!(
            !node
                .subscriptions()
                .contains(&"rhizo/v1/nodes/node-01/commands/result".to_owned()),
            "the result acknowledgement must not drag in the result topic itself"
        );
    }

    #[test]
    fn uptime_advances_with_the_monotonic_clock() {
        let mut node = Node::new(&cli(&[]));
        node.tick(90_000);
        let status = decode(&node.on_connected().unwrap()[0]);
        assert_eq!(status.data.uptime_ms, Some(90_000));
    }

    // ------------------------------------------------------------- status

    #[test]
    fn the_heartbeat_falls_on_five_sampling_intervals() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        // Synchronise first, so the 60 s unsynchronised rate does not drive the
        // schedule and mask the heartbeat under test.
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        let heartbeat = node.config().heartbeat_interval_ms();
        assert_eq!(heartbeat, 50_000);

        let mut published = 0;
        for _ in 0..49 {
            published += status_count(&node.tick(1_000));
        }
        assert_eq!(published, 0, "nothing is due before the interval elapses");
        assert_eq!(
            status_count(&node.tick(1_000)),
            1,
            "the heartbeat is due at 5x"
        );
        for _ in 0..49 {
            published += status_count(&node.tick(1_000));
        }
        assert_eq!(published, 0);
        assert_eq!(status_count(&node.tick(1_000)), 1, "and repeats");
    }

    #[test]
    fn an_unsynchronised_node_republishes_status_at_a_bounded_rate() {
        let mut node = connected(&["--telemetry-interval", "3600"]);
        assert!(!node.clock_synced());
        // The heartbeat would be five hours away; the unsynchronised rate is
        // what makes the Hub resend `hub.time`.
        let mut publications = 0;
        for _ in 0..600 {
            publications += status_count(&node.tick(1_000));
        }
        assert_eq!(
            publications, 10,
            "one status per 60 s while unsynchronised, and no more"
        );
    }

    #[test]
    fn a_synchronised_node_does_not_republish_every_minute() {
        let mut node = connected(&["--telemetry-interval", "3600"]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        let mut publications = 0;
        for _ in 0..600 {
            publications += status_count(&node.tick(1_000));
        }
        assert_eq!(publications, 0, "the heartbeat is five hours away");
    }

    // ------------------------------------------------------------- config

    /// A `peripherals` block fits or removes monitoring-only sensors, and a
    /// restart keeps them, as NVS would (PRD 132).
    #[test]
    fn peripherals_from_the_hub_are_fitted_and_survive_a_restart() {
        let state = crate::testutil::scratch_state_file();
        let path = state.display().to_string();
        let args = ["--state-file", path.as_str(), "--sensors", "soil"];
        let ids = |node: &Node| -> Vec<String> {
            node.capabilities()
                .sensors()
                .iter()
                .map(|s| s.sensor_id.as_str().to_owned())
                .collect()
        };
        {
            let mut node = connected(&args);
            assert!(!ids(&node).contains(&"air-0".to_owned()));
            let mut config: serde_json::Value =
                serde_json::from_slice(&config_payload("node-01", 9, 60)).unwrap();
            config["data"]["peripherals"] = serde_json::json!({"sht45": true, "par": 0});
            let published = node.on_message(&config_topic(), config.to_string().as_bytes());
            let status = decode(&published[0]).data;
            assert_eq!(status.applied_config_version, Some(9));
            assert!(
                status
                    .commands
                    .unwrap()
                    .contains(&rhizo_mqtt_contract::payload::PERIPHERALS_FEATURE.to_owned())
            );
            assert!(ids(&node).contains(&"air-0".to_owned()));
        }
        let restarted = connected(&args);
        assert!(ids(&restarted).contains(&"air-0".to_owned()));
        assert!(!ids(&restarted).iter().any(|i| i.starts_with("par-")));
    }

    #[test]
    fn a_scale_switched_on_by_configuration_keeps_telemetry_going() {
        let mut node = connected(&["--sensors", "soil", "--telemetry-interval", "10"]);
        let mut config: serde_json::Value =
            serde_json::from_slice(&config_payload("node-01", 9, 60)).unwrap();
        config["data"]["peripherals"] = serde_json::json!({"scale": true});
        node.on_message(&config_topic(), config.to_string().as_bytes());
        let mut kinds = Vec::new();
        for _ in 0..10 {
            for p in node.tick(10_000) {
                if p.topic.as_string().ends_with("/telemetry") {
                    let v: serde_json::Value = serde_json::from_str(&p.payload).unwrap();
                    kinds.extend(
                        v["data"]["samples"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|s| s["kind"].as_str().unwrap().to_owned()),
                    );
                }
            }
        }
        assert!(
            kinds.contains(&"scale_raw".to_owned()) && kinds.contains(&"soil_moisture".to_owned()),
            "{kinds:?}"
        );
    }

    #[test]
    fn every_scale_model_is_configured_remotely_and_reports_its_own_counts() {
        let mut node = connected(&["--sensors", "soil", "--telemetry-interval", "10"]);
        let mut config: serde_json::Value =
            serde_json::from_slice(&config_payload("node-01", 9, 60)).unwrap();
        config["data"]["peripherals"] = serde_json::json!({
            "scale": true, "scale_channel_b": true, "kit0176": [0x64, 0x66, 0, 0]
        });
        node.on_message(&config_topic(), config.to_string().as_bytes());
        let ids: Vec<(String, Option<String>)> = node
            .capabilities()
            .sensors()
            .iter()
            .filter(|s| s.sensor_id.as_str().starts_with("scale-"))
            .map(|s| (s.sensor_id.as_str().to_owned(), None))
            .collect();
        assert_eq!(
            ids.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(),
            ["scale-0", "scale-1", "scale-64", "scale-66"]
        );
        node.environment_mut().scale_mut("scale-66").button = 2;
        let mut seen: std::collections::BTreeMap<(String, String), f64> = Default::default();
        // The configuration reports every 60 s.
        for _ in 0..13 {
            for p in node.tick(10_000) {
                if p.topic.as_string().ends_with("/telemetry") {
                    let v: serde_json::Value = serde_json::from_str(&p.payload).unwrap();
                    for s in v["data"]["samples"].as_array().unwrap() {
                        if let (Some(id), Some(x)) = (s["sensor_id"].as_str(), s["value"].as_f64())
                        {
                            let key = (id.to_owned(), s["kind"].as_str().unwrap().to_owned());
                            let e = seen.entry(key).or_insert(0.0);
                            *e = e.max(x);
                        }
                    }
                }
            }
        }
        let raw = |id: &str| seen[&(id.to_owned(), "scale_raw".to_owned())];
        assert!(raw("scale-0") != raw("scale-1") && raw("scale-1") != raw("scale-64"));
        assert_eq!(
            seen[&("scale-66".to_owned(), "scale_event".to_owned())],
            2.0,
            "CAL reported once"
        );
        assert_eq!(
            seen[&("scale-64".to_owned(), "scale_event".to_owned())],
            0.0
        );
        assert!(
            !seen.contains_key(&("scale-0".to_owned(), "scale_event".to_owned())),
            "no buttons on a NAU7802"
        );
        // Switching the scale off takes channel B with it; kits stay.
        config["data"]["config_version"] = 10.into();
        config["data"]["peripherals"] = serde_json::json!({"scale": false});
        node.on_message(&config_topic(), config.to_string().as_bytes());
        let left: Vec<String> = node
            .capabilities()
            .sensors()
            .iter()
            .filter(|s| s.sensor_id.as_str().starts_with("scale-"))
            .map(|s| s.sensor_id.as_str().to_owned())
            .collect();
        assert_eq!(left, ["scale-64", "scale-66"]);
    }

    #[test]
    fn a_valid_config_is_applied_echoed_and_changes_behaviour() {
        let mut node = connected(&[]);
        let published = node.on_message(&config_topic(), &config_payload("node-01", 7, 60));
        assert_eq!(published.len(), 1, "a config change republishes status");
        assert_eq!(decode(&published[0]).data.applied_config_version, Some(7));
        assert_eq!(
            node.config().heartbeat_interval_ms(),
            300_000,
            "the new interval really drives the schedule"
        );
    }

    #[test]
    fn an_invalid_config_is_rejected_and_the_previous_one_is_reported() {
        let mut node = connected(&[]);
        node.on_message(&config_topic(), &config_payload("node-01", 7, 60));
        let before = *node.config();

        // 9 seconds is below the protocol's 10 s minimum.
        let published = node.on_message(&config_topic(), &config_payload("node-01", 8, 9));
        let status = decode(&published[0]).data;
        assert_eq!(
            status.applied_config_version,
            Some(7),
            "the old version stays"
        );
        let refused = status.config_rejected.unwrap();
        assert_eq!(
            (refused.config_version, refused.reason.as_str()),
            (8, "invalid")
        );
        assert_eq!(*node.config(), before, "nothing may be half-applied");
        assert_eq!(node.config().applied_version, Some(7));
        // The next valid one clears the report.
        let published = node.on_message(&config_topic(), &config_payload("node-01", 9, 60));
        assert!(decode(&published[0]).data.config_rejected.is_none());
    }

    /// Contacts, lights and the pump switch come from the Hub as typed
    /// fields; the pump range cannot be created, only the pump removed; a
    /// restart keeps all of it (M13-057).
    #[test]
    fn hardware_from_the_hub_is_fitted_refused_or_kept_like_the_firmware() {
        let state = crate::testutil::scratch_state_file();
        let path = state.display().to_string();
        let args = [
            "--state-file",
            path.as_str(),
            "--sensors",
            "soil",
            "--board",
            "firebeetle2-esp32c6",
        ];
        let mut config: serde_json::Value =
            serde_json::from_slice(&config_payload("node-01", 4, 60)).unwrap();
        {
            let mut node = connected(&args);
            config["data"]["peripherals"] =
                serde_json::json!({"tank": true, "leak": true, "tank_high": true, "lights": 1});
            let published = node.on_message(&config_topic(), config.to_string().as_bytes());
            let status = decode(&published[0]).data;
            assert_eq!(
                status.applied_config_version,
                Some(4),
                "{:?}",
                status.config_rejected
            );
            assert!(
                status
                    .commands
                    .unwrap()
                    .contains(&rhizo_mqtt_contract::payload::HARDWARE_FEATURE.to_owned())
            );
            let ids: Vec<&str> = status
                .capabilities
                .sensors
                .iter()
                .map(|s| s.sensor_id.as_str())
                .collect();
            assert!(
                ids.contains(&"tank-0") && ids.contains(&"leak-0") && ids.contains(&"tank-high-0")
            );
            assert!(
                status
                    .capabilities
                    .actuators
                    .iter()
                    .any(|a| a.actuator_id.as_str() == "light-1")
            );
            // A pump range cannot be made over the network.
            config["data"]["config_version"] = serde_json::json!(5);
            config["data"]["peripherals"] = serde_json::json!({"pump_rate": [45, 85]});
            let published = node.on_message(&config_topic(), config.to_string().as_bytes());
            assert_eq!(
                decode(&published[0]).data.config_rejected.unwrap().reason,
                "pump_limit"
            );
        }
        let restarted = connected(&args);
        let ids: Vec<String> = restarted
            .capabilities()
            .sensors()
            .iter()
            .map(|s| s.sensor_id.as_str().to_owned())
            .collect();
        assert!(
            ids.contains(&"tank-high-0".to_owned()),
            "kept over a restart: {ids:?}"
        );
        // The DevKitM-1 has no pin for a full-tank contact.
        let mut node = connected(&["--sensors", "soil", "--board", "devkitm1"]);
        config["data"]["config_version"] = serde_json::json!(6);
        config["data"]["peripherals"] = serde_json::json!({"tank_high": true});
        let published = node.on_message(&config_topic(), config.to_string().as_bytes());
        assert_eq!(
            decode(&published[0]).data.config_rejected.unwrap().reason,
            "resources"
        );
    }

    /// The simulator refuses what its board's resource table refuses
    /// (M13-057): the DevKitM-1 has no pins for a camera after two lamps, so
    /// here the PAR probe on the soil probe's address and a forced fault.
    #[test]
    fn a_config_the_board_cannot_take_is_refused_with_its_reason() {
        let mut node = connected(&["--sensors", "soil", "--board", "devkitm1"]);
        let mut config: serde_json::Value =
            serde_json::from_slice(&config_payload("node-01", 9, 60)).unwrap();
        config["data"]["peripherals"] = serde_json::json!({"par": 1});
        let published = node.on_message(&config_topic(), config.to_string().as_bytes());
        let status = decode(&published[0]).data;
        assert_eq!(status.applied_config_version, None);
        assert_eq!(status.config_rejected.unwrap().reason, "peripherals");
        // A display at a valid address fits the DevKitM-1.
        config["data"]["config_version"] = serde_json::json!(10);
        config["data"]["peripherals"] = serde_json::json!({"oled": 60, "sht45": true});
        let published = node.on_message(&config_topic(), config.to_string().as_bytes());
        assert_eq!(decode(&published[0]).data.applied_config_version, Some(10));

        let mut node = connected(&["--sensors", "soil", "--fault", "config-reject"]);
        let published = node.on_message(&config_topic(), &config_payload("node-01", 3, 60));
        let status = decode(&published[0]).data;
        assert_eq!(status.config_rejected.unwrap().reason, "resources");
        assert_eq!(status.applied_config_version, None);
    }

    #[test]
    fn a_config_at_or_below_the_applied_version_is_ignored() {
        let mut node = connected(&[]);
        node.on_message(&config_topic(), &config_payload("node-01", 7, 60));
        for version in [1, 7] {
            let published =
                node.on_message(&config_topic(), &config_payload("node-01", version, 30));
            assert!(published.is_empty());
            assert_eq!(node.config().telemetry_interval_seconds, 60);
        }
    }

    #[test]
    fn a_config_cannot_raise_a_reported_limit() {
        let mut node = connected(&[]);
        let smuggled = envelope_payload(
            "node-01",
            "node.config",
            serde_json::json!({
                "config_version": 3,
                "telemetry_interval_seconds": 60,
                "pump": {"ml_per_second": 8.2, "enabled": true},
                "tank": {"min_percent": 15.0},
                "max_ml_per_run": 9999.0,
                "max_daily_ml": 100000.0,
                "max_run_seconds": 3600
            }),
        );
        let published = node.on_message(&config_topic(), &smuggled);
        let limits = decode(&published[0]).data.limits.unwrap();
        assert_eq!(limits.max_ml_per_run, FIRMWARE_MAX_ML_PER_RUN);
        assert_eq!(limits.max_daily_ml, FIRMWARE_MAX_DAILY_ML);
        assert_eq!(limits.max_run_seconds, FIRMWARE_MAX_RUN_SECONDS);
    }

    #[test]
    fn a_config_addressed_to_another_node_is_rejected_whole() {
        let mut node = connected(&[]);
        let published = node.on_message(&config_topic(), &config_payload("node-02", 7, 60));
        assert!(published.is_empty());
        assert_eq!(
            node.config().applied_version,
            None,
            "a mismatched identity is untrustworthy in its entirety (protocol §10)"
        );
    }

    /// Deleting a retained message is a zero-length publish, and the broker
    /// delivers it to current subscribers. A Node must treat it as "nothing
    /// to apply", not as a configuration.
    #[test]
    fn an_empty_payload_is_ignored_and_leaves_the_configuration_alone() {
        let mut node = connected(&[]);
        node.on_message(&config_topic(), &config_payload("node-01", 7, 60));
        assert_eq!(node.config().telemetry_interval_seconds, 60);

        assert!(node.on_message(&config_topic(), b"").is_empty());
        assert_eq!(
            node.config().telemetry_interval_seconds,
            60,
            "a retained-message deletion must not disturb the applied config"
        );
        assert_eq!(node.config().applied_version, Some(7));
    }

    #[test]
    fn malformed_and_wrong_version_payloads_are_rejected_without_panicking() {
        let mut node = connected(&[]);
        for payload in [
            b"not json".to_vec(),
            b"{}".to_vec(),
            serde_json::to_vec(&serde_json::json!({
                "v": 2, "kind": "node.config", "message_id": MessageId::from_uuid(Uuid::nil()),
                "node_id": "node-01", "data": {}
            }))
            .unwrap(),
        ] {
            assert!(node.on_message(&config_topic(), &payload).is_empty());
        }
        assert_eq!(node.config().applied_version, None);
    }

    // ---------------------------------------------------------- hub.time

    #[test]
    fn the_first_hub_time_synchronises_and_announces_it() {
        let mut node = connected(&[]);
        assert!(!node.clock_synced());
        let published = node.on_message(&time_topic(), &time_payload("node-01", 1_756_121_400_000));
        assert_eq!(published.len(), 1, "the transition is worth announcing");
        let status = decode(&published[0]);
        assert_eq!(status.clock_synced, Some(true));
        assert_eq!(status.node_time_ms, Some(UtcMillis(1_756_121_400_000)));
        assert_eq!(
            status.message_id.as_uuid().get_version_num(),
            7,
            "a synchronised Node emits UUIDv7 (F-020-06)"
        );
        assert!(node.clock_synced());
    }

    /// SAFETY-002. A redelivered `hub.time` must not keep the clock alive.
    #[test]
    fn a_duplicate_hub_time_is_ignored_and_does_not_extend_the_window() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        // Redeliver the same value repeatedly across the whole validity window.
        for _ in 0..30 {
            node.tick(60_000);
            assert!(
                node.on_message(&time_topic(), &time_payload("node-01", 1_000))
                    .is_empty(),
                "a duplicate changes nothing"
            );
        }
        assert!(
            !node.clock_synced(),
            "a replayed message must not hold clock_synced true forever"
        );
    }

    #[test]
    fn an_older_hub_time_never_moves_the_clock_backwards() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        assert!(
            node.on_message(&time_topic(), &time_payload("node-01", 999))
                .is_empty()
        );
        node.tick(1_000);
        let published = node.tick(TimeSync::max_age_ms() * 2);
        let status = statuses(&published).pop().expect("a status is due");
        // The wall time is derived from 1_000, never from 999.
        assert!(status.node_time_ms.is_none_or(|t| t.0 >= 1_000));
    }

    #[test]
    fn a_strictly_newer_hub_time_is_applied() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        assert!(
            node.on_message(&time_topic(), &time_payload("node-01", 1_001))
                .is_empty(),
            "already synchronised, so no transition to announce"
        );
        assert!(node.clock_synced());
    }

    #[test]
    fn synchronisation_ages_out_and_the_node_says_so() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        assert!(node.clock_synced());

        let published = node.tick(TimeSync::max_age_ms());
        assert!(!node.clock_synced());
        let status = statuses(&published).pop().expect("the lapse is announced");
        assert_eq!(status.clock_synced, Some(false));
        assert_eq!(
            status.node_time_ms, None,
            "an unsynchronised Node asserts no wall time"
        );
        assert_eq!(
            status.message_id.as_uuid().get_version_num(),
            4,
            "and emits a UUIDv4 rather than claiming a time-ordered id"
        );
    }

    #[test]
    fn clock_unsync_fault_is_visible_in_retained_status() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        assert!(node.clock_synced());

        node.enable_fault(Fault::ClockUnsync);
        let status = decode(
            &node
                .status_publication(NodeStatusValue::Online, None)
                .expect("status serialises"),
        );

        assert_eq!(status.clock_synced, Some(false));
        assert_eq!(status.node_time_ms, None);
        assert_eq!(status.message_id.as_uuid().get_version_num(), 4);
    }

    #[test]
    fn disabling_a_parameterised_disconnect_ends_isolation_immediately() {
        let mut node = connected(&[]);
        node.enable_fault(Fault::Disconnect { seconds: 7_200 });
        assert!(node.is_isolated());

        node.disable_fault("disconnect:1");

        assert_eq!(node.isolation_remaining_ms(), 0);
        assert!(!node.faults().is_enabled("disconnect"));
    }

    #[test]
    fn a_fresh_synchronisation_after_a_lapse_restores_the_clock() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        node.tick(TimeSync::max_age_ms() + 1);
        assert!(!node.clock_synced());
        let published = node.on_message(&time_topic(), &time_payload("node-01", 2_000));
        assert_eq!(published.len(), 1);
        assert!(node.clock_synced());
    }

    #[test]
    fn a_disconnect_and_reconnect_does_not_invent_a_clock() {
        let mut node = connected(&[]);
        node.on_message(&time_topic(), &time_payload("node-01", 1_000));
        node.on_disconnected();
        node.tick(TimeSync::max_age_ms() + 1);
        let reconnected = node.on_connected().unwrap();
        assert_eq!(decode(&reconnected[0]).clock_synced, Some(false));
        // ...and a fresh sync after the reconnect restores it.
        node.on_message(&time_topic(), &time_payload("node-01", 2_000));
        assert!(node.clock_synced());
    }

    #[test]
    fn a_hub_time_for_another_node_is_ignored() {
        let mut node = connected(&[]);
        assert!(
            node.on_message(&time_topic(), &time_payload("node-02", 1_000))
                .is_empty()
        );
        assert!(!node.clock_synced());
    }

    // ---------------------------------------------------------- telemetry

    #[test]
    fn each_sampling_cycle_produces_exactly_one_valid_never_retained_batch() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        let published = node.tick(10_000);
        let batches = telemetry(&published);
        assert_eq!(batches.len(), 1, "one batch per cycle, never split");
        assert!(batches[0].data.validate().is_ok());
        let p = published
            .iter()
            .find(|p| matches!(p.topic, Topic::Telemetry(_)))
            .unwrap();
        assert!(
            !p.retain,
            "a retained sample would be served to every new subscriber as current"
        );
        assert_eq!(p.qos, rhizo_mqtt_contract::Qos::One);
    }

    #[test]
    fn the_batch_contains_all_and_only_the_declared_kinds() {
        let mut node = connected(&["--telemetry-interval", "10", "--sensors", "soil,tank"]);
        let published = node.tick(10_000);
        let kinds: Vec<_> = telemetry(&published)[0]
            .data
            .samples
            .iter()
            .map(|s| s.kind.clone())
            .collect();
        assert_eq!(kinds, node.capabilities().sampled_kinds());
        assert!(
            !kinds.contains(&rhizo_mqtt_contract::payload::MeasurementKind::LeakState),
            "a disabled sensor contributes no sample"
        );
    }

    #[test]
    fn sequence_increases_monotonically_across_every_kind_of_publication() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        let mut last = 0;
        for _ in 0..20 {
            for p in node.tick(10_000) {
                let value: serde_json::Value = serde_json::from_str(&p.payload).unwrap();
                let sequence = value["sequence"].as_u64().unwrap();
                assert!(sequence > last, "{sequence} did not advance past {last}");
                last = sequence;
            }
        }
    }

    // ------------------------------------------------- event acknowledgement

    fn ack_topic() -> Topic {
        Topic::EventsAck(NodeId::parse("node-01").unwrap())
    }

    fn ack_payload(boot_id: BootId, through_node_seq: u64) -> Vec<u8> {
        envelope_payload(
            "node-01",
            "event.ack",
            serde_json::json!({
                "boot_id": boot_id,
                "through_node_seq": through_node_seq,
            }),
        )
    }

    /// Buffers `n` audit events and returns the sequences they were given.
    fn buffer_events(node: &mut Node, n: usize) -> Vec<u64> {
        (0..n)
            .map(|_| {
                node.record_event(
                    EventTier::Audit,
                    EventKind::PolicyActivated,
                    EventDetail::PolicyActivated { policy_version: 1 },
                )
                .node_seq()
            })
            .collect()
    }

    fn replayed_ids(node: &Node) -> Vec<EventId> {
        node.buffered_event_ids()
    }

    /// A replay is a retransmission, not a handover: until the Hub says it has
    /// the events, the Node keeps them and sends them again.
    #[test]
    fn a_replay_discards_nothing_until_an_acknowledgement_arrives() {
        let mut node = connected(&[]);
        buffer_events(&mut node, 5);

        for _ in 0..3 {
            node.on_disconnected();
            let published = node.on_connected().unwrap();
            let replayed: usize = published
                .iter()
                .filter(|p| matches!(p.topic, Topic::Events(_)))
                .map(|p| {
                    serde_json::from_str::<serde_json::Value>(&p.payload).unwrap()["data"]["events"]
                        .as_array()
                        .map_or(0, Vec::len)
                })
                .sum();
            assert_eq!(replayed, 5, "every reconnection replays the whole buffer");
            assert_eq!(node.buffered_events(), 5);
        }
        assert_eq!(node.acknowledged_through(), None);
    }

    #[test]
    fn an_acknowledgement_discards_the_covered_prefix() {
        let mut node = connected(&[]);
        let seqs = buffer_events(&mut node, 6);
        let boot = node.boot_id();

        let published = node.on_message(&ack_topic(), &ack_payload(boot, seqs[2]));
        assert!(
            published.is_empty(),
            "an acknowledgement is not itself acknowledged"
        );
        assert_eq!(
            node.last_ack_outcome(),
            Some(AckOutcome::Applied {
                through_seq: seqs[2],
                removed: 3,
            })
        );
        assert_eq!(node.buffered_events(), 3);
        assert_eq!(node.acknowledged_through(), Some(seqs[2]));
    }

    /// The Hub published an acknowledgement, the Node never saw it, and the
    /// Hub moved on. The Node replays what it still holds; the Hub
    /// deduplicates on `event_id`. Losing an acknowledgement costs bandwidth,
    /// never history.
    #[test]
    fn a_lost_acknowledgement_costs_a_replay_and_nothing_else() {
        let mut node = connected(&[]);
        let seqs = buffer_events(&mut node, 4);
        let ids = replayed_ids(&node);

        // The acknowledgement is dropped in flight - simply never delivered.
        node.on_disconnected();
        let _ = node.on_connected().unwrap();

        assert_eq!(node.buffered_events(), 4);
        assert_eq!(
            replayed_ids(&node),
            ids,
            "the same events with the same ids, so the Hub can deduplicate"
        );
        assert_eq!(node.acknowledged_through(), None);

        // And the retry lands.
        let boot = node.boot_id();
        node.on_message(&ack_topic(), &ack_payload(boot, seqs[3]));
        assert_eq!(node.buffered_events(), 0);
    }

    #[test]
    fn a_duplicate_acknowledgement_changes_nothing() {
        let mut node = connected(&[]);
        let seqs = buffer_events(&mut node, 5);
        let boot = node.boot_id();

        node.on_message(&ack_topic(), &ack_payload(boot, seqs[1]));
        let after_first = node.buffered_events();
        for _ in 0..3 {
            node.on_message(&ack_topic(), &ack_payload(boot, seqs[1]));
            assert_eq!(
                node.last_ack_outcome(),
                Some(AckOutcome::NotNewer {
                    through_seq: seqs[1]
                })
            );
        }
        assert_eq!(node.buffered_events(), after_first);
    }

    #[test]
    fn an_older_acknowledgement_never_un_acknowledges_history() {
        let mut node = connected(&[]);
        let seqs = buffer_events(&mut node, 6);
        let boot = node.boot_id();

        node.on_message(&ack_topic(), &ack_payload(boot, seqs[4]));
        assert_eq!(node.acknowledged_through(), Some(seqs[4]));
        node.on_message(&ack_topic(), &ack_payload(boot, seqs[1]));
        assert_eq!(
            node.acknowledged_through(),
            Some(seqs[4]),
            "a delayed, lower acknowledgement is a no-op, not a rewind"
        );
        assert_eq!(node.buffered_events(), 1);
    }

    /// Fail-closed: an acknowledgement the Node cannot match to anything it
    /// issued deletes nothing at all.
    #[test]
    fn an_acknowledgement_beyond_known_state_deletes_nothing() {
        let mut node = connected(&[]);
        let seqs = buffer_events(&mut node, 3);
        let boot = node.boot_id();
        let highest = *seqs.last().unwrap();

        for beyond in [highest + 1, u64::MAX] {
            node.on_message(&ack_topic(), &ack_payload(boot, beyond));
            assert_eq!(
                node.last_ack_outcome(),
                Some(AckOutcome::BeyondKnown {
                    through_seq: beyond,
                    highest,
                })
            );
            assert_eq!(node.buffered_events(), 3, "nothing was deleted");
            assert_eq!(node.acknowledged_through(), None);
        }
    }

    /// An acknowledgement names a boot. One from a previous boot says nothing
    /// about the history *this* boot holds - sequences continue across
    /// restarts, so honouring a stale acknowledgement would delete events
    /// buffered since it was sent.
    #[test]
    fn an_acknowledgement_for_another_boot_is_ignored() {
        let mut node = connected(&[]);
        buffer_events(&mut node, 4);
        let stranger = BootId::from_uuid(Uuid::from_u128(0x0123_4567_89ab_cdef));

        node.on_message(&ack_topic(), &ack_payload(stranger, 2));
        assert_eq!(
            node.last_ack_outcome(),
            None,
            "a mismatched boot is refused before the buffer is touched"
        );
        assert_eq!(node.buffered_events(), 4);
        assert_eq!(node.acknowledged_through(), None);
    }

    /// The acknowledgement is persisted with the buffer it trimmed, so a
    /// restart does not resurrect history the Hub already has.
    #[test]
    fn an_acknowledgement_survives_a_restart() {
        let state = crate::testutil::scratch_state_file();
        let path = state.display().to_string();
        let args = ["--state-file", path.as_str()];

        let seqs = {
            let mut node = connected(&args);
            let seqs = buffer_events(&mut node, 6);
            let boot = node.boot_id();
            node.on_message(&ack_topic(), &ack_payload(boot, seqs[3]));
            assert_eq!(node.buffered_events(), 2);
            seqs
        };

        let restarted = connected(&args);
        assert_eq!(
            restarted.buffered_events(),
            2,
            "the trimmed buffer is what was persisted"
        );
        assert_eq!(restarted.acknowledged_through(), Some(seqs[3]));
    }

    /// A gap marker can only be acknowledged once the Hub has actually been
    /// told about the gap - which means after the marker has been sealed and
    /// replayed. Nothing about a run of losses is discarded on the strength of
    /// an acknowledgement that predates the Node saying anything about it.
    #[test]
    fn a_gap_is_only_acknowledgeable_once_the_hub_has_been_told_about_it() {
        let mut node = connected(&[]);
        buffer_events(&mut node, crate::buffer::AUDIT_CAPACITY + 3);
        let boot = node.boot_id();

        // Acknowledge everything issued so far. The marker has never been sent,
        // so it survives and is still replayed.
        let highest = node.highest_allocated_seq().unwrap();
        node.on_message(&ack_topic(), &ack_payload(boot, highest));

        node.on_disconnected();
        let published = node.on_connected().unwrap();
        let markers: Vec<serde_json::Value> = published
            .iter()
            .filter(|p| matches!(p.topic, Topic::Events(_)))
            .flat_map(|p| {
                serde_json::from_str::<serde_json::Value>(&p.payload).unwrap()["data"]["events"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
            })
            .filter(|e| e["kind"] == "history.gap")
            .collect();
        assert_eq!(
            markers.len(),
            1,
            "the loss is reported even though the sweep covered its sequence"
        );

        // Now that it has been sent, it is acknowledgeable like anything else.
        let marker_seq = markers[0]["node_seq"].as_u64().unwrap();
        node.on_message(&ack_topic(), &ack_payload(boot, marker_seq));
        assert_eq!(node.buffered_events(), 0);
    }

    #[test]
    fn a_boot_id_is_fresh_and_shared_by_every_publication_of_that_boot() {
        let mut first = connected(&["--telemetry-interval", "10"]);
        let published = first.tick(10_000);
        let boot: std::collections::HashSet<_> = published
            .iter()
            .map(|p| {
                serde_json::from_str::<serde_json::Value>(&p.payload).unwrap()["boot_id"].clone()
            })
            .collect();
        assert_eq!(boot.len(), 1, "one boot, one boot_id");

        let mut second = connected(&["--telemetry-interval", "10"]);
        let other = serde_json::from_str::<serde_json::Value>(&second.tick(10_000)[0].payload)
            .unwrap()["boot_id"]
            .clone();
        assert_ne!(
            boot.into_iter().next().unwrap(),
            other,
            "a restart must produce a fresh boot_id"
        );
    }

    #[test]
    fn a_disconnect_buffers_at_most_sixteen_cycles_and_replays_them_in_order() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        node.on_disconnected();
        // Ten minutes at a ten-second interval is sixty cycles.
        for _ in 0..60 {
            assert!(
                telemetry(&node.tick(10_000)).is_empty(),
                "nothing is published while disconnected"
            );
        }
        assert_eq!(
            node.buffered_cycles(),
            crate::telemetry::TELEMETRY_RING,
            "a Node is not a ledger for samples"
        );

        let published = node.on_connected().unwrap();
        let batches = telemetry(&published);
        assert_eq!(batches.len(), crate::telemetry::TELEMETRY_RING);
        let sequences: Vec<_> = batches.iter().map(|b| b.sequence.unwrap()).collect();
        let mut sorted = sequences.clone();
        sorted.sort_unstable();
        assert_eq!(sequences, sorted, "buffered cycles replay oldest first");
        assert_eq!(node.buffered_cycles(), 0);
    }

    #[test]
    fn a_leak_change_publishes_immediately_rather_than_waiting_for_the_schedule() {
        let mut node = connected(&["--telemetry-interval", "3600"]);
        node.tick(1_000);
        assert!(
            telemetry(&node.tick(1_000)).is_empty(),
            "the next scheduled cycle is an hour away"
        );

        node.environment_mut().tank.set_leak(LeakState::Detected);
        let published = node.tick(1_000);
        let batches = telemetry(&published);
        assert_eq!(
            batches.len(),
            1,
            "an hour-late leak notification is useless"
        );
        let leak = batches[0]
            .data
            .samples
            .iter()
            .find(|s| s.kind == rhizo_mqtt_contract::payload::MeasurementKind::LeakState)
            .unwrap();
        assert_eq!(
            leak.value,
            Some(rhizo_mqtt_contract::payload::MeasurementValue::Boolean(
                true
            ))
        );

        assert!(
            telemetry(&node.tick(1_000)).is_empty(),
            "and the schedule resumes rather than free-running"
        );
    }

    #[test]
    fn a_node_with_no_sensors_publishes_no_batch_at_all() {
        let mut node = connected(&["--telemetry-interval", "10", "--sensors", ""]);
        for _ in 0..10 {
            assert!(
                telemetry(&node.tick(10_000)).is_empty(),
                "an empty batch MUST NOT be published"
            );
        }
        assert_eq!(node.buffered_cycles(), 0);
    }

    // ------------------------------------------------------------ actuator

    fn actuators(published: &[Publication]) -> Vec<Envelope<ActuatorState>> {
        published
            .iter()
            .filter(|p| matches!(p.topic, Topic::Actuator(_)))
            .map(|p| {
                let decoded = Envelope::<ActuatorState>::from_json(p.payload.as_bytes()).unwrap();
                decoded.check_topic(&p.topic).unwrap();
                decoded
            })
            .collect()
    }

    #[test]
    fn actuator_state_is_published_on_change_and_not_periodically() {
        let mut node = connected(&["--telemetry-interval", "10"]);
        let first = actuators(&node.tick(1_000));
        assert_eq!(first.len(), 1, "the initial state is a change from nothing");
        assert!(!first[0].data.active);
        assert!(!first[0].data.faulted);
        assert_eq!(first[0].data.actuator_id.as_str(), "pump-0");

        for _ in 0..50 {
            assert!(
                actuators(&node.tick(1_000)).is_empty(),
                "actuator state is state, not a measurement"
            );
        }

        node.set_actuator_faulted(true);
        let changed = actuators(&node.tick(1_000));
        assert_eq!(changed.len(), 1);
        assert!(changed[0].data.faulted);
    }

    #[test]
    fn actuator_state_is_never_retained() {
        let mut node = connected(&[]);
        let published = node.tick(1_000);
        let p = published
            .iter()
            .find(|p| matches!(p.topic, Topic::Actuator(_)))
            .unwrap();
        assert!(!p.retain);
    }

    #[test]
    fn a_monitoring_only_node_publishes_no_actuator_state_ever() {
        let mut node = connected(&["--telemetry-interval", "10", "--actuators", ""]);
        for _ in 0..20 {
            assert!(
                actuators(&node.tick(10_000)).is_empty(),
                "a plant with no actuator has no actuator state to report"
            );
        }
        assert!(node.capabilities().actuators().is_empty());
    }

    #[test]
    fn status_declares_exactly_the_capabilities_that_are_sampled() {
        let mut node = connected(&["--telemetry-interval", "10", "--sensors", "soil,leak"]);
        let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
        let declared: Vec<_> = status
            .data
            .capabilities
            .sensors
            .iter()
            .flat_map(|s| s.kinds.clone())
            .collect();
        let sampled: Vec<_> = telemetry(&node.tick(10_000))[0]
            .data
            .samples
            .iter()
            .map(|s| s.kind.clone())
            .collect();
        assert_eq!(declared, sampled);
    }
}
