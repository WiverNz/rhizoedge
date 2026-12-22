//! SAFETY-007: the Node's own daily limit survives everything except time
//! (M11-015).
#![allow(clippy::unwrap_used, clippy::expect_used)]
use rhizo_mqtt_contract::payload::{CommandStatus, NodeConfig, RejectReason, WaterCommand};
use rhizo_mqtt_contract::safety::{DailyUsage, FIRMWARE_MAX_PUMP_ML_PER_MIN, LeakState};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use rhizo_node_app::budget::{DailyClock, restore_sleep_accounting};
use rhizo_node_app::command::{GateInputs, Handled, handle_water};
use rhizo_node_app::config::{pause_remaining_ms, pump_ml_per_second};
use rhizo_node_app::fakes::{FakeNvs, FakePump, call_log};
use rhizo_node_app::flash_store::{HEADER, RawFlash, SlotStore};
use rhizo_node_app::inputs::PumpRate;
use rhizo_node_app::persist::PersistedState;
use rhizo_node_app::ports::{NvsError, NvsStore, Pump, PumpError};
use rhizo_node_app::power::{RtcSleepState, WakeReason};
use rhizo_node_app::provision::{Console, ConsoleResponse};
use rhizo_node_app::recovery::report_interrupted;
use std::cell::RefCell;
use std::rc::Rc;
use uuid::Uuid;

const HOUR_MS: u64 = 3_600_000;

const WALL_MS: i64 = 1_800_000_000_000;

fn request(n: u128, requested_ml: f32, wall_ms: i64) -> (WaterCommand, GateInputs) {
    (
        WaterCommand {
            command_id: CommandId::from_uuid(Uuid::from_u128(n)),
            requested_ml,
            issued_at_ms: UtcMillis(wall_ms),
            expires_at_ms: UtcMillis(wall_ms + 120_000),
        },
        GateInputs {
            clock_synced: true,
            now_ms: UtcMillis(wall_ms),
            leak: LeakState::Clear,
            tank_percent: Some(80.0),
            tank_min_percent: 15.0,
            pump_enabled: true,
            pump_faulted: false,
            pump_ml_per_second: 8.0,
        },
    )
}

struct Rig {
    state: PersistedState,
    nvs: FakeNvs,
    pump: FakePump,
    clock: DailyClock,
    now_mono: u64,
    wall_ms: i64,
    next: u128,
}

impl Rig {
    fn new() -> Self {
        Self {
            state: PersistedState::default(),
            nvs: FakeNvs::new(),
            pump: FakePump::new(call_log()),
            clock: DailyClock::default(),
            now_mono: 0,
            wall_ms: WALL_MS,
            next: 1,
        }
    }

    /// A dose after the pause between runs, which most tests do not care about.
    fn water(&mut self, requested_ml: f32) -> Handled {
        let pause = pause_remaining_ms(&self.state);
        self.awake(pause);
        self.water_now(requested_ml)
    }

    fn water_now(&mut self, requested_ml: f32) -> Handled {
        self.next += 1;
        // The ledger is not under test, so the Hub has acknowledged everything.
        self.state.pending_results = Default::default();
        let (command, inputs) = request(self.next, requested_ml, self.wall_ms);
        handle_water(
            &mut self.state,
            &mut self.nvs,
            &mut self.pump,
            &command,
            &inputs,
        )
    }

    fn spend_all(&mut self) {
        for _ in 0..6 {
            assert!(self.water(80.0).actuated);
        }
        assert!(self.water(20.0).actuated);
        self.assert_refused();
    }

    fn assert_refused(&mut self) {
        let handled = self.water(1.0);
        assert_eq!(handled.result.reason, Some(RejectReason::OverDailyMax));
        assert!(!handled.actuated);
    }

    fn assert_refused_dose(&mut self, ml: f32) {
        let handled = self.water(ml);
        assert_eq!(handled.result.reason, Some(RejectReason::OverDailyMax));
    }

    /// Awake time in ten-second loop steps.
    fn awake(&mut self, ms: u64) {
        let end = self.now_mono + ms;
        self.clock
            .tick(&mut self.state, &mut self.nvs, self.now_mono);
        while self.now_mono < end {
            self.now_mono = (self.now_mono + 10_000).min(end);
            self.clock
                .tick(&mut self.state, &mut self.nvs, self.now_mono);
        }
    }

    /// Power off and on. The monotonic timer starts again from zero.
    fn power_cycle(&mut self) {
        self.nvs = self.nvs.power_cycle();
        (self.state, _) = PersistedState::load_or_fresh(&self.nvs);
        self.clock = DailyClock::default();
        self.now_mono = 0;
    }
}

