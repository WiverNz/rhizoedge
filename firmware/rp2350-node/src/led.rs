//! The status LED of the Pico 2 W (docs/hardware/status-led.md).
//!
//! On the W the LED is not on an RP2350 pin: GP25 is the radio's SPI chip
//! select. It hangs on the CYW43439's own `WL_GPIO0`, set through the radio's
//! control channel. So it lights only once the radio firmware runs (about a
//! second after a start) and is dark whenever the radio is off: before a
//! sleep the radio's power line goes low, and the LED with it.
//!
//! What it shows is decided by the shared [`Indicator`]; this module only
//! keeps it and moves its answer to the LED. The radio is shared with the
//! network: a pass that finds it busy (a Wi-Fi join holds it for seconds) is
//! skipped, never waited for, so the LED cannot delay the network, and the
//! network can at most freeze the LED for a moment.

use core::cell::RefCell;

use embassy_futures::select::select;
use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Timer, with_timeout};
use rhizo_node_app::indicator::{Event, Health, Indicator, IndicatorConfig};

use crate::hw::monotonic_ms;

/// The radio's control channel, shared by the network and the LED.
pub type Radio = Mutex<CriticalSectionRawMutex, cyw43::Control<'static>>;

/// The radio GPIO that drives the LED.
const LED_GPIO: u8 = 0;
/// How often the LED follows the indicator.
const TICK_MS: u64 = 25;

static STATE: BlockingMutex<CriticalSectionRawMutex, RefCell<Option<Indicator>>> =
    BlockingMutex::new(RefCell::new(None));

fn with(f: impl FnOnce(&mut Indicator, u64)) {
    let now = monotonic_ms();
    STATE.lock(|s| {
        if let Some(indicator) = s.borrow_mut().as_mut() {
            f(indicator, now);
        }
    });
}

/// Starts the indicator with the owner's setting.
pub fn init(config: IndicatorConfig) {
    let now = monotonic_ms();
    STATE.lock(|s| *s.borrow_mut() = Some(Indicator::new(config, now)));
}

/// Something happened once.
pub fn event(event: Event) {
    with(|i, now| i.event(event, now));
}

/// The loop's newest snapshot (ignored while the console demo runs).
pub fn health(health: Health) {
    if DEMO.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    with(|i, now| i.health(health, now));
}

