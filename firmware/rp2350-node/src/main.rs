//! Rhizo Edge Node image for the Raspberry Pi Pico 2 W (ADR-022).
//!
//! # Boot order, the same as the ESP image's
//!
//! 1. The pump output is constructed at the stop pulse before anything else.
//! 2. The hardware watchdog starts.
//! 3. State is loaded from the reserved flash region; a new boot identity is
//!    minted and an interrupted dose is reported before anything networked.
//! 4. The provisioning console runs (USB serial), for five seconds when the
//!    node is provisioned and until it is otherwise.
//! 5. Optional peripherals are validated; an invalid set disables them all.
//! 6. Wi-Fi, DHCP and MQTT v1, retried with a backoff.
//!
//! A panic drives the pump line low and resets the chip.

#![no_std]
#![no_main]

extern crate alloc;

mod board;
mod camera;
mod console;
mod diag;
mod download;
mod hw;
mod led;
mod manage;
mod node;
mod ota;
mod resources;
mod sleep;

use alloc::boxed::Box;
use core::mem::MaybeUninit;

use cyw43::JoinOptions;
use cyw43_pio::{DEFAULT_CLOCK_DIVIDER, PioSpi};
use embassy_executor::Spawner;
use embassy_rp::bind_interrupts;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::peripherals::{DMA_CH0, PIO0, TRNG, USB};
use embassy_rp::pio::{InterruptHandler as PioInterruptHandler, Pio};
use embassy_time::{Duration, Timer, with_timeout};
use embassy_usb::class::cdc_acm::{CdcAcmClass, State as CdcState};
use embedded_alloc::LlffHeap;
use rhizo_node_app::ports::{NvsStore, Pump, Rng, Watchdog};
use rhizo_node_app::provision::{Console, ConsoleResponse};
use static_cell::StaticCell;

#[global_allocator]
static HEAP: LlffHeap = LlffHeap::empty();
/// The heap, also reported as `heap_bytes`.
pub const HEAP_BYTES: usize = 160 * 1024;

/// The RP2350 boot ROM's image definition: a secure Arm executable.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: embassy_rp::block::ImageDef = embassy_rp::block::ImageDef::secure_exe();

bind_interrupts!(struct Irqs {
    PIO0_IRQ_0 => PioInterruptHandler<PIO0>;
    USBCTRL_IRQ => embassy_rp::usb::InterruptHandler<USB>;
    TRNG_IRQ => embassy_rp::trng::InterruptHandler<TRNG>;
    DMA_IRQ_0 => embassy_rp::dma::InterruptHandler<DMA_CH0>;
});

/// Drives the pump line low, leaves the message for the next start's
/// diagnostics and resets. An allocation failure arrives here too.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    hw::pump_line_low(board::PUMP_GPIO);
    diag::note(diag::Restart::Panic, diag::panic_line(info).as_str());
    cortex_m::peripheral::SCB::sys_reset()
}

type RadioRunner = cyw43::Runner<'static, cyw43::SpiBus<Output<'static>, PioSpi<'static, PIO0, 0>>>;

#[embassy_executor::task]
async fn radio_task(runner: RadioRunner) -> ! {
    runner.run().await
}

#[embassy_executor::task]
async fn net_task(mut runner: embassy_net::Runner<'static, cyw43::NetDriver<'static>>) -> ! {
    runner.run().await
}

/// Set once the radio is up: the end of the boot that has a deadline.
static BOOTED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// A boot that has not brought the radio up by then is hung in an `await`,
/// which a running executor would otherwise keep feeding.
const BOOT_DEADLINE_MS: u64 = 45_000;

/// Feeds the watchdog while the executor is running. A synchronous stall (a
/// dose, a flash write) stops this task, and the watchdog then resets; so does
/// a boot that misses its deadline.
#[embassy_executor::task]
async fn watchdog_task() -> ! {
    loop {
        if hw::RUN_OPEN.load(core::sync::atomic::Ordering::SeqCst) {
            // A pump run feeds the watchdog itself, with the run guard: never
            // the ordinary timeout over it.
        } else if BOOTED.load(core::sync::atomic::Ordering::Relaxed)
            || hw::monotonic_ms() < BOOT_DEADLINE_MS
        {
            hw::HwWatchdog.feed();
        } else {
            log::error!("boot missed its deadline; the watchdog resets");
            diag::note(diag::Restart::Software, "boot deadline missed");
            loop {
                Timer::after_secs(1).await;
            }
        }
        Timer::after_secs(1).await;
    }
}