#[test]
fn watering_returns_after_a_full_observed_day() {
    let mut rig = Rig::new();
    rig.spend_all();
    rig.awake(24 * HOUR_MS - 10 * 60_000);
    rig.assert_refused();
    rig.awake(HOUR_MS + 10 * 60_000);
    rig.spend_all();
}

#[test]
fn restarts_and_wall_clock_jumps_give_no_allowance() {
    let mut rig = Rig::new();
    rig.spend_all();
    for _ in 0..50 {
        rig.power_cycle();
        // The Hub is the clock authority and may claim any date.
        rig.wall_ms += 30 * 86_400_000;
        rig.awake(20 * 60_000);
        rig.assert_refused();
    }
    rig.wall_ms = 0;
    rig.assert_refused();
}

/// A pump that keeps a copy of the store as it was while water was moving.
struct CutPump {
    nvs: FakeNvs,
    during: Option<FakeNvs>,
}

impl Pump for CutPump {
    fn run_for(&mut self, ms: u32) -> Result<u32, PumpError> {
        self.during = Some(self.nvs.power_cycle());
        Ok(ms)
    }
    fn off(&mut self) {}
    fn is_faulted(&self) -> bool {
        false
    }
}

#[test]
fn a_power_cut_during_every_dose_still_ends_at_the_limit() {
    let mut nvs = FakeNvs::new();
    let mut runs = 0;
    for n in 1..20u128 {
        let (mut state, _) = PersistedState::load_or_fresh(&nvs);
        if let Some(result) = report_interrupted(&mut state, &mut nvs) {
            assert_eq!(result.status, CommandStatus::Interrupted);
            assert_eq!(result.delivered_ml, None);
        }
        state.pending_results = Default::default();
        state.daily_usage.observe(80_000);
        let mut pump = CutPump {
            nvs: nvs.clone(),
            during: None,
        };
        let (command, inputs) = request(n, 80.0, WALL_MS);
        let handled = handle_water(&mut state, &mut nvs, &mut pump, &command, &inputs);
        let Some(during) = pump.during else {
            assert_eq!(handled.result.reason, Some(RejectReason::OverDailyMax));
            break;
        };
        runs += 1;
        // The power goes away here: nothing after the start was stored.
        nvs = during;
    }
    assert_eq!(runs, 6, "six doses of 80 ml fit into 500 ml, cut or not");
}

#[test]
fn a_failed_run_counts_in_full_and_a_dose_that_never_started_does_not() {
    let mut rig = Rig::new();
    rig.pump.drive_fails = true;
    assert_eq!(rig.water(80.0).result.status, CommandStatus::Failed);
    assert_eq!(rig.state.daily_usage.delivered_ml(), 80.0);

    rig.pump.drive_fails = false;
    rig.nvs.fail_writes(true);
    assert!(!rig.water(80.0).actuated);
    assert_eq!(rig.state.daily_usage.delivered_ml(), 80.0);
}

#[test]
fn an_unreadable_store_starts_used_up_and_a_blank_one_does_not() {
    let nvs = FakeNvs::with(&PersistedState::default());
    nvs.corrupt();
    let (state, fresh) = PersistedState::load_or_fresh(&nvs);
    assert!(fresh);
    assert_eq!(state.daily_usage, DailyUsage::spent());

    let (state, fresh) = PersistedState::load_or_fresh(&FakeNvs::new());
    assert!(fresh);
    assert!(state.daily_usage.is_empty());
}

/// A state from firmware that kept no such record cannot say what it watered.
#[test]
fn a_stored_state_without_the_record_reads_as_used_up() {
    let mut raw = serde_json::to_value(PersistedState::default()).unwrap();
    raw.as_object_mut().unwrap().remove("daily_usage");
    let state: PersistedState = serde_json::from_value(raw).unwrap();
    assert_eq!(state.daily_usage, DailyUsage::spent());
}

#[test]
fn flash_writes_stay_bounded() {
    let mut rig = Rig::new();
    rig.awake(48 * HOUR_MS);
    assert_eq!(*rig.nvs.writes.borrow(), 0, "an idle Node writes nothing");
    rig.water(80.0);
    let after_dose = *rig.nvs.writes.borrow();
    rig.awake(72 * HOUR_MS);
    assert_eq!(*rig.nvs.writes.borrow() - after_dose, 25);
}

