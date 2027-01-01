//! Rhizo Edge ESP32-C3 Node.
//!
//! # The first statement is `pump.off()`
//!
//! Before Wi-Fi, before MQTT, before NVS. That ordering **is** the requirement
//! (F-090-30, SAFETY-011), and the reason it is stated as an ordering rather
//! than as "somewhere in initialisation" is that every millisecond before it
//! runs is a millisecond in which a floating pin decides whether water moves.
//!
//! The bootloader window before any Rust runs is not coverable from here. Only
//! the hardware pull-down documented in `src/board/devkitm1.rs` covers it, and
//! HIL-1 is what proves it.
//!
//! # Where the logic is
//!
//! Almost nowhere in this crate. Every safety-relevant decision lives in
//! `rhizo-node-app`, which has no ESP-IDF dependency and is exercised by 111
//! host tests with fake adapters. This file is the loop that wires adapters to
//! that logic; `src/board/` is the only place a GPIO number appears.

// A panic in a test is a failed assertion, not an unhandled failure - the same
// exemption `node-app` and the root workspace grant (see their Cargo.toml).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::nvs::EspDefaultNvsPartition;

use rhizo_node_app::ports::{NvsStore, Pump, Watchdog};

#[cfg(feature = "bench-virtual-actuator")]
mod bench;
mod board;
#[cfg(feature = "spi-camera")]
mod camera;
mod hal;
mod net;
mod ota;
mod run;