/// Stays here with the pump undriven, keeping the console alive.
async fn halt() -> ! {
    log::error!("halted; the pump is not driven");
    loop {
        Timer::after_secs(1).await;
    }
}

#[embassy_executor::main]
#[allow(clippy::too_many_lines)]
async fn main(spawner: Spawner) {
    {
        static mut MEMORY: [MaybeUninit<u8>; HEAP_BYTES] = [MaybeUninit::uninit(); HEAP_BYTES];
        // SAFETY: called once, before any allocation.
        #[allow(static_mut_refs)]
        unsafe {
            HEAP.init(MEMORY.as_ptr() as usize, HEAP_BYTES);
        }
    }
    let p = embassy_rp::init(embassy_rp::config::Config::default());
    // After the clocks and resets of `init`, before the first sleep of the
    // executor: the RP2350 sleep fix (sleep.rs).
    sleep::rp2350_sleep_fix();
    // Why this start happened, read before anything can leave a new note.
    diag::init();
    // After a restart through the watchdog: one more, a clean one (sleep.rs).
    sleep::clean_start();

    // 1. The pump, at the stop pulse, before anything else.
    let mut board = board::take(board::Units {
        pwm7: p.PWM_SLICE7,
        pump: p.PIN_15,
        pwm0: p.PWM_SLICE0,
        light1: p.PIN_16,
        light2: p.PIN_17,
        tank: p.PIN_10,
        leak: p.PIN_11,
        tank_high: p.PIN_12,
        uart0: p.UART0,
        uart_tx: p.PIN_0,
        uart_rx: p.PIN_1,
        i2c0: p.I2C0,
        sda: p.PIN_4,
        scl: p.PIN_5,
    });
    board.pump.off();

    // The console, so everything after this is visible.
    console::init_log();
    let driver = embassy_rp::usb::Driver::new(p.USB, Irqs);
    // 0x2e8a:0x0009 is the Pico SDK's USB serial id for RP2350 boards. Not
    // 0x000f: that is the boot ROM's own BOOTSEL device, and Windows binds
    // picotool's driver to it.
    let mut usb_config = embassy_usb::Config::new(0x2e8a, 0x0009);
    usb_config.manufacturer = Some("Rhizo Edge");
    usb_config.product = Some("rhizo-node rp2350");
    usb_config.max_power = 100;
    static CONFIG_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static BOS_DESC: StaticCell<[u8; 256]> = StaticCell::new();
    static CONTROL_BUF: StaticCell<[u8; 64]> = StaticCell::new();
    static CDC_STATE: StaticCell<CdcState<'static>> = StaticCell::new();
    let mut builder = embassy_usb::Builder::new(
        driver,
        usb_config,
        CONFIG_DESC.init([0; 256]),
        BOS_DESC.init([0; 256]),
        &mut [],
        CONTROL_BUF.init([0; 64]),
    );
    let class = CdcAcmClass::new(&mut builder, CDC_STATE.init(CdcState::new()), 64);
    spawner.spawn(console::usb_task(builder.build()).unwrap_or_else(|_| unreachable!()));
    spawner.spawn(console::serial_task(class).unwrap_or_else(|_| unreachable!()));
    log::info!(
        "boot: pump at the stop pulse first (board profile {}), firmware {}, reset reason {}",
        board::PROFILE,
        rhizo_node_app::FIRMWARE_VERSION,
        diag::reset_reason()
    );
    let (chip_reset, watchdog_reason) = diag::raw_latches();
    log::info!(
        "reset latches: CHIP_RESET {chip_reset:#010x}, WATCHDOG.REASON {watchdog_reason:#x}; chip {}",
        diag::chip_revision()
    );
    if let Some(panic) = diag::last_panic() {
        log::error!("the last start ended in a panic: {panic}");
    }

    // 2. The watchdog.
    hw::start_watchdog(p.WATCHDOG);
    spawner.spawn(watchdog_task().unwrap_or_else(|_| unreachable!()));

    // 3. State and identity.
    let flash = hw::open_flash(p.FLASH);
    let mut nvs = rhizo_node_app::flash_store::SlotStore::new(
        hw::StateFlash::new(flash.clone(), hw::STATE_BASE),
        hw::SLOT_SIZE,
    );
    let records = manage::Records(rhizo_node_app::flash_store::SlotStore::new(
        hw::RegionFlash::new(flash.clone(), hw::RECORD_BASE),
        hw::RECORD_SLOT_SIZE,
    ));
    let slots = ota::TwoSlot::new(flash);
    let mut rng = hw::HwRng(embassy_rp::trng::Trng::new(
        p.TRNG,
        Irqs,
        embassy_rp::trng::Config::default(),
    ));
    let blank = nvs.is_blank();
    let (mut state, fresh) = rhizo_node_app::persist::PersistedState::load_or_fresh(&nvs);
    if fresh {
        log::warn!("state empty or unreadable; starting fresh and reporting nvs_reset");
    }
    // An image that cannot read the stored state fails its self-test, and the
    // bootloader returns to the previous one (ADR-026 §7).
    let manage = manage::Manage::boot(records, slots, !fresh || blank);
    // Why this start happened, and what a sleep left in the AON domain.
    sleep::aon_start();
    spawner.spawn(sleep::calibrate_task().unwrap_or_else(|_| unreachable!()));
    let retained = sleep::take_retained(state.boot_generation);
    let wake_reason = sleep::wake_reason(&retained);
    let aon_now = sleep::aon_ms();
    let timer_wake = wake_reason == rhizo_mqtt_contract::payload::WakeReason::Timer;
    let led_config = state.provisioning.indicator.unwrap_or_default();
    let start_event = if diag::reset_reason() == "watchdog" {
        rhizo_node_app::indicator::Event::WatchdogReset
    } else if timer_wake {
        rhizo_node_app::indicator::Event::Wake
    } else {
        rhizo_node_app::indicator::Event::ColdBoot
    };
    let slept_ms = timer_wake.then(|| aon_now.saturating_sub(retained.sleep.slept_at_ms));
    let credited = rhizo_node_app::budget::restore_sleep_accounting(
        &mut state,
        wake_reason,
        timer_wake.then_some(&retained.sleep),
        aon_now,
    );
    log::info!(
        "wake_reason {wake_reason:?}, slept_ms {slept_ms:?}, credited {} ms, lposc {} Hz, aon {} ms",
        credited.0,
        sleep::lposc_hz(),
        aon_now
    );
    let [seq, timer, power_state, vreg] = sleep::registers();
    log::info!(
        "POWMAN SEQ_CFG {seq:#010x} TIMER {timer:#010x} STATE {power_state:#010x} VREG_CTRL {vreg:#010x}"
    );
    let identity = rhizo_node_app::identity::begin_boot(&mut state, None, &mut rng);
    if let Some(result) = rhizo_node_app::recovery::report_interrupted(&mut state, &mut nvs) {
        log::warn!(
            "interrupted dose {} reported with delivered_ml = null",
            result.command_id
        );
    }
    if nvs.store(&state).is_err() {
        log::error!("state commit failed at boot");
        halt().await;
    }

    // The radio, for its MAC and later the network.
    static FIRMWARE: &cyw43::Aligned<cyw43::A4, [u8]> =
        &cyw43::Aligned(*cyw43_firmware::CYW43_43439A0);
    let nvram = cyw43::aligned_bytes!(concat!(env!("OUT_DIR"), "/nvram.bin"));
    let pwr = Output::new(p.PIN_23, Level::Low);
    let cs = Output::new(p.PIN_25, Level::High);
    let mut pio = Pio::new(p.PIO0, Irqs);
    let spi = PioSpi::new(
        &mut pio.common,
        pio.sm0,
        DEFAULT_CLOCK_DIVIDER,
        pio.irq0,
        cs,
        p.PIN_24,
        p.PIN_29,
        embassy_rp::dma::Channel::new(p.DMA_CH0, Irqs),
    );
    static RADIO: StaticCell<cyw43::State> = StaticCell::new();
    let (net_device, mut control, runner) =
        cyw43::new(RADIO.init(cyw43::State::new()), pwr, spi, FIRMWARE, nvram).await;
    spawner.spawn(radio_task(runner).unwrap_or_else(|_| unreachable!()));
    control.init(cyw43_firmware::CYW43_43439A0_CLM).await;
    control
        .set_power_management(cyw43::PowerManagementMode::PowerSave)
        .await;
    let mac = control.address().await;
    // The network and the status LED share the radio's control channel.
    static RADIO_CONTROL: StaticCell<led::Radio> = StaticCell::new();
    let control: &'static led::Radio = RADIO_CONTROL.init(embassy_sync::mutex::Mutex::new(control));
    // The status LED (led.rs) works from here on; the Wi-Fi join holds the
    // radio for seconds, so the start pattern waits until it is up.
    led::init(led_config);
    let mut start_event = Some(start_event);
    spawner.spawn(led::task(control).unwrap_or_else(|_| unreachable!()));
    BOOTED.store(true, core::sync::atomic::Ordering::Relaxed);
    log::info!("radio up after {} ms", hw::monotonic_ms());
    let Some(node_id) = rhizo_node_app::identity::resolve(&state, mac) else {
        log::error!("no usable Node identity; provision one over USB serial");
        halt().await
    };
    log::info!(
        "identity {node_id}, boot_generation {}",
        identity.boot_generation
    );

    // 4. Provisioning. A timer wake skips the window: nobody is typing, and
    // five seconds would double the time awake. Any reset or power-on opens
    // it, so a sleeping Node is one replug away from its console.
    let provisioned =
        state.provisioning.wifi_ssid.is_some() && state.provisioning.mqtt_host.is_some();
    if !timer_wake || !provisioned {
        provision(&mut state, &mut nvs).await;
    }

    // 5. Optional peripherals and sensors.
    let soil_config = state.provisioning.soil.clone();
    let Ok(transport) = soil_config.transport() else {
        log::error!("soil configuration invalid");
        halt().await
    };
    let peripherals = {
        let wanted = state.provisioning.peripherals.clone();
        let soil_addresses: &[u8] = if soil_config.kind == "sen0601" {
            &soil_config.addresses
        } else {
            &[]
        };
        let board_lights = u8::try_from(board.lights.len()).unwrap_or(0);
        let mut checked = match wanted.validate(soil_addresses, board_lights) {
            Ok(()) => wanted,
            Err(error) => {
                log::error!("peripherals: {error}; optional peripherals disabled");
                rhizo_node_app::env::Peripherals::default()
            }
        };
        // The allocator again at boot (ADR-031 §2). The camera runtime is not
        // built for this family yet, so a provisioned camera is reported and
        // kept off; its pins stay untouched.
        // No `pump.switch` group on this board: the console refuses
        // `pump-switch`, so a stored record never asks for one.
        let inputs = state.provisioning.water_inputs;
        if let Err(conflict) = rhizo_node_app::resources::allocate(
            &resources::RESOURCES,
            &rhizo_node_app::resources::wanted(&checked, soil_config.kind == "sen0601", inputs),
        ) {
            log::error!(
                "resources: {}; optional peripherals disabled",
                conflict.describe()
            );
            checked = rhizo_node_app::env::Peripherals::default();
        }
        checked
    };
    rhizo_node_app::inputs::CONTACT_SENSE.set(&peripherals);
    let (state_soil_rs485, state_inputs) = (
        soil_config.kind == "sen0601",
        state.provisioning.water_inputs,
    );
    let camera_ledger = state.camera_ledger.clone();
    let soil_needs_bus = transport == rhizo_node_app::sensors::SoilTransport::SerialBus;
    let modbus = if soil_needs_bus || peripherals.par.is_some() {
        board
            .soil_bus
            .take()
            .map(|factory| rhizo_node_app::sensors::share(factory()))
    } else {
        None
    };
    let i2c = if peripherals.needs_i2c() {
        board.i2c.take().map(|factory| factory())
    } else {
        None
    };
    let env = rhizo_node_app::env::EnvSensors::new(peripherals.clone());
    let lights = rhizo_node_app::lights::LightBank::new(
        &peripherals.lights,
        core::mem::take(&mut board.lights),
    );
    let Ok(soil) = rhizo_node_app::sensors::SoilAdapters::new_shared(soil_config, modbus.clone())
    else {
        log::error!("soil adapter could not be constructed");
        halt().await
    };

    let (Some(ssid), Some(host)) = (
        state.provisioning.wifi_ssid.clone(),
        state.provisioning.mqtt_host.clone(),
    ) else {
        log::warn!(
            "unprovisioned: run `provision wifi <ssid> <psk>`, \
             `provision mqtt <host> <user> <pass>`, then `provision commit`"
        );
        halt().await
    };
    let psk = state.provisioning.wifi_psk.clone().unwrap_or_default();
    let user = state.provisioning.mqtt_user.clone();
    let pass = state.provisioning.mqtt_pass.clone();

    // 6. Network.
    let mut seed = [0u8; 8];
    rng.fill(&mut seed);
    static RESOURCES: StaticCell<embassy_net::StackResources<4>> = StaticCell::new();
    let (stack, net_runner) = embassy_net::new(
        net_device,
        embassy_net::Config::dhcpv4(embassy_net::DhcpConfig::default()),
        RESOURCES.init(embassy_net::StackResources::new()),
        u64::from_le_bytes(seed),
    );
    spawner.spawn(net_task(net_runner).unwrap_or_else(|_| unreachable!()));
    // The camera on core 1 (PRD 200), when provisioned and allocated.
    let camera_fits = peripherals.camera.is_some()
        && rhizo_node_app::resources::allocate(
            &resources::RESOURCES,
            &rhizo_node_app::resources::wanted(&peripherals, state_soil_rs485, state_inputs),
        )
        .is_ok_and(|a| a.has("camera.spi"));
    if let (true, Some(provision)) = (camera_fits, peripherals.camera) {
        let units = camera::Units {
            core1: p.CORE1,
            spi0: p.SPI0,
            sck: p.PIN_18,
            mosi: p.PIN_19,
            miso: p.PIN_20,
            cs: p.PIN_21,
        };
        if camera::start(units, provision, camera_ledger.clone().unwrap_or_default()) {
            spawner.spawn(camera::net_task(stack).unwrap_or_else(|_| unreachable!()));
            log::info!("camera on core 1");
        }
    }

    let power_mode = rhizo_node_app::config::power_mode(&state);
    let mut node = node::Node {
        config_rejected: None,
        state,
        nvs,
        pump: board.pump,
        contacts: board.contacts,
        identity,
        node_id,
        rng,
        soil,
        env,
        lights,
        i2c,
        modbus,
        clock: rhizo_node_app::clock::HubClock::new(),
        ring: rhizo_node_app::telemetry::TelemetryRing::new(),
        daily_clock: rhizo_node_app::budget::DailyClock::default(),
        display: rhizo_node_app::display::StatusDisplay::new(peripherals.oled),
        last_batch: None,
        rssi_dbm: None,
        free_heap: || HEAP.free(),
        manage,
        cycle: rhizo_node_app::power::WakeCycle::new(power_mode, wake_reason, 0),
        wake: rhizo_node_app::wake::WakeWork::new(retained.log.resume(wake_reason), slept_ms),
        ipv4: None,
        net: None,
    };
    log::info!(
        "power mode {:?}, {:?}",
        node.cycle.mode(),
        node.wake.report()
    );

    let mut attempt = 0u32;
    let mut next_sample_ms = 0u64;
    loop {
        let options = if psk.is_empty() {
            JoinOptions::new_open()
        } else {
            JoinOptions::new(psk.as_bytes())
        };
        // A broker session can end while the radio stays associated. Joining
        // again then fails inside the driver with IOCTL error -5, which
        // `cyw43` 0.7 turns into a panic (seen on the board): join only when
        // the link is down.
        node::keep_awake(&mut node, hw::monotonic_ms());
        let joined = stack.is_link_up() || {
            let mut radio = control.lock().await;
            // The join holds the radio, and so the LED, for seconds: dark
            // meanwhile, not frozen in the middle of a pattern.
            led::dark_while_joining(&mut radio).await;
            radio.join(&ssid, options).await.is_ok()
        };
        let mut slept = false;
        if joined {
            if with_timeout(Duration::from_secs(20), stack.wait_config_up())
                .await
                .is_ok()
            {
                node.wake.wifi_up(hw::monotonic_ms());
                // The first time the radio is free: the start, seen whole.
                if let Some(event) = start_event.take() {
                    led::event(event);
                    if !timer_wake {
                        led::event(rhizo_node_app::indicator::Event::Ready);
                    }
                }
                node.rssi_dbm = i16::try_from(control.lock().await.get_rssi().await).ok();
                node.ipv4 = stack.config_v4().map(|c| c.address.address());
                log::info!(
                    "wifi up, rssi {:?} dBm, address {:?}",
                    node.rssi_dbm,
                    node.ipv4
                );
                match node::session(&mut node, stack, &host, user.as_deref(), pass.as_deref()).await
                {
                    Ok(node::SessionEnd::Sleep) => {
                        attempt = 0;
                        node::sleep(&mut node).await;
                        slept = true;
                    }
                    Err(error) => log::warn!("session ended: {error:?}"),
                }
            } else {
                log::warn!("no DHCP lease");
            }
        } else {
            log::warn!("wifi join failed");
        }
        // A battery Node that could not reach its Hub in its time sleeps
        // unannounced and tries again at the next wake (ADR-018), never
        // during an update.
        let budget = rhizo_node_app::config::awake_budget_seconds(&node.state);
        if !slept
            && !node.manage.blocks_sleep()
            && node
                .cycle
                .request_unannounced_sleep(hw::monotonic_ms(), budget)
                .is_ok()
        {
            log::warn!("no Hub in this wake's time; sleeping unannounced");
            node::sleep(&mut node).await;
        }
        // Back off, sampling into the ring meanwhile; the pump stays off. A
        // battery wake never backs off past the time it has left.
        attempt = attempt.saturating_add(1);
        let mut backoff_ms = (1_000u64 << attempt.min(6)).min(60_000);
        if let Some(left) = node.cycle.reach_hub_left_ms(hw::monotonic_ms(), budget) {
            backoff_ms = backoff_ms.min(left.max(250));
        }
        let until = hw::monotonic_ms().saturating_add(backoff_ms);
        while hw::monotonic_ms() < until {
            node::indicate(&node, false);
            node::sample_offline(&mut node, &mut next_sample_ms);
            Timer::after_millis(250).await;
        }
    }
}

