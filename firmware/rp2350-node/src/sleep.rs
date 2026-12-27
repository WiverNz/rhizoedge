//! Deep sleep on the RP2350: the switched core powered down by POWMAN, woken
//! by the always-on (AON) timer (ADR-022, ADR-018).
//!
//! # What this is, and what it is not
//!
//! A real hardware state, the one the Pico SDK's `low_power_pstate_until_aon_timer`
//! uses (pico-sdk `pico_low_power`, `hardware_powman`): all four power domains
//! of POWMAN off (switched core, XIP cache, both SRAM banks). Only the AON
//! domain runs: POWMAN, its timer on the low-power oscillator and its eight
//! scratch registers. The wake is a reset: the boot ROM starts the image again,
//! as an ESP32 wakes from deep sleep, and `CHIP_RESET.HAD_SWCORE_PD` tells it so.
//! It is not a software delay: nothing executes, RAM is not kept, USB is gone.
//!
//! # What survives
//!
//! The AON timer counts milliseconds through the sleep, so the slept time is
//! measured, not assumed. The sleep accounting (`RtcSleepState`) and the wake
//! counters (`WakeLog`) go into the eight scratch registers, in the word forms
//! `node-app` defines. Everything else is in flash.
//!
//! # Outputs during the sleep
//!
//! The pad latches hold the last level of each pin while the core is off, so
//! the pump line and the radio's power line (`WL_ON`, GP23) are driven low
//! through SIO first. The external pull-down on the pump line (ADR-022) holds
//! it when the latches do not.
//!
//! # Registers
//!
//! POWMAN registers take the password `0x5afe` in their upper half on every
//! write, the atomic set and clear aliases included; the scratch and boot
//! registers do not.

use embassy_rp::pac;
use rhizo_mqtt_contract::payload::WakeReason;
use rhizo_node_app::power::RtcSleepState;
use rhizo_node_app::wake::WakeLog;

const PASSWORD: u32 = 0x5afe_0000;
const SET: usize = 0x2000;
const CLEAR: usize = 0x3000;

// POWMAN.TIMER
const TIMER_RUN: u32 = 1 << 1;
const TIMER_ALARM_ENAB: u32 = 1 << 4;
const TIMER_PWRUP_ON_ALARM: u32 = 1 << 5;
const TIMER_ALARM: u32 = 1 << 6;
const TIMER_USE_LPOSC: u32 = 1 << 8;
const TIMER_USING_LPOSC: u32 = 1 << 17;
// POWMAN.STATE
const STATE_REQ_ALL_OFF: u32 = 0xf << 4;
const STATE_REQ_IGNORED: u32 = 1 << 8;
const STATE_BAD_SW_REQ: u32 = 1 << 10;
const STATE_WAITING: u32 = 1 << 12;
// Others
const VREG_CTRL_UNLOCK: u32 = 1 << 13;
const SEQ_CFG_HW_PWRUP_SRAM: u32 = 0b11;
/// Keep LPOSC, the AON timer's clock, running while the core is down.
const SEQ_CFG_RUN_LPOSC_IN_LP: u32 = 1 << 8;
const INTE_TIMER: u32 = 1 << 1;
const DBG_PWRCFG_IGNORE: u32 = 1;
/// The radio's power line on the Pico 2 W.
const WL_ON_GPIO: usize = 23;
/// Shortest sleep: an alarm closer than this could fire before the power-down.
pub const MIN_SLEEP_MS: u64 = 1_000;

fn ptr<T: Copy>(reg: pac::common::Reg<T, pac::common::RW>) -> *mut u32 {
    reg.as_ptr().cast::<u32>()
}

/// A password write.
fn write(reg: *mut u32, value: u32) {
    // SAFETY: a POWMAN register address from the PAC.
    unsafe { core::ptr::write_volatile(reg, PASSWORD | value) }
}

fn set_bits(reg: *mut u32, bits: u32) {
    // SAFETY: the atomic set alias of a POWMAN register.
    unsafe { core::ptr::write_volatile((reg as usize + SET) as *mut u32, PASSWORD | bits) }
}

