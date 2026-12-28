//! RP2350 implementations of `rhizo_node_app::ports`.
//!
//! Nothing here decides anything. The pump's run is the shared
//! `pump_run::Drive` state machine; this module only supplies its pulse
//! output, its clock, the run guard and the independent stop conditions.

use alloc::boxed::Box;
use alloc::rc::Rc;
use core::cell::RefCell;

use embassy_rp::Peri;
use embassy_rp::flash::{Blocking as FlashBlocking, Flash};
use embassy_rp::i2c::{Blocking, I2c};
use embassy_rp::peripherals::{FLASH, I2C0, TRNG};
use embassy_rp::pwm::{Config as PwmConfig, Pwm};
use embassy_rp::trng::Trng;
use embassy_rp::uart::Uart;
use embassy_rp::watchdog::Watchdog as RpWatchdog;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Duration, Instant, block_for};
use rhizo_node_app::flash_store::RawFlash;
use rhizo_node_app::inputs::Contacts;
use rhizo_node_app::ports::{
    I2cBus, LightOutput, NvsError, Pump, PumpError, Rng, SensorError, Watchdog,
};
use rhizo_node_app::pump_run::{
    AckWatch, AlwaysPowered, Drive, PumpArming, PumpOutput, Step, may_continue,
};
use rhizo_node_app::sensors::Exchange;

/// Milliseconds since boot. Monotonic, from the RP2350 timer.
#[must_use]
pub fn monotonic_ms() -> u64 {
    Instant::now().as_millis()
}

// ---------------------------------------------------------------- watchdog

/// The hardware watchdog's ordinary timeout.
pub const WATCHDOG_TIMEOUT: Duration = Duration::from_secs(8);
/// The timeout while the pump runs: the run guard (see [`ServoPump`]).
pub const RUN_GUARD_TIMEOUT: Duration = Duration::from_millis(500);

static WATCHDOG: Mutex<CriticalSectionRawMutex, RefCell<Option<RpWatchdog>>> =
    Mutex::new(RefCell::new(None));

/// Starts the hardware watchdog. A reset it causes leaves the pump undriven.
/// What a watchdog reset resets: everything the power-on state machine
/// sequences (RP2350 `PSM_WDSEL_BITS`), except the two oscillators, as the
/// Pico SDK's `watchdog_enable`.
pub const WDSEL: u32 = 0x01ff_ffff & !((1 << 2) | (1 << 3));

pub fn start_watchdog(peripheral: Peri<'static, embassy_rp::peripherals::WATCHDOG>) {
    let mut watchdog = RpWatchdog::new(peripheral);
    watchdog.pause_on_debug(true);
    watchdog.start(WATCHDOG_TIMEOUT);
    // embassy-rp 0.10 writes the RP2040 layout of PSM.WDSEL; on the RP2350 it
    // leaves both processors, SIO and XIP out of a watchdog reset.
    embassy_rp::pac::PSM
        .wdsel()
        .write_value(embassy_rp::pac::psm::regs::Wdsel(WDSEL));
    WATCHDOG.lock(|w| *w.borrow_mut() = Some(watchdog));
}

/// Set while a pump run is open. The watchdog task does not feed then: the
/// run feeds it itself with [`RUN_GUARD_TIMEOUT`] on every step, so a run
/// whose steps stop (a stalled loop, a lost task) resets the chip within half
/// a second whether the run waits synchronously or asynchronously.
pub static RUN_OPEN: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn feed_for(timeout: Duration) {
    WATCHDOG.lock(|w| {
        if let Some(w) = w.borrow_mut().as_mut() {
            w.feed(timeout);
        }
    });
}

/// The `Watchdog` port.
pub struct HwWatchdog;

impl Watchdog for HwWatchdog {
    fn feed(&mut self) {
        feed_for(WATCHDOG_TIMEOUT);
    }
}

// -------------------------------------------------------------------- pump

/// DFR0523 servo-pulse timing, the same as the ESP image's.
pub const PULSE_HZ: u32 = 50;
const STOP_US: u16 = 1500;
const FORWARD_US: u16 = 600;
/// Consecutive unsafe contact polls that stop a run (debounce).
const UNSAFE_POLLS: u8 = 3;

/// Operator arming since this boot, set from an applied configuration.
pub static ARMING: PumpArming = PumpArming::new();
/// An inbound acknowledgement waiting to leave; a run ends once one has
/// waited `ACK_STALL_MS` (a stop may be queued behind it).
pub static ACK_WATCH: AckWatch = AckWatch::new();