/// The provisioning console, before the network (the ESP image's order).
async fn provision(state: &mut rhizo_node_app::persist::PersistedState, nvs: &mut impl NvsStore) {
    let provisioned =
        state.provisioning.wifi_ssid.is_some() && state.provisioning.mqtt_host.is_some();
    let mut console = Console::open(state).with_board(&resources::RESOURCES);
    let mut editing = false;
    log::info!("serial provisioning ready; input is not echoed; commit persists and reboots");
    let deadline = hw::monotonic_ms().saturating_add(5000);
    loop {
        let wait = if provisioned && !editing {
            let left = deadline.saturating_sub(hw::monotonic_ms());
            if left == 0 {
                console.close();
                return;
            }
            Duration::from_millis(left)
        } else {
            Duration::from_secs(3600)
        };
        let Ok(text) = with_timeout(wait, console::LINES.receive()).await else {
            continue;
        };
        editing = true;
        match console.handle_durable(&text, state, nvs) {
            Ok(ConsoleResponse::Committed) => {
                log::info!("provisioning committed; rebooting");
                diag::note(diag::Restart::Software, "provisioning committed");
                Timer::after_millis(200).await;
                cortex_m::peripheral::SCB::sys_reset();
            }
            Ok(ConsoleResponse::Shown(view)) => log::info!("{view}"),
            Ok(ConsoleResponse::Staged(field)) => log::info!("provisioning staged: {field}"),
            Ok(ConsoleResponse::Unknown(_) | ConsoleResponse::Refused) => {
                log::warn!("provisioning command refused");
            }
            Err(_) => log::error!("provisioning commit failed; previous credentials retained"),
        }
    }
}

/// Keeps `Box` in scope for the board's trait objects.
#[allow(dead_code)]
type Unused = Box<()>;