static DEMO: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The console's `ledshow <name>`: one pattern, an event once, a state for
/// 12 s. Unknown names list the known ones.
pub async fn show_one(name: &str) {
    use rhizo_node_app::indicator::HEALTH_FRESH_MS;
    let up = Health {
        connected: true,
        ..Health::default()
    };
    let state = match name {
        "connecting" => Some(Health::default()),
        "healthy" => Some(up),
        "recoverable" => Some(Health {
            recoverable: true,
            ..up
        }),
        "critical" => Some(Health {
            critical: true,
            ..up
        }),
        "pump" => Some(Health {
            pump_active: true,
            ..up
        }),
        _ => None,
    };
    let once = match name {
        "cold-boot" => Some(Event::ColdBoot),
        "watchdog" => Some(Event::WatchdogReset),
        "ready" => Some(Event::Ready),
        "sleep" => Some(Event::EnteringSleep),
        "wake" => Some(Event::Wake),
        _ => None,
    };
    if state.is_none() && once.is_none() && name != "identify" {
        log::warn!(
            "ledshow cold-boot|watchdog|ready|sleep|wake|connecting|healthy|recoverable|critical|pump|identify"
        );
        return;
    }
    DEMO.store(true, core::sync::atomic::Ordering::Relaxed);
    // Dark around it: no fresh health, so no heartbeat.
    with(|i, now| i.health(up, now.saturating_sub(HEALTH_FRESH_MS + 1)));
    Timer::after_secs(2).await;
    log::info!("ledshow: {name}");
    if let Some(e) = once {
        event(e);
        Timer::after_secs(4).await;
    } else if let Some(h) = state {
        with(|i, now| i.health(h, now));
        Timer::after_secs(12).await;
    } else {
        identify();
        Timer::after_secs(16).await;
    }
    with(|i, now| i.health(up, now.saturating_sub(HEALTH_FRESH_MS + 1)));
    Timer::after_secs(1).await;
    log::info!("ledshow: {name} done");
    DEMO.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// The console's `ledtest`: every pattern once, named in the log, for a
/// person watching the board. About 80 s; changes nothing but the LED.
pub async fn demo() {
    use rhizo_node_app::indicator::HEALTH_FRESH_MS;
    DEMO.store(true, core::sync::atomic::Ordering::Relaxed);
    // Dark between the events: no fresh health, so no heartbeat.
    let dark = || {
        with(|i, now| {
            i.health(
                Health {
                    connected: true,
                    ..Health::default()
                },
                now.saturating_sub(HEALTH_FRESH_MS + 1),
            );
        });
    };
    let show = |h: Health| with(|i, now| i.health(h, now));
    dark();
    for (name, e, ms) in [
        ("cold boot: 3 short", Event::ColdBoot, 1_400),
        (
            "watchdog reset: 1 long, 2 short",
            Event::WatchdogReset,
            3_050,
        ),
        ("ready: 1 long", Event::Ready, 2_000),
        ("entering sleep: 2 long", Event::EnteringSleep, 3_800),
        ("wake: 2 short", Event::Wake, 650),
    ] {
        log::info!("ledtest: {name}");
        event(e);
        Timer::after_millis(ms + 2_000).await;
    }
    let up = Health {
        connected: true,
        ..Health::default()
    };
    for (name, h, secs) in [
        ("connecting: even, once a second", Health::default(), 6),
        ("healthy: short flash every 10 s", up, 21),
        (
            "recoverable error: 3 slower, every 3 s",
            Health {
                recoverable: true,
                ..up
            },
            9,
        ),
        (
            "critical: 5 fast, every 2 s",
            Health {
                critical: true,
                ..up
            },
            8,
        ),
        (
            "pump: steady",
            Health {
                pump_active: true,
                ..up
            },
            4,
        ),
    ] {
        log::info!("ledtest: {name}");
        show(h);
        Timer::after_secs(secs).await;
    }
    log::info!("ledtest: identify: fast, 15 s");
    show(up);
    identify();
    Timer::after_secs(16).await;
    log::info!("ledtest: done");
    DEMO.store(false, core::sync::atomic::Ordering::Relaxed);
}

/// Flash so a person finds the board.
pub fn identify() {
    with(|i, now| i.identify(now));
}

/// Dark now: the Node sleeps.
pub fn sleeping() {
    with(|i, _| i.sleeping());
}

/// Steady on before a dose: the dose blocks the executor, so this task does
/// not run during it. Bounded and without waiting for a busy radio: the pump
/// never waits for the LED.
pub async fn dose_starts() {
    with(|i, now| {
        i.health(
            Health {
                connected: true,
                pump_active: true,
                ..Health::default()
            },
            now,
        );
    });
    // The task sets the LED now; at most 20 ms, then the dose goes ahead
    // whatever the LED did.
    WRITTEN.reset();
    KICK.signal(());
    let _ = with_timeout(Duration::from_millis(20), WRITTEN.wait()).await;
}

/// After a dose: the loop's next snapshot decides again.
pub fn dose_ended() {
    with(|i, now| {
        i.health(
            Health {
                connected: true,
                ..Health::default()
            },
            now,
        )
    });
}

static KICK: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static WRITTEN: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// The LED off, by the holder of the radio, before a Wi-Fi join holds it
/// for seconds; the task writes its own state again after.
pub async fn dark_while_joining(control: &mut cyw43::Control<'static>) {
    control.gpio_set(LED_GPIO, false).await;
    REWRITE.store(true, core::sync::atomic::Ordering::Relaxed);
}

static REWRITE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Moves the indicator's answer to the LED.
#[embassy_executor::task]
pub async fn task(radio: &'static Radio) -> ! {
    let mut lit: Option<bool> = None;
    let mut shown = None;
    loop {
        let now = monotonic_ms();
        let (on, now_shown) = STATE.lock(|s| {
            s.borrow_mut()
                .as_mut()
                .map_or((false, None), |i| (i.poll(now).on, Some(i.shown())))
        });
        if REWRITE.swap(false, core::sync::atomic::Ordering::Relaxed) {
            lit = None;
        }
        if now_shown != shown {
            shown = now_shown;
            log::info!("led: {shown:?}");
        }
        if lit != Some(on)
            && let Ok(mut control) = radio.try_lock()
        {
            control.gpio_set(LED_GPIO, on).await;
            lit = Some(on);
        }
        WRITTEN.signal(());
        let _ = select(Timer::after_millis(TICK_MS), KICK.wait()).await;
    }
}