fn clear_bits(reg: *mut u32, bits: u32) {
    // SAFETY: the atomic clear alias of a POWMAN register.
    unsafe { core::ptr::write_volatile((reg as usize + CLEAR) as *mut u32, PASSWORD | bits) }
}

fn read(reg: *mut u32) -> u32 {
    // SAFETY: a POWMAN register address from the PAC.
    unsafe { core::ptr::read_volatile(reg) }
}

/// Starts the AON timer on the low-power oscillator if it does not run yet.
/// It keeps its count across a sleep; a power-on starts it at zero.
pub fn aon_start() {
    let timer = ptr(pac::POWMAN.timer());
    if read(timer) & TIMER_USING_LPOSC == 0 {
        set_bits(timer, TIMER_USE_LPOSC);
    }
    if read(timer) & TIMER_RUN == 0 {
        set_bits(timer, TIMER_RUN);
    }
}

/// Milliseconds on the AON timer.
#[must_use]
pub fn aon_ms() -> u64 {
    let upper = ptr(pac::POWMAN.read_time_upper());
    let lower = ptr(pac::POWMAN.read_time_lower());
    let mut hi = read(upper);
    loop {
        let lo = read(lower);
        let next = read(upper);
        if next == hi {
            return (u64::from(hi) << 32) | u64::from(lo);
        }
        hi = next;
    }
}

/// The LPOSC frequency POWMAN assumes, in Hz, for the log.
#[must_use]
pub fn lposc_hz() -> u32 {
    let int = read(ptr(pac::POWMAN.lposc_freq_khz_int())) & 0x3f;
    let frac = read(ptr(pac::POWMAN.lposc_freq_khz_frac())) & 0xffff;
    int * 1000 + frac * 1000 / 65_536
}

/// The POWMAN registers that decide a sleep, for the boot log: `SEQ_CFG`,
/// `TIMER`, `STATE`, `VREG_CTRL`.
#[must_use]
pub fn registers() -> [u32; 4] {
    [
        read(ptr(pac::POWMAN.seq_cfg())),
        read(ptr(pac::POWMAN.timer())),
        read(ptr(pac::POWMAN.state())),
        read(ptr(pac::POWMAN.vreg_ctrl())),
    ]
}

/// What a sleep leaves for the next start.
#[derive(Clone, Copy, Debug)]
pub struct Retained {
    /// The sleep accounting, when the words are a sleep of this image.
    pub sleep: RtcSleepState,
    /// The wake counters; `WakeLog::resume` checks them.
    pub log: WakeLog,
}

fn scratch(n: usize) -> *mut u32 {
    ptr(pac::POWMAN.scratch(n))
}

/// The scratch words still hold what a sleep sealed: no wake has read them
/// yet. Power-on resets POWMAN and so clears them.
#[must_use]
pub fn retained_pending() -> bool {
    (0..8).any(|i| read(scratch(i)) != 0)
}

/// Reads and then clears the scratch words, so a later reset that is not a
/// wake never finds them.
#[must_use]
pub fn take_retained(stored_boot_generation: u64) -> Retained {
    let mut words = [0u32; 8];
    for (i, w) in words.iter_mut().enumerate() {
        *w = read(scratch(i));
        // SAFETY: a scratch register; no password.
        unsafe { core::ptr::write_volatile(scratch(i), 0) };
    }
    Retained {
        sleep: RtcSleepState::from_words(
            [words[0], words[1], words[2], words[3], words[4]],
            stored_boot_generation,
        ),
        log: WakeLog::from_words([words[5], words[6], words[7]]),
    }
}

/// Why this start happened: a timer wake only after a power-down of the core
/// with valid retained words; the watchdog when its latch says so.
#[must_use]
pub fn wake_reason(retained: &Retained) -> WakeReason {
    if woke_from_power_down() && retained.sleep.checksum_valid() {
        WakeReason::Timer
    } else if crate::diag::reset_reason() == "watchdog" {
        WakeReason::Watchdog
    } else {
        WakeReason::ColdBoot
    }
}