/// A 50 Hz frame with a 1 MHz count, so `compare` is the pulse in µs.
fn servo_config() -> PwmConfig {
    let mut config = PwmConfig::default();
    let mhz = embassy_rp::clocks::clk_sys_freq() / 1_000_000;
    config.divider = u8::try_from(mhz).unwrap_or(150).into();
    config.top = u16::try_from(1_000_000 / PULSE_HZ - 1).unwrap_or(19_999);
    config.compare_a = STOP_US;
    config.compare_b = STOP_US;
    config
}

struct ServoOutput {
    pwm: Pwm<'static>,
    config: PwmConfig,
}

impl ServoOutput {
    fn pulse(&mut self, us: u16) {
        self.config.compare_a = us;
        self.config.compare_b = us;
        self.pwm.set_config(&self.config);
    }
}

impl PumpOutput for ServoOutput {
    fn forward(&mut self) -> Result<(), PumpError> {
        self.pulse(FORWARD_US);
        Ok(())
    }
    fn stop(&mut self) -> Result<(), PumpError> {
        self.pulse(STOP_US);
        Ok(())
    }
}

/// The DFR0523 on a PWM channel.
///
/// # The run guard
///
/// The ESP image stops the pump from an independent timer. Here the
/// independent stop is the hardware watchdog: while the pump runs it is fed
/// only from the run's own poll, with [`RUN_GUARD_TIMEOUT`], so a run whose
/// loop stops polling resets the chip within half a second, and the external
/// pull-down holds the driver input low through the reset.
pub struct ServoPump {
    output: ServoOutput,
    contacts: Rc<dyn Fn() -> Contacts>,
    faulted: bool,
}

impl ServoPump {
    /// Constructs the output already at the stop pulse.
    #[must_use]
    pub fn new(pwm: Pwm<'static>, contacts: Rc<dyn Fn() -> Contacts>) -> Self {
        let mut output = ServoOutput {
            pwm,
            config: servo_config(),
        };
        output.pulse(STOP_US);
        Self {
            output,
            contacts,
            faulted: false,
        }
    }

    /// The stop configuration, used before the PWM is enabled.
    #[must_use]
    pub fn stop_config() -> PwmConfig {
        servo_config()
    }
}

/// An open run of a [`ServoPump`]: the shared [`Drive`] and the interlock
/// count, from [`ServoPump::begin`] to [`ServoPump::end`].
pub struct ServoRun {
    drive: Drive,
    unsafe_polls: u8,
}

impl ServoPump {
    /// Opens the stepped run of a gated dose: only `start_water` makes a
    /// [`WaterDose`], so a stepped run is as gated as `run_for` (ADR-008).
    /// From here until [`Self::end`] only the run feeds the watchdog
    /// ([`RUN_OPEN`]).
    ///
    /// # Errors
    /// [`PumpError::Faulted`] after an earlier driver failure.
    pub fn begin(
        &mut self,
        dose: &rhizo_node_app::command::WaterDose,
    ) -> Result<ServoRun, PumpError> {
        self.open(dose.allowed_ms())
    }

    fn open(&mut self, ms: u32) -> Result<ServoRun, PumpError> {
        if self.faulted {
            return Err(PumpError::Faulted);
        }
        RUN_OPEN.store(true, core::sync::atomic::Ordering::SeqCst);
        feed_for(RUN_GUARD_TIMEOUT);
        Ok(ServoRun {
            drive: Drive::new(ms, 0),
            unsafe_polls: 0,
        })
    }

    /// One step of the run at the current monotonic time. Permission is the
    /// operator arming and the contacts, as in every run: a disarm (a stop
    /// received meanwhile) or `UNSAFE_POLLS` unsafe polls end it at once.
    /// Feeds the run guard before every wait it asks for.
    pub fn step(&mut self, run: &mut ServoRun) -> Step {
        let contacts = self.contacts.clone();
        let polls = &mut run.unsafe_polls;
        let step = run.drive.step(
            &mut self.output,
            &mut AlwaysPowered,
            monotonic_ms(),
            &mut || {
                let now = contacts();
                *polls = if now.tank_closed && now.leak_closed {
                    0
                } else {
                    polls.saturating_add(1)
                };
                may_continue(&ARMING, &ACK_WATCH, monotonic_ms()) && *polls < UNSAFE_POLLS
            },
        );
        if matches!(step, Step::Wait(_)) {
            feed_for(RUN_GUARD_TIMEOUT);
        }
        step
    }

    /// Closes a run with how it ended: the ordinary watchdog again, and a
    /// driver failure marks the pump faulted with its output stopped.
    ///
    /// # Errors
    /// [`PumpError::Faulted`] when the run failed.
    pub fn end(&mut self, outcome: Result<u32, PumpError>) -> Result<u32, PumpError> {
        feed_for(WATCHDOG_TIMEOUT);
        RUN_OPEN.store(false, core::sync::atomic::Ordering::SeqCst);
        if outcome.is_err() {
            self.faulted = true;
            self.off();
            return Err(PumpError::Faulted);
        }
        outcome
    }
}