#[test]
fn only_a_measured_timer_sleep_counts_as_time() {
    let sleep = |reason, generation| {
        let mut rig = Rig::new();
        rig.spend_all();
        rig.state.boot_generation = 7;
        for _ in 0..25 {
            let rtc = RtcSleepState::seal(1_000, generation, 0);
            restore_sleep_accounting(&mut rig.state, reason, Some(&rtc), 1_000 + HOUR_MS);
        }
        rig.state.daily_usage.is_empty()
    };
    assert!(sleep(WakeReason::Timer, 7));
    assert!(!sleep(WakeReason::ColdBoot, 7));
    assert!(!sleep(WakeReason::Watchdog, 7));
    assert!(!sleep(WakeReason::Timer, 6), "an already used record");
}

/// A power cut of any length is time the Node did not observe.
#[test]
fn a_long_power_cut_gives_no_allowance_and_watering_still_returns() {
    let mut rig = Rig::new();
    rig.spend_all();
    rig.awake(10 * HOUR_MS);
    rig.wall_ms += 30 * 86_400_000;
    rig.power_cycle();
    // Ten hours count, less the unsaved part of the last one.
    rig.awake(14 * HOUR_MS - 10 * 60_000);
    rig.assert_refused();
    rig.awake(2 * HOUR_MS);
    rig.spend_all();
}

/// Restarts cost progress, never grant it, and do not lock the Node for good.
#[test]
fn watering_returns_despite_a_restart_every_ninety_minutes() {
    let mut rig = Rig::new();
    rig.spend_all();
    let mut observed = 0;
    while rig.state.daily_usage.run_ms() > 0 {
        rig.awake(90 * 60_000);
        observed += 90 * 60_000;
        rig.power_cycle();
        assert!(observed <= 50 * HOUR_MS, "never released");
    }
    assert!(observed >= 24 * HOUR_MS);
    rig.spend_all();
}

/// Each dose comes back on its own, not the whole day at once.
#[test]
fn a_dose_is_released_a_day_after_itself() {
    let mut rig = Rig::new();
    for _ in 0..6 {
        assert!(rig.water(80.0).actuated);
        rig.awake(3 * HOUR_MS);
    }
    rig.assert_refused_dose(80.0);
    rig.awake(7 * HOUR_MS + 10 * 60_000);
    assert!(rig.water(80.0).actuated);
    rig.assert_refused_dose(80.0);
}

/// Losing the newest stored slot goes back one write, and every dose is written
/// before and after its run, so the charge is in both slots.
#[test]
fn a_damaged_newest_slot_does_not_forget_the_last_dose() {
    #[derive(Clone)]
    struct Flash(Rc<RefCell<Vec<u8>>>);
    impl RawFlash for Flash {
        fn read(&mut self, at: u32, out: &mut [u8]) -> Result<(), NvsError> {
            let at = at as usize;
            out.copy_from_slice(&self.0.borrow()[at..at + out.len()]);
            Ok(())
        }
        fn erase(&mut self, from: u32, to: u32) -> Result<(), NvsError> {
            self.0.borrow_mut()[from as usize..to as usize].fill(0xff);
            Ok(())
        }
        fn write(&mut self, at: u32, bytes: &[u8]) -> Result<(), NvsError> {
            let at = at as usize;
            self.0.borrow_mut()[at..at + bytes.len()].copy_from_slice(bytes);
            Ok(())
        }
    }
    const SLOT: u32 = 32 * 1024;
    let flash = Flash(Rc::new(RefCell::new(vec![0xff; 2 * SLOT as usize])));
    let mut nvs = SlotStore::new(flash.clone(), SLOT);
    let mut state = PersistedState::default();
    nvs.store(&state).unwrap();
    let mut pump = FakePump::new(call_log());
    let (command, inputs) = request(1, 80.0, WALL_MS);
    assert!(handle_water(&mut state, &mut nvs, &mut pump, &command, &inputs).actuated);

    let newest = nvs.active_slot().unwrap();
    flash.0.borrow_mut()[(newest * SLOT + HEADER + 5) as usize] ^= 1;
    let (after, fresh) = PersistedState::load_or_fresh(&SlotStore::new(flash.clone(), SLOT));
    assert!(!fresh);
    assert_eq!(after.daily_usage.delivered_ml(), 80.0);

    // With both slots damaged the limit is used up.
    flash.0.borrow_mut()[((1 - newest) * SLOT + HEADER + 5) as usize] ^= 1;
    let (after, fresh) = PersistedState::load_or_fresh(&SlotStore::new(flash, SLOT));
    assert!(fresh);
    assert_eq!(after.daily_usage, DailyUsage::spent());
}