/// `CHIP_RESET.HAD_SWCORE_PD`: this start followed a power-down of the core.
#[must_use]
pub fn woke_from_power_down() -> bool {
    pac::POWMAN.chip_reset().read().had_swcore_pd()
}

/// A GPIO driven low through SIO, taken from any function. Register writes
/// only.
fn line_low(gpio: usize) {
    let bit = 1u32 << gpio;
    pac::SIO.gpio_out(0).value_clr().write_value(bit);
    pac::SIO.gpio_oe(0).value_set().write_value(bit);
    pac::IO_BANK0.gpio(gpio).ctrl().write(|w| w.set_funcsel(5));
    pac::PADS_BANK0.gpio(gpio).modify(|w| {
        w.set_od(false);
        w.set_iso(false);
    });
}

/// Why POWMAN refused the power-down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The alarm would be too close.
    TooShort,
    /// A power-up request was pending (`REQ_IGNORED`).
    Ignored,
    /// The state is not one POWMAN accepts (`BAD_SW_REQ`).
    BadState,
    /// `WAITING` did not come up.
    NotWaiting,
    /// The AON timer does not count.
    TimerStopped,
    /// The alarm did not fire in its self-test.
    AlarmDead,
    /// POWMAN accepted the request, but the core kept running.
    NoPowerDown,
}

fn set_alarm(at: u64) {
    let timer = ptr(pac::POWMAN.timer());
    clear_bits(timer, TIMER_ALARM_ENAB);
    write(ptr(pac::POWMAN.alarm_time_15to0()), (at & 0xffff) as u32);
    write(
        ptr(pac::POWMAN.alarm_time_31to16()),
        ((at >> 16) & 0xffff) as u32,
    );
    write(
        ptr(pac::POWMAN.alarm_time_47to32()),
        ((at >> 32) & 0xffff) as u32,
    );
    write(
        ptr(pac::POWMAN.alarm_time_63to48()),
        ((at >> 48) & 0xffff) as u32,
    );
    clear_bits(timer, TIMER_ALARM);
    set_bits(timer, TIMER_ALARM_ENAB);
}

/// The AON timer counts and its alarm fires: an alarm 50 ms ahead, without
/// power-up, must latch within half a second. A Node that would never wake
/// does not go to sleep.
///
/// # Errors
/// [`Refused::TimerStopped`] or [`Refused::AlarmDead`].
pub fn alarm_self_test() -> Result<(), Refused> {
    let timer = ptr(pac::POWMAN.timer());
    clear_bits(timer, TIMER_PWRUP_ON_ALARM);
    let start = aon_ms();
    set_alarm(start + 50);
    let until = embassy_time::Instant::now() + embassy_time::Duration::from_millis(500);
    let mut fired = false;
    while embassy_time::Instant::now() < until {
        if read(timer) & TIMER_ALARM != 0 {
            fired = true;
            break;
        }
    }
    let counted = aon_ms().saturating_sub(start);
    clear_bits(timer, TIMER_ALARM_ENAB);
    clear_bits(timer, TIMER_ALARM);
    log::info!(
        "AON self-test: timer {:#x}, counted {counted} ms, alarm {}",
        read(timer),
        if fired { "fired" } else { "did not fire" }
    );
    if counted == 0 {
        Err(Refused::TimerStopped)
    } else if !fired {
        Err(Refused::AlarmDead)
    } else {
        Ok(())
    }
}

/// Powers the core down until `sleep_ms` from now. Returns only when POWMAN
/// refused; the caller then restarts. Pump and radio lines go low first.
pub fn enter(sleep_ms: u64, state: RtcSleepState, log: WakeLog) -> Refused {
    let mut words = [0u32; 8];
    for (w, v) in words
        .iter_mut()
        .zip(state.to_words().iter().chain(log.to_words().iter()))
    {
        *w = *v;
    }
    power_down(sleep_ms, words, false)
}