impl rhizo_node_app::stepped::SteppedPump for ServoPump {
    type Run = ServoRun;
    fn begin(&mut self, dose: &rhizo_node_app::command::WaterDose) -> Result<ServoRun, PumpError> {
        ServoPump::begin(self, dose)
    }
    fn step(&mut self, run: &mut ServoRun) -> Step {
        ServoPump::step(self, run)
    }
    fn end(&mut self, outcome: Result<u32, PumpError>) -> Result<u32, PumpError> {
        let outcome = ServoPump::end(self, outcome);
        self.off();
        outcome
    }
    /// A run dropped before its end: output stopped, the ordinary watchdog
    /// again, and the pump faulted until the next boot.
    fn abort(&mut self) {
        self.off();
        let _ = ServoPump::end(self, Err(PumpError::Faulted));
        log::error!("dose dropped before its end: pump stopped");
    }
}

impl Pump for ServoPump {
    fn run_for(&mut self, ms: u32) -> Result<u32, PumpError> {
        let mut run = self.open(ms)?;
        loop {
            match self.step(&mut run) {
                Step::Wait(ms) => block_for(Duration::from_millis(u64::from(ms))),
                Step::Done(outcome) => return self.end(outcome),
            }
        }
    }

    fn off(&mut self) {
        let _ = self.output.stop();
    }

    fn is_faulted(&self) -> bool {
        self.faulted
    }
}

// ------------------------------------------------------------------ lights

/// DFR0457 PWM frequency, the same as the ESP image's (the module accepts up
/// to 1 kHz).
pub const LIGHT_PWM_HZ: u32 = 500;
const LIGHT_TOP: u16 = 49_999;

/// Both channels of one PWM slice at zero duty.
#[must_use]
pub fn light_config() -> PwmConfig {
    let mut config = PwmConfig::default();
    let count_hz = LIGHT_PWM_HZ * (u32::from(LIGHT_TOP) + 1);
    let divider = embassy_rp::clocks::clk_sys_freq() / count_hz;
    config.divider = u8::try_from(divider.max(1)).unwrap_or(6).into();
    config.top = LIGHT_TOP;
    config.compare_a = 0;
    config.compare_b = 0;
    config
}

struct LightSlice {
    pwm: Pwm<'static>,
    config: PwmConfig,
}

/// One light channel on half of a shared slice.
pub struct PwmLight {
    slice: Rc<RefCell<LightSlice>>,
    channel_b: bool,
}

/// Splits a slice into its two light channels, both off.
#[must_use]
pub fn light_pair(pwm: Pwm<'static>) -> [Box<dyn LightOutput>; 2] {
    let slice = Rc::new(RefCell::new(LightSlice {
        pwm,
        config: light_config(),
    }));
    [
        Box::new(PwmLight {
            slice: slice.clone(),
            channel_b: false,
        }),
        Box::new(PwmLight {
            slice,
            channel_b: true,
        }),
    ]
}

impl LightOutput for PwmLight {
    fn set_permille(&mut self, permille: u16) -> Result<(), PumpError> {
        let mut slice = self.slice.borrow_mut();
        let span = u32::from(slice.config.top) + 1;
        let duty = u16::try_from(span * u32::from(permille.min(1000)) / 1000).unwrap_or(0);
        if self.channel_b {
            slice.config.compare_b = duty;
        } else {
            slice.config.compare_a = duty;
        }
        let config = slice.config.clone();
        slice.pwm.set_config(&config);
        Ok(())
    }

    fn off(&mut self) {
        let _ = self.set_permille(0);
    }
}

// --------------------------------------------------------------------- I2C