fn main() {
    // ESP-IDF's `main` is called from a C runtime that has not run the linker
    // patches Rust's `std` needs.
    esp_idf_svc::sys::link_patches();
    // The console as before, plus the newest lines for remote diagnostics.
    ota::install_logger();
    ota::install_panic_hook();

    // ---------------------------------------------------------------- STEP 1
    // The pump, de-energised, before anything that can fail or block.
    //
    // `board::take()` constructs the pump already stopped - `ServoPump::new`
    // commands a stop before it returns - so there is no window in
    // which a constructed pump is in an unknown state. `pump.off()` here is
    // belt and braces and costs one register write.
    let mut board = match board::take() {
        Ok(board) => board,
        Err(error) => {
            // A Node that cannot construct its pump cannot safely do
            // anything else, so it stops rather than continuing into a state
            // where nothing knows which pin drives what.
            log::error!("board init failed: {error}; halting with the pump undriven");
            halt();
        }
    };
    board.pump.off();
    log::info!(
        "boot: pump de-energised first (board profile {}), firmware {}",
        board::PROFILE,
        rhizo_node_app::FIRMWARE_VERSION
    );

    // ---------------------------------------------------------------- STEP 2
    // Every switched rail. An unexpected reset must not leave a transceiver
    // powered from a battery for two weeks.
    if let Some(rail) = board.sensor_rail.as_mut() {
        rhizo_node_app::ports::PowerRail::disable(rail);
    }
    if let Some(rail) = board.rs485_rail.as_mut() {
        rhizo_node_app::ports::PowerRail::disable(rail);
    }

    // ---------------------------------------------------------------- STEP 3
    // The watchdog, so a hang from here on is a reset that lands in step 1.
    let mut watchdog = match hal::watchdog::TaskWatchdog::subscribe() {
        Ok(watchdog) => watchdog,
        Err(error) => {
            log::error!("watchdog subscribe failed: {error}");
            halt();
        }
    };
    watchdog.feed();
    log::info!("task watchdog subscribed: {}", watchdog.is_subscribed());

    // ---------------------------------------------------------------- STEP 4
    // Why this boot happened, before anything overwrites the latched cause.
    let wake_reason = hal::rtc_store::wake_reason();
    let rtc = hal::rtc_store::read();
    let rtc_now_ms = hal::rtc_store::counter_ms();

    // ---------------------------------------------------------------- STEP 5
    // Persistent state, and the interrupted-dose report that must precede
    // anything network-related.
    let partition = match EspDefaultNvsPartition::take() {
        Ok(partition) => partition,
        Err(error) => {
            log::error!("nvs partition unavailable: {error}");
            halt();
        }
    };
    let mut nvs = match hal::nvs::EspNvsStore::new(partition.clone()) {
        Ok(nvs) => nvs,
        Err(error) => {
            log::error!("nvs namespace unavailable: {error}");
            halt();
        }
    };
    log::info!("nvs active slot {}", nvs.active_slot());
    let mut rng = hal::rng::EspRng;

    let blank = nvs.is_blank();
    let (mut state, fresh) = rhizo_node_app::persist::PersistedState::load_or_fresh(&nvs);
    // An image that cannot read the stored state fails its self-test and the
    // bootloader returns to the previous one (ADR-026 §7).
    let mut ota = match ota::Ota::boot(partition.clone(), !fresh || blank) {
        Ok(ota) => Some(ota),
        Err(error) => {
            log::error!("update record unavailable: {error}");
            halt();
        }
    };
    if fresh {
        // Not a clean slate: an empty dedup ring is *no evidence* about past
        // commands, and the caller treats it as a reason to refuse autonomous
        // actuation rather than as permission.
        log::warn!("nvs empty or unreadable; starting fresh and reporting nvs_reset");
    }
    #[cfg(feature = "bench-virtual-actuator")]
    crate::bench::snapshot("loaded", &state);
    let credited = rhizo_node_app::budget::restore_sleep_accounting(
        &mut state,
        wake_reason,
        Some(&rtc),
        rtc_now_ms,
    );
    log::info!("wake_reason {wake_reason:?}, credited {}ms; accounting used_ml={} window_ms={} cooldown_ms={} rtc_valid={}",
        credited.0, state.offline_runtime.budget_used_ml,
        state.offline_runtime.window_elapsed_ms, state.offline_runtime.cooldown_remaining_ms,
        rtc.checksum_valid());
    let identity = rhizo_node_app::identity::begin_boot(&mut state, None, &mut rng);
    let interrupted = rhizo_node_app::recovery::report_interrupted(&mut state, &mut nvs);
    if let Some(result) = interrupted.as_ref() {
        log::warn!(
            "interrupted dose {} reported with delivered_ml = null",
            result.command_id
        );
    }
    if let Err(error) = nvs.store(&state) {
        log::error!("nvs commit failed at boot: {error}");
        halt();
    }

    let mac = read_mac();
    let Some(node_id) = rhizo_node_app::identity::resolve(&state, mac) else {
        log::error!("no usable Node identity; provision one over serial");
        halt();
    };
    log::info!(
        "identity {node_id}, boot_generation {}",
        identity.boot_generation
    );

    // A timer wake skips the provisioning window: nobody is typing, and five
    // seconds would double the time awake. Any reset or power-on opens it, so a
    // sleeping Node is always one press of EN away from its console.
    let provisioned =
        state.provisioning.wifi_ssid.is_some() && state.provisioning.mqtt_host.is_some();
    if wake_reason != rhizo_node_app::power::WakeReason::Timer || !provisioned {
        hal::console::before_network(&mut state, &mut nvs, &mut watchdog);
    }

    let soil_config = state.provisioning.soil.clone();
    let transport = match soil_config.transport() {
        Ok(transport) => transport,
        Err(error) => {
            log::error!("soil configuration: {error}");
            halt();
        }
    };
    // Optional peripherals. An invalid set disables them all and keeps the
    // watering path as it was; it never halts the Node.
    let peripherals = {
        let wanted = state.provisioning.peripherals.clone();
        let soil_addresses: &[u8] = if soil_config.kind == "sen0601" {
            &soil_config.addresses
        } else {
            &[]
        };
        let board_lights = rhizo_node_app::env::Peripherals::MAX_LIGHTS;
        let mut checked = match wanted.validate(soil_addresses, board_lights) {
            Ok(()) => wanted,
            Err(error) => {
                log::error!("peripherals: {error}; optional peripherals disabled");
                rhizo_node_app::env::Peripherals::default()
            }
        };
        // The allocator again at boot (ADR-031 §2): a stored set that no
        // longer fits this image loses its camera first, then everything
        // optional. Safety contacts are never dropped to make room.
        let inputs = state.provisioning.water_inputs;
        let fits = |p: &rhizo_node_app::env::Peripherals| {
            rhizo_node_app::resources::allocate(
                &board::RESOURCES,
                &rhizo_node_app::resources::wanted(p, soil_config.kind == "sen0601", inputs),
            )
        };
        if let Err(conflict) = fits(&checked) {
            log::error!("resources: {}", conflict.describe());
            #[cfg(feature = "spi-camera")]
            {
                checked.camera = None;
            }
            if fits(&checked).is_err() {
                log::error!("resources: optional peripherals disabled");
                checked = rhizo_node_app::env::Peripherals::default();
            }
        }
        checked
    };
    #[cfg(feature = "spi-camera")]
    let camera_wanted = peripherals.camera.is_some()
        && rhizo_node_app::resources::allocate(
            &board::RESOURCES,
            &rhizo_node_app::resources::wanted(
                &peripherals,
                soil_config.kind == "sen0601",
                state.provisioning.water_inputs,
            ),
        )
        .is_ok_and(|a| a.has("camera.spi"));
    #[cfg(not(feature = "spi-camera"))]
    let camera_wanted = false;
    // The pump supply switch (M11-019) comes before lights and the camera: the
    // allocator refuses either on its pin. Provisioned on a board without the
    // group, it is not built, and the pump refuses every dose.
    let switch_provisioned = state.provisioning.water_inputs.pump_switch;
    let switch_wanted = switch_provisioned
        && rhizo_node_app::resources::allocate(
            &board::RESOURCES,
            &rhizo_node_app::resources::wanted(
                &peripherals,
                soil_config.kind == "sen0601",
                state.provisioning.water_inputs,
            ),
        )
        .is_ok_and(|a| a.has("pump.switch"));
    let mut outputs = match (board.outputs)(if switch_wanted {
        board::OutputUse::PumpSwitch
    } else if camera_wanted {
        board::OutputUse::Camera
    } else {
        board::OutputUse::Lights
    }) {
        Ok(outputs) => outputs,
        Err(error) => {
            log::error!("light pins: {error}");
            halt();
        }
    };
    {
        use board::AttachSupply as _;
        board
            .pump
            .attach_supply(outputs.pump_switch.take(), switch_provisioned);
    }
    // The status LED, when its pin is free (hal::status_led).
    if let Some(pin) = outputs.status_led.take() {
        hal::status_led::start(pin, state.provisioning.indicator.unwrap_or_default());
        hal::status_led::event(match wake_reason {
            rhizo_node_app::power::WakeReason::Timer => rhizo_node_app::indicator::Event::Wake,
            rhizo_node_app::power::WakeReason::Watchdog => {
                rhizo_node_app::indicator::Event::WatchdogReset
            }
            _ => rhizo_node_app::indicator::Event::ColdBoot,
        });
    }
    rhizo_node_app::inputs::CONTACT_SENSE.set(&peripherals);
    let soil_needs_bus = transport == rhizo_node_app::sensors::SoilTransport::SerialBus;
    let bus = if soil_needs_bus || peripherals.par.is_some() {
        match board.soil_bus.take().map(|factory| factory()) {
            Some(Ok(bus)) => Some(rhizo_node_app::sensors::share(bus)),
            _ if soil_needs_bus => {
                log::error!(
                    "soil adapter {} needs a UART unavailable on this board profile",
                    soil_config.kind
                );
                halt();
            }
            _ => {
                log::error!("par sensor needs a UART unavailable on this board profile");
                None
            }
        }
    } else {
        None
    };
    let mut i2c: Option<Box<dyn rhizo_node_app::ports::I2cBus>> = if peripherals.needs_i2c() {
        match board.i2c.take().map(|factory| factory()) {
            Some(Ok(i2c)) => Some(i2c),
            _ => {
                log::error!("i2c unavailable on this board profile; its sensors will fault");
                None
            }
        }
    } else {
        None
    };
    let mut env = rhizo_node_app::env::EnvSensors::new(peripherals.clone());
    let mut lights = rhizo_node_app::lights::LightBank::new(&peripherals.lights, outputs.lights);
    #[cfg(feature = "spi-camera")]
    let camera_link = match (outputs.camera, peripherals.camera) {
        (Some(bus), Some(provision)) => camera::spawn(
            bus,
            provision,
            state.camera_ledger.clone().unwrap_or_default(),
        ),
        _ => None,
    };

    let mut soil = match rhizo_node_app::sensors::SoilAdapters::new_shared(soil_config, bus.clone())
    {
        Ok(soil) => soil,
        Err(error) => {
            log::error!("soil adapter: {error}");
            halt();
        }
    };

    // ---------------------------------------------------------------- STEP 6
    // Network. Everything above this line has already happened whether or not
    // there is a router in the building.
    let sysloop = match EspSystemEventLoop::take() {
        Ok(sysloop) => sysloop,
        Err(error) => {
            log::error!("event loop unavailable: {error}");
            halt();
        }
    };

    let (Some(ssid), Some(host)) = (
        state.provisioning.wifi_ssid.clone(),
        state.provisioning.mqtt_host.clone(),
    ) else {
        // Unprovisioned. Not a fault and not a reason to retry for ever: the
        // Node needs a human with a serial cable, and saying so once is more
        // use than a connection attempt every two seconds.
        log::warn!(
            "unprovisioned: run `provision wifi <ssid> <psk>`, \
             `provision mqtt <host> <user> <pass>`, then `provision commit`"
        );
        halt();
    };
    let psk = state.provisioning.wifi_psk.clone().unwrap_or_default();

    // The radio is moved out of the board before the pump is borrowed for the
    // loop, so the two do not contend for `board`.
    let modem = board.modem;
    let mut pump = board.pump;
    let contacts = board.contacts;
    let mut daily_clock = rhizo_node_app::budget::DailyClock::default();
    let mut journal = match hal::nvs::History::open(partition.clone(), node_id.clone()) {
        Ok(journal) => {
            log::info!(
                "telemetry journal: {} checkpoints recovered",
                journal.count()
            );
            Some(journal)
        }
        Err(error) => {
            log::warn!("telemetry journal unavailable ({error:?}); keeping RAM samples");
            None
        }
    };

    let mut station = match net::wifi::Station::new(modem, sysloop, partition) {
        Ok(station) => station,
        Err(error) => {
            log::error!("wifi driver unavailable: {error}");
            halt();
        }
    };
    if let Err(error) = station.configure(&ssid, &psk) {
        log::error!("wifi configuration rejected: {error}");
        halt();
    }

    let url = run::broker_url(&host);
    let mut clock = hal::clock::HubClock::new();
    let mut cycle = run::wake_cycle(&state, wake_reason);
    let slept_ms = (wake_reason == rhizo_node_app::power::WakeReason::Timer
        && rtc.checksum_valid())
    .then(|| rtc_now_ms.saturating_sub(rtc.slept_at_ms));
    let mut wake = rhizo_node_app::wake::WakeWork::new(
        hal::rtc_store::read_wake_log().resume(wake_reason),
        slept_ms,
    );
    log::info!("power mode {:?}, {:?}", cycle.mode(), wake.report());
    let mut ring = rhizo_node_app::telemetry::TelemetryRing::new();
    let mut display = rhizo_node_app::display::StatusDisplay::new(peripherals.oled);
    let mut last_batch = None;
    let mut driver = rhizo_node_app::isolation::IsolationDriver::new();
    let mut attempt = 0u32;

    // ---------------------------------------------------------------- STEP 7
    // Connect, serve, reconnect. **Unlimited**, with full-jitter backoff capped
    // at 300 s (a battery Node instead sleeps when its wake runs out of time,
    // and tries again at the next one): a Node that gives up after N attempts is a Node that needs
    // a human to power-cycle it, which is the failure mode this project exists
    // to avoid.
    //
    // Every backoff is spent in `serve_isolated` rather than asleep. A Node
    // that cannot reach its Hub is *isolated*, not idle: it keeps sampling,
    // and if it was provisioned with a validated policy it keeps its plant
    // alive on its own (ADR-015, M9-016). Waiting quietly for the router to
    // come back is what this loop used to do, and it made the whole of the
    // offline-autonomy design unreachable from the image.
    loop {
        watchdog.feed();

        let wifi_failure = if station.is_up() {
            None
        } else {
            match station.connect_once() {
                Err(error) => {
                    let delay = station.note_failure(&mut rng);
                    log::warn!("wifi attempt {attempt} failed ({error}); isolated for {delay}ms");
                    attempt = attempt.saturating_add(1);
                    Some(delay)
                }
                Ok(()) => {
                    attempt = 0;
                    log::info!("wifi up, rssi {:?}", net::wifi::rssi_dbm());
                    if wake_reason != rhizo_node_app::power::WakeReason::Timer {
                        hal::status_led::ready_once();
                    }
                    None
                }
            }
        };

        if wifi_failure.is_none() {
            wake.wifi_up(hal::clock::monotonic_ms());
        }

        let mut context = run::Context {
            soil: &mut soil,
            contacts: contacts.as_ref(),
            state: &mut state,
            nvs: &mut nvs,
            journal: journal.as_mut(),
            daily_clock: &mut daily_clock,
            pump: &mut pump,
            identity,
            node_id: node_id.clone(),
            rng,
            env: &mut env,
            lights: &mut lights,
            i2c: i2c.as_deref_mut(),
            modbus: bus.clone(),
            wake: &mut wake,
            display: &mut display,
            last_batch: &mut last_batch,
            #[cfg(feature = "spi-camera")]
            camera: camera_link.as_ref(),
            ota: &mut ota,
        };
        // A battery Node stops trying when its time to reach the Hub is
        // spent; a backoff must not outlast that.
        let budget = rhizo_node_app::config::awake_budget_seconds(context.state);
        run::keep_awake(&context, &mut cycle, hal::clock::monotonic_ms());
        let within_wake = |cycle: &rhizo_node_app::power::WakeCycle, delay: u64| {
            cycle
                .reach_hub_left_ms(hal::clock::monotonic_ms(), budget)
                .map_or(delay, |left| delay.min(left))
        };

        // No radio is the deepest isolation there is, and the one the plant
        // most needs the Node to handle by itself.
        let end = if let Some(delay) = wifi_failure {
            let delay = within_wake(&cycle, delay);
            run::serve_isolated(
                &mut context,
                &clock,
                &mut cycle,
                &mut ring,
                &mut driver,
                &mut watchdog,
                delay,
            );
            run::SessionEnd::Dropped
        } else {
            let opened = {
                let settings = run::settings(context.state, &url, &node_id);
                net::session::Session::open(&settings, identity)
            };
            match opened {
                Ok(mut session) => {
                    let end = run::serve(
                        &mut context,
                        &mut session,
                        &mut clock,
                        &mut cycle,
                        &mut ring,
                        &mut driver,
                        &mut watchdog,
                    );
                    log::warn!("session ended ({end:?})");
                    // Dropping the session sends DISCONNECT, so a sleep leaves
                    // no Last Will behind.
                    end
                }
                Err(error) => {
                    // Wi-Fi is up but the broker is not answering. The Node is
                    // isolated in exactly the sense ADR-015 means, so the backoff
                    // is spent evaluating rather than waiting.
                    let delay = crate::net::wifi::backoff_delay_ms(attempt, &mut rng);
                    log::warn!("mqtt connect failed ({error}); isolated for {delay}ms");
                    attempt = attempt.saturating_add(1);
                    let delay = within_wake(&cycle, delay);
                    run::serve_isolated(
                        &mut context,
                        &clock,
                        &mut cycle,
                        &mut ring,
                        &mut driver,
                        &mut watchdog,
                        delay,
                    );
                    run::SessionEnd::Dropped
                }
            }
        };

        // The only way into deep sleep: announced by `serve`, or refused for as
        // long as time is left when the Hub could not be reached.
        // Never while an update runs: a wake is a start, and an unconfirmed
        // image would be rolled back by it (ADR-026 §5).
        let updating = context.ota.as_ref().is_some_and(ota::Ota::blocks_pump);
        if !updating
            && (end == run::SessionEnd::Sleep
                || cycle
                    .request_unannounced_sleep(hal::clock::monotonic_ms(), budget)
                    .is_ok())
        {
            run::sleep(&mut context, &mut cycle, || station.stop());
        }
    }
}

/// Stops, leaving the pump undriven and the watchdog to reset if it must.
///
/// Deliberately not a panic: a panic unwinds or aborts through paths that have
/// nothing to do with this Node's safety story, whereas a hang is a state the
/// watchdog already handles and whose result - a reset into step 1 - is the
/// safest thing that can happen.
fn halt() -> ! {
    loop {
        esp_idf_hal::delay::FreeRtos::delay_ms(1000);
    }
}

/// The station MAC, from which the default identity is derived.
fn read_mac() -> [u8; 6] {
    let mut mac = [0u8; 6];
    // SAFETY: writes exactly six bytes to the buffer; no other preconditions.
    unsafe {
        esp_idf_sys::esp_read_mac(
            mac.as_mut_ptr(),
            esp_idf_sys::esp_mac_type_t_ESP_MAC_WIFI_STA,
        );
    }
    mac
}