/// Marks the scratch words of a console `sleeptest`: no sleep accounting
/// matches it, so the wake reads as a start after a power-down, nothing more.
const TEST_MARK: u32 = 0x5eed_7e57;

/// The console's `sleeptest`: the same power-down as [`enter`], at once, for
/// the diagnosis of a wake (sleep.rs). Returns only when POWMAN refused.
pub fn test_enter(sleep_ms: u64, plain: bool) -> Refused {
    power_down(sleep_ms, [TEST_MARK; 8], plain)
}

/// Every POWMAN register up to `INTS`, then the blocks a boot-ROM restart
/// may leave as it found them (clocks, oscillators, power-on state machine,
/// watchdog, ticks), for a comparison of two kinds of start.
#[must_use]
pub fn dump() -> alloc::string::String {
    let mut out = alloc::string::String::new();
    dump_block(&mut out, "POWMAN", pac::POWMAN.as_ptr().cast(), 0xf0);
    dump_block(&mut out, "CLOCKS", pac::CLOCKS.as_ptr().cast(), 0xd0);
    dump_block(&mut out, "PSM", pac::PSM.as_ptr().cast(), 0x10);
    dump_block(&mut out, "XOSC", pac::XOSC.as_ptr().cast(), 0x20);
    dump_block(&mut out, "ROSC", pac::ROSC.as_ptr().cast(), 0x40);
    dump_block(&mut out, "WATCHDOG", pac::WATCHDOG.as_ptr().cast(), 0x30);
    dump_block(&mut out, "TICKS", pac::TICKS.as_ptr().cast(), 0x60);
    out
}

fn dump_block(out: &mut alloc::string::String, name: &str, base: *const u32, len: usize) {
    use core::fmt::Write as _;
    for row in (0..len / 4).step_by(8) {
        let _ = write!(out, "{name} +{:#04x}:", row * 4);
        for i in row..(row + 8).min(len / 4) {
            // SAFETY: inside the register block named, `len` bytes long.
            let v = unsafe { core::ptr::read_volatile(base.add(i)) };
            let _ = write!(out, " {v:08x}");
        }
        out.push('\n');
    }
}

/// `plain`: wait in WFI with nothing that wakes the core, as the Pico SDK
/// does; the hardware watchdog, still armed, is then the guard against a
/// power-down that never comes.
fn power_down(sleep_ms: u64, words: [u32; 8], plain: bool) -> Refused {
    if sleep_ms < MIN_SLEEP_MS {
        return Refused::TooShort;
    }
    cortex_m::interrupt::disable();
    line_low(crate::board::PUMP_GPIO);
    line_low(WL_ON_GPIO);
    quiet(!plain);
    park_core1();

    for (i, w) in words.iter().enumerate() {
        // SAFETY: a scratch register; no password.
        unsafe { core::ptr::write_volatile(scratch(i), *w) };
    }
    // Boot normally from flash after the wake, not through a boot vector.
    for n in 0..4 {
        // SAFETY: a boot register; no password.
        unsafe { core::ptr::write_volatile(ptr(pac::POWMAN.boot(n)), 0) };
    }

    set_bits(ptr(pac::POWMAN.dbg_pwrcfg()), DBG_PWRCFG_IGNORE);
    aon_start();
    set_bits(ptr(pac::POWMAN.vreg_ctrl()), VREG_CTRL_UNLOCK);
    // Sleep (all off) and wake (all on) differ in both SRAM banks; the timer
    // that wakes the core needs its oscillator during the sleep.
    clear_bits(ptr(pac::POWMAN.seq_cfg()), SEQ_CFG_HW_PWRUP_SRAM);
    set_bits(ptr(pac::POWMAN.seq_cfg()), SEQ_CFG_RUN_LPOSC_IN_LP);

    let timer = ptr(pac::POWMAN.timer());
    let at = aon_ms().saturating_add(sleep_ms);
    set_bits(ptr(pac::POWMAN.inte()), INTE_TIMER);
    set_alarm(at);
    set_bits(timer, TIMER_PWRUP_ON_ALARM);

    let state_reg = ptr(pac::POWMAN.state());
    clear_bits(state_reg, STATE_REQ_IGNORED);
    write(state_reg, STATE_REQ_ALL_OFF);
    let now = read(state_reg);
    let refused = if now & STATE_REQ_IGNORED != 0 {
        Some(Refused::Ignored)
    } else if now & STATE_BAD_SW_REQ != 0 {
        Some(Refused::BadState)
    } else if (0..500).any(|_| read(state_reg) & STATE_WAITING != 0) {
        None
    } else {
        Some(Refused::NotWaiting)
    };
    if let Some(refused) = refused {
        clear_bits(timer, TIMER_PWRUP_ON_ALARM | TIMER_ALARM_ENAB);
        for i in 0..8 {
            // SAFETY: a scratch register; no password.
            unsafe { core::ptr::write_volatile(scratch(i), 0) };
        }
        return refused;
    }
    if plain {
        loop {
            cortex_m::asm::wfi();
        }
    }
    // The power-down follows within microseconds of the processor sleeping.
    // Still running after 3000 SysTick periods means it did not happen:
    // report and restart, never hang. SysTick runs on the core's own clock.
    let mut ticks = 0u32;
    while ticks < 3000 {
        cortex_m::asm::wfi();
        if systick_wrapped() {
            ticks += 1;
        }
        // Masked, the SysTick request stays pending and the next WFI would
        // return at once: clear it, so the core sleeps a millisecond again.
        // SAFETY: ICSR.PENDSTCLR.
        unsafe { core::ptr::write_volatile(SCB_ICSR, 1 << 25) };
    }
    clear_bits(timer, TIMER_PWRUP_ON_ALARM | TIMER_ALARM_ENAB);
    Refused::NoPowerDown
}

