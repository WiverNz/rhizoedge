//! SAFETY-007: the Node's own daily limit survives everything except time
//! (M11-015).
#![allow(clippy::unwrap_used, clippy::expect_used)]
use rhizo_mqtt_contract::payload::{CommandStatus, RejectReason, WaterCommand};
use rhizo_mqtt_contract::safety::{DailyUsage, LeakState};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use rhizo_node_app::budget::{DailyClock, restore_sleep_accounting};
use rhizo_node_app::command::{GateInputs, Handled, handle_water};
use rhizo_node_app::fakes::{FakeNvs, FakePump, call_log};
use rhizo_node_app::persist::PersistedState;
use rhizo_node_app::ports::{Pump, PumpError};
use rhizo_node_app::power::{RtcSleepState, WakeReason};
use rhizo_node_app::recovery::report_interrupted;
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
            cooldown_remaining_ms: 0,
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

    fn water(&mut self, requested_ml: f32) -> Handled {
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
    rig.awake(24 * HOUR_MS);
    rig.assert_refused();
    rig.awake(HOUR_MS);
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