/// I2C0 at 100 kHz, blocking.
pub struct RpI2c(pub I2c<'static, I2C0, Blocking>);

impl I2cBus for RpI2c {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
        self.0
            .blocking_write(address, bytes)
            .map_err(|_| SensorError::ReadFailed)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), SensorError> {
        self.0
            .blocking_write_read(address, bytes, out)
            .map_err(|_| SensorError::ReadFailed)
    }
    fn read(&mut self, address: u8, out: &mut [u8]) -> Result<(), SensorError> {
        self.0
            .blocking_read(address, out)
            .map_err(|_| SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, ms: u32) {
        block_for(Duration::from_millis(u64::from(ms)));
    }
}

// -------------------------------------------------------------------- UART

/// A Modbus RTU exchange on UART0 at 9600 8N1 through the DFR0845, with the
/// same framing and timeouts as the ESP image's.
pub fn exchange(mut uart: Uart<'static, embassy_rp::uart::Blocking>) -> Box<Exchange> {
    use embedded_hal_nb::serial::Read;
    Box::new(move |request, response| {
        block_for(Duration::from_millis(5));
        while Read::read(&mut uart).is_ok() {}
        uart.blocking_write(request)
            .map_err(|_| SensorError::ReadFailed)?;
        uart.blocking_flush().map_err(|_| SensorError::ReadFailed)?;
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut len = 0;
        let mut expected = response.len();
        while len < expected {
            match Read::read(&mut uart) {
                Ok(byte) => {
                    response[len] = byte;
                    len += 1;
                }
                Err(embedded_hal_nb::nb::Error::WouldBlock) if Instant::now() < deadline => {}
                Err(_) => return Err(SensorError::ReadFailed),
            }
            if len >= 2 && response[1] & 0x80 != 0 {
                expected = 5;
            } else if len >= 3 && response[1] == 3 {
                expected = (5 + usize::from(response[2])).min(response.len());
            }
        }
        block_for(Duration::from_millis(5));
        if Read::read(&mut uart).is_ok() {
            return Err(SensorError::ReadFailed);
        }
        Ok(len)
    })
}

// ------------------------------------------------------------------- flash

/// Flash size of the Pico 2 W.
pub const FLASH_SIZE: usize = 4 * 1024 * 1024;
/// The reserved state region: the last 64 KiB, outside the image (memory.x).
pub const STATE_BASE: u32 = (FLASH_SIZE - 64 * 1024) as u32;
/// Bytes per slot; the ESP store's blob limit is also 32 KiB.
pub const SLOT_SIZE: u32 = 32 * 1024;
/// The update record (manage.rs): 8 KiB right below the state, outside the
/// image (memory.x).
pub const RECORD_BASE: u32 = STATE_BASE - 8 * 1024;
/// Bytes per record slot: one erase sector.
pub const RECORD_SLOT_SIZE: u32 = 4 * 1024;

/// The flash, shared by the regions. One executor, so a `RefCell` suffices.
pub type SharedFlash = Rc<RefCell<Flash<'static, FLASH, FlashBlocking, FLASH_SIZE>>>;

/// Opens the flash.
#[must_use]
pub fn open_flash(flash: Peri<'static, FLASH>) -> SharedFlash {
    Rc::new(RefCell::new(Flash::new_blocking(flash)))
}

/// One reserved region. Erase and program run from RAM with interrupts held
/// off (embassy-rp), so nothing executes from flash while it is busy; the
/// second core is not started.
pub struct RegionFlash {
    flash: SharedFlash,
    base: u32,
}

/// The state region.
pub type StateFlash = RegionFlash;

impl RegionFlash {
    /// A region from `base`.
    #[must_use]
    pub fn new(flash: SharedFlash, base: u32) -> Self {
        Self { flash, base }
    }
}

impl RawFlash for RegionFlash {
    fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), NvsError> {
        self.flash
            .borrow_mut()
            .blocking_read(self.base + offset, out)
            .map_err(|_| NvsError::WriteFailed)
    }
    fn erase(&mut self, from: u32, to: u32) -> Result<(), NvsError> {
        self.flash
            .borrow_mut()
            .blocking_erase(self.base + from, self.base + to)
            .map_err(|_| NvsError::WriteFailed)
    }
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvsError> {
        self.flash
            .borrow_mut()
            .blocking_write(self.base + offset, bytes)
            .map_err(|_| NvsError::WriteFailed)
    }
}

// --------------------------------------------------------------------- RNG

/// The RP2350 TRNG.
pub struct HwRng(pub Trng<'static, TRNG>);

impl Rng for HwRng {
    fn fill(&mut self, out: &mut [u8]) {
        self.0.blocking_fill_bytes(out);
    }
}

// ------------------------------------------------------------------- panic

/// Takes the pump pin from the PWM and drives it low through SIO, so the
/// driver input is low before and through the reset that follows. Register
/// writes only: it runs in the panic handler, where nothing else is usable.
pub fn pump_line_low(gpio: usize) {
    use embassy_rp::pac;
    let bit = 1u32 << gpio;
    pac::SIO.gpio_out(0).value_clr().write_value(bit);
    pac::SIO.gpio_oe(0).value_set().write_value(bit);
    // FUNCSEL 5 is SIO.
    pac::IO_BANK0.gpio(gpio).ctrl().write(|w| w.set_funcsel(5));
    pac::PADS_BANK0.gpio(gpio).modify(|w| {
        w.set_od(false);
        w.set_iso(false);
    });
}