/// POWMAN powers the switched core down only once both processors sleep
/// (RP2350 datasheet 6.2.3.1). Core 1 may run the camera, or may be wherever
/// a restart through the boot ROM left it: reset it, so it waits in the boot
/// ROM for a launch, asleep, as after a power-on (the Pico SDK's
/// `multicore_reset_core1`).
fn park_core1() {
    let psm = pac::PSM;
    psm.frce_off().modify(|w| w.set_proc1(true));
    while !psm.frce_off().read().proc1() {}
    psm.frce_off().modify(|w| w.set_proc1(false));
    // Out of reset, core 1's boot ROM drains its mailbox and answers with a
    // zero in ours: then it waits.
    let fifo = pac::SIO.fifo();
    for _ in 0..1_000_000 {
        if fifo.st().read().vld() {
            let _ = fifo.rd().read();
            break;
        }
    }
}

const SYST_CSR: *mut u32 = 0xe000_e010 as *mut u32;
const SYST_RVR: *mut u32 = 0xe000_e014 as *mut u32;
const SYST_CVR: *mut u32 = 0xe000_e018 as *mut u32;
const SCB_ICSR: *mut u32 = 0xe000_ed04 as *mut u32;
const NVIC_ICER: *mut u32 = 0xe000_e180 as *mut u32;
const NVIC_ICPR: *mut u32 = 0xe000_e280 as *mut u32;

/// Nothing may stay pending, or every WFI returns at once and the core
/// never sleeps (the Pico SDK stops USB for the same reason): USB off with
/// its pull-up, so the host sees a clean disconnect; every interrupt
/// disabled and cleared; SysTick at 1 ms as the only wake of the WFI below.
fn quiet(systick: bool) {
    pac::USB.sie_ctrl().modify(|w| w.set_pullup_en(false));
    pac::USB.main_ctrl().modify(|w| w.set_controller_en(false));
    for i in 0..2 {
        // SAFETY: NVIC clear-enable and clear-pending registers.
        unsafe {
            core::ptr::write_volatile(NVIC_ICER.add(i), u32::MAX);
            core::ptr::write_volatile(NVIC_ICPR.add(i), u32::MAX);
        }
    }
    if !systick {
        // SAFETY: SysTick off and its request cleared: nothing wakes the WFI.
        unsafe {
            core::ptr::write_volatile(SYST_CSR, 0);
            core::ptr::write_volatile(SCB_ICSR, 1 << 25);
        }
        return;
    }
    let reload = embassy_rp::clocks::clk_sys_freq() / 1000 - 1;
    // SAFETY: SysTick registers; no handler runs with interrupts masked.
    unsafe {
        core::ptr::write_volatile(SYST_RVR, reload);
        core::ptr::write_volatile(SYST_CVR, 0);
        // Processor clock, exception request on, enabled.
        core::ptr::write_volatile(SYST_CSR, 0b111);
    }
}