fn hub_config(ml_per_second: f32, cooldown_seconds: Option<u32>) -> NodeConfig {
    serde_json::from_value(serde_json::json!({
        "config_version": 1,
        "telemetry_interval_seconds": 300,
        "pump": {
            "ml_per_second": ml_per_second,
            "enabled": true,
            "cooldown_seconds": cooldown_seconds,
        },
        "tank": { "min_percent": 15.0 },
    }))
    .unwrap()
}

#[test]
fn the_pause_is_compiled_and_the_hub_can_only_lengthen_it() {
    for (asked, expected) in [(None, 60), (Some(0), 60), (Some(5), 60), (Some(600), 600)] {
        let mut rig = Rig::new();
        rig.state.config = Some(hub_config(1.0, asked));
        assert!(rig.water_now(8.0).actuated);
        assert_eq!(
            rig.water_now(8.0).result.reason,
            Some(RejectReason::CooldownActive)
        );
        // The first tick after a run contains the run itself.
        rig.clock = DailyClock::default();
        rig.awake(1_000 + (expected - 1) * 1_000);
        assert!(!rig.water_now(8.0).actuated, "{asked:?}");
        rig.awake(1_000);
        assert!(rig.water_now(8.0).actuated, "{asked:?}");
    }
}

#[test]
fn a_restart_starts_the_pause_again() {
    let mut rig = Rig::new();
    rig.state.config = Some(hub_config(1.0, Some(3_600)));
    assert!(rig.water_now(8.0).actuated);
    rig.awake(50 * 60_000);
    rig.power_cycle();
    assert!(pause_remaining_ms(&rig.state) >= 3_600_000);
    assert_eq!(
        rig.water_now(8.0).result.reason,
        Some(RejectReason::CooldownActive)
    );
}

/// The Hub sets the rate, so it is believed only inside the range of the pump
/// that is fitted. A Node nobody told about its pump, new or erased, never runs it.
#[test]
fn a_pump_rate_outside_the_local_range_is_no_pump() {
    let mut state = PersistedState {
        config: Some(hub_config(1.0, None)),
        ..PersistedState::default()
    };
    assert_eq!(pump_ml_per_second(&state), 0.0);
    state.provisioning.pump_rate = Some(PumpRate::parse(&["45", "85"]).unwrap());
    for (rate, usable) in [
        (0.1, false),
        (0.7, false),
        (0.75, true),
        (1.0, true),
        (1.4167, true),
        (1.5, false),
        (100.0, false),
    ] {
        state.config = Some(hub_config(rate, None));
        assert_eq!(pump_ml_per_second(&state) > 0.0, usable, "{rate}");
    }
    let mut rig = Rig::new();
    let (command, mut inputs) = request(1, 40.0, WALL_MS);
    inputs.pump_ml_per_second = 0.0;
    let refused = handle_water(
        &mut rig.state,
        &mut rig.nvs,
        &mut rig.pump,
        &command,
        &inputs,
    );
    assert_eq!(refused.result.reason, Some(RejectReason::PumpUnavailable));
}

#[test]
fn a_pump_range_is_set_only_on_the_console_and_never_above_the_firmware() {
    let mut state = PersistedState::default();
    let mut console = Console::open(&state);
    for bad in ["", "45", "85 45", "0 85", "45 91", "a b", "45 85 90"] {
        let line = format!("provision pump-rate {bad}");
        assert!(
            matches!(
                console.handle(&line, &mut state),
                ConsoleResponse::Unknown(_)
            ),
            "{bad}"
        );
    }
    console.handle("provision pump-rate 45 85", &mut state);
    assert!(console.redacted().contains("pump-rate 45-85 ml/min"));
    console.handle("provision commit", &mut state);
    assert!(state.provisioning.pump_rate.is_some());
    console.handle("provision pump-rate none", &mut state);
    console.handle("provision commit", &mut state);
    assert!(state.provisioning.pump_rate.is_none());
}

/// 360 s of the fastest pump the firmware accepts, whatever the Hub claims.
#[test]
fn real_water_is_bounded_by_time_and_the_fastest_pump() {
    let worst = f32::from(FIRMWARE_MAX_PUMP_ML_PER_MIN) / 60.0
        * rhizo_mqtt_contract::safety::FIRMWARE_MAX_DAILY_RUN_SECONDS as f32;
    assert!(worst <= 540.0);
}