fn systick_wrapped() -> bool {
    // SAFETY: reading COUNTFLAG clears it.
    unsafe { core::ptr::read_volatile(SYST_CSR) & (1 << 16) != 0 }
}

const NVIC_ISER: *mut u32 = 0xe000_e100 as *mut u32;
const NVIC_ISPR: *mut u32 = 0xe000_e200 as *mut u32;
/// The first IRQ no peripheral uses on the RP2350 (`SPARE_IRQ_0`).
const DUMMY_IRQ: usize = 46;

/// POWMAN.WDSEL: a watchdog reset puts POWMAN and its timer back to their
/// defaults, resets the switched core and runs the power-on sequence:
/// everything a power-on resets but the debug port and the double-tap flag.
/// Latched as `HAD_WATCHDOG_RESET_POWMAN`.
const POWMAN_WDSEL_RESET_POWMAN: u32 = 1 << 4;
/// The same reset, without relying on `clk_ref`; latched apart, as
/// `HAD_WATCHDOG_RESET_POWMAN_ASYNC`, which marks the clean start.
const POWMAN_WDSEL_RESET_POWMAN_ASYNC: u32 = 1;

/// A start after a restart through the watchdog that did not reset POWMAN:
/// the boot ROM's restarts (picotool, BOOTSEL, the start after loading an
/// image).
///
/// After such a start the first power-down of the core never completes: the
/// core stops with its clocks gated and neither the AON alarm nor the
/// watchdog brings it back, until the USB cable is unplugged (seen on the
/// board eight times on 2026-12-27). Every register of POWMAN, the clocks,
/// both oscillators and the power-on state machine reads the same as after a
/// power-on, and neither the Pico SDK's sleep fix below, nor parking core 1,
/// nor a software reset, nor a watchdog reset of the switched core alone
/// cures it. A power-on does, and so does a watchdog reset that resets POWMAN
/// too (measured on the board: the test sleep then woke). A power-on line,
/// with software resets and wakes in it, is not affected.
///
/// So such a start restarts once more, through the watchdog with POWMAN
/// reset asynchronously, which the reset reason reads as `software`. While
/// the image runs, a watchdog timeout resets POWMAN too, so it never leaves
/// that state; it reads as `watchdog`. The boot ROM's own restart into
/// BOOTSEL needs the watchdog's scratch words, which a POWMAN reset clears:
/// [`shallow_watchdog`] first. Call right after `diag::init`, before
/// anything is driven: the pump line is still undriven and held low by its
/// pull-down.
pub fn clean_start() {
    if pac::WATCHDOG.reason().read().0 != 0 {
        write(ptr(pac::POWMAN.wdsel()), POWMAN_WDSEL_RESET_POWMAN_ASYNC);
        pac::WATCHDOG.ctrl().write(|w| w.set_trigger(true));
        loop {
            cortex_m::asm::nop();
        }
    }
    write(ptr(pac::POWMAN.wdsel()), POWMAN_WDSEL_RESET_POWMAN);
}

/// A watchdog reset that keeps POWMAN and the watchdog's scratch words, for
/// the boot ROM's restart into BOOTSEL.
pub fn shallow_watchdog() {
    write(ptr(pac::POWMAN.wdsel()), 0);
}

/// The RP2350 sleep fix of the Pico SDK (`runtime_init_rp2350_sleep_fix`).
///
/// After a restart through the boot ROM (the watchdog latch set: picotool,
/// `rom_reboot`, the boot ROM after loading an image) the processor's sleep
/// logic is left in a state in which a later power-down does not complete and
/// the AON alarm never brings the core back (seen on the board three times).
/// One WFI that a dummy interrupt ends at once puts it right. Runs from RAM
/// with every interrupt masked, after the clock setup (as the SDK's runtime
/// init orders it): run before `embassy_rp::init`, the clock and reset setup
/// that follows undid it, and the first sleep still hung.
pub fn rp2350_sleep_fix() {
    if pac::WATCHDOG.reason().read().0 == 0 {
        return;
    }
    cortex_m::interrupt::free(|_| {
        // SAFETY: NVIC registers; nothing else runs and no handler can.
        unsafe { sleep_fix_in_ram() }
    });
}

#[unsafe(link_section = ".data.ram_func")]
#[inline(never)]
unsafe fn sleep_fix_in_ram() {
    let mut saved = [0u32; 2];
    for (i, s) in saved.iter_mut().enumerate() {
        // SAFETY: NVIC enable registers (reading ICER returns the enabled set).
        unsafe {
            *s = core::ptr::read_volatile(NVIC_ICER.add(i));
            core::ptr::write_volatile(NVIC_ICER.add(i), u32::MAX);
        }
    }
    let (word, bit) = (DUMMY_IRQ / 32, 1u32 << (DUMMY_IRQ % 32));
    // SAFETY: pend and enable only the dummy, then sleep; the pend ends it.
    unsafe {
        core::ptr::write_volatile(NVIC_ICPR.add(word), bit);
        core::ptr::write_volatile(NVIC_ISER.add(word), bit);
        core::arch::asm!(
            ".p2align 2",
            "str r0, [r1]",
            "wfi",
            in("r0") bit,
            in("r1") NVIC_ISPR.add(word),
            options(nostack),
        );
        core::ptr::write_volatile(NVIC_ICER.add(word), bit);
        core::ptr::write_volatile(NVIC_ICPR.add(word), bit);
        for (i, s) in saved.iter().enumerate() {
            core::ptr::write_volatile(NVIC_ISER.add(i), *s);
        }
    }
}

/// Calibrates the LPOSC frequency POWMAN assumes against the system timer,
/// which runs from the crystal. Uncalibrated, the LPOSC of the first board ran
/// about 20 % slow, so a 30 s sleep lasted about 37 s. Two seconds of
/// measurement in parallel with the Wi-Fi join; written only when plausible.
#[embassy_executor::task]
pub async fn calibrate_task() {
    let (a0, s0) = (aon_ms(), embassy_time::Instant::now());
    embassy_time::Timer::after_secs(2).await;
    let (a1, s1) = (aon_ms(), embassy_time::Instant::now());
    let real_ms = (s1 - s0).as_millis();
    let counted = a1.saturating_sub(a0);
    if real_ms == 0 || counted == 0 {
        return;
    }
    let assumed = u64::from(lposc_hz());
    let actual = assumed * counted / real_ms;
    if !(20_000..=50_000).contains(&actual) {
        log::warn!("LPOSC calibration implausible: {actual} Hz; kept {assumed} Hz");
        return;
    }
    let actual = u32::try_from(actual).unwrap_or(32_768);
    let timer = ptr(pac::POWMAN.timer());
    // As the SDK: pause the timer, write the frequency, run again. The count
    // keeps its value.
    clear_bits(timer, TIMER_RUN);
    write(ptr(pac::POWMAN.lposc_freq_khz_int()), actual / 1000);
    write(
        ptr(pac::POWMAN.lposc_freq_khz_frac()),
        (actual % 1000) * 65_536 / 1000,
    );
    set_bits(timer, TIMER_RUN);
    log::info!(
        "LPOSC calibrated: {actual} Hz (was {assumed} Hz; {counted} AON ms in {real_ms} ms)"
    );
}
