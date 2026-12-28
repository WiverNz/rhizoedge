//! A pump run stepped asynchronously, with the MQTT session read alongside
//! (RP2350). Hardware-free and `no_std`: the run is the shared
//! [`crate::pump_run::Drive`] behind [`SteppedPump`], the waits and the
//! reader are the caller's futures, so every case (a stop received mid-run,
//! continuous traffic, a reader that stalls or fails, a run cancelled) is
//! tested here with a fake clock, through the same [`run_dose`] the image
//! runs.
//!
//! The rules:
//!
//! - the run is stepped until it is done, whatever the reader does: a read
//!   that stalls or fails never delays or ends a step;
//! - a configuration for this Node that disables the pump disarms it as it
//!   is received, before its acknowledgement is sent ([`receipt`], the
//!   `mqtt` feature: a stalled PUBACK or TCP flush cannot hold a stop back);
//! - a wait between steps ends as soon as the pump is disarmed, so the step
//!   that stops the output runs in the same executor turn as the receipt;
//! - the reader yields after every packet ([`yield_now`]), so continuous
//!   traffic never starves the run;
//! - what arrives during a run waits in a bounded [`Backlog`] for the
//!   session loop, in arrival order; arming stays with the session loop's
//!   apply, after the run;
//! - a run dropped before its end (the session future cancelled) stops the
//!   output through [`SteppedPump::abort`]; its dose record stays in flight,
//!   so no new dose starts until recovery reports it interrupted.

#[allow(unused_imports)]
use crate::prelude::*;

use core::future::Future;
use core::pin::pin;
use core::task::Poll;

use rhizo_mqtt_contract::payload::NodeConfig;
use rhizo_mqtt_contract::{Envelope, NodeId, Topic};

use crate::command::WaterDose;
use crate::ports::PumpError;
use crate::pump_run::{PumpArming, Step};

/// Steps a run to its end: `step` advances it, `wait(ms)` waits before the
/// next step, and a wait ends early once `stopped()` (the pump was disarmed),
/// once per run, so the stopping step comes at once without a busy loop. The
/// run's own deadlines are absolute, so a late wait never lengthens it.
pub async fn step_to_end<W, F>(
    mut step: impl FnMut() -> Step,
    mut wait: W,
    stopped: impl Fn() -> bool,
) -> Result<u32, PumpError>
where
    W: FnMut(u32) -> F,
    F: Future<Output = ()>,
{
    let mut cut_short = false;
    loop {
        match step() {
            Step::Wait(0) => {}
            Step::Wait(ms) => {
                let mut timer = pin!(wait(ms));
                let ended_early = core::future::poll_fn(|cx| {
                    if !cut_short && stopped() {
                        return Poll::Ready(true);
                    }
                    timer.as_mut().poll(cx).map(|()| false)
                })
                .await;
                cut_short |= ended_early;
            }
            Step::Done(outcome) => return outcome,
        }
    }
}

/// Runs `run` to its end with `reader` alongside, polling the reader first
/// each time. Returns the run's output and whether the reader ended first
/// (the session failed). A reader that never ends is dropped with this
/// future once the run is done. The reader must yield between packets
/// ([`yield_now`]): this only interleaves, it cannot interrupt a reader that
/// never returns.
pub async fn alongside<R, T>(run: R, reader: T) -> (R::Output, bool)
where
    R: Future,
    T: Future<Output = ()>,
{
    let mut run = pin!(run);
    let mut reader = pin!(reader);
    let mut reader_ended = false;
    core::future::poll_fn(move |cx| {
        if !reader_ended && reader.as_mut().poll(cx).is_ready() {
            reader_ended = true;
        }
        match run.as_mut().poll(cx) {
            Poll::Ready(out) => Poll::Ready((out, reader_ended)),
            Poll::Pending => Poll::Pending,
        }
    })
    .await
}

/// Pending once, waking itself: every other future of the task (the run)
/// gets its turn before this one goes on.
pub async fn yield_now() {
    let mut yielded = false;
    core::future::poll_fn(|cx| {
        if yielded {
            return Poll::Ready(());
        }
        yielded = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

/// Acts on a message as it is received: a configuration for `own` that
/// disables the pump disarms it at once. Returns whether the pump is still
/// armed. Anything else changes nothing here. Only ever disarms, so it is
/// safe on every message of a session, in a run or not.
pub fn stop_on_receipt(arming: &PumpArming, own: &NodeId, topic: &str, payload: &[u8]) -> bool {
    if let Ok(Topic::Config(id)) = Topic::parse(topic)
        && &id == own
        && let Ok(config) = Envelope::<NodeConfig>::from_json(payload)
    {
        arming.received(&config.data);
    }
    arming.is_armed()
}

/// A pump whose bounded run is stepped by its caller.
pub trait SteppedPump {
    /// The open run, from [`Self::begin`] to [`Self::end`].
    type Run;
    /// Opens the run of a gated dose (only `start_water` makes a
    /// [`WaterDose`]).
    ///
    /// # Errors
    /// The pump cannot run (faulted).
    fn begin(&mut self, dose: &WaterDose) -> Result<Self::Run, PumpError>;
    /// One step at the current monotonic time.
    fn step(&mut self, run: &mut Self::Run) -> Step;
    /// Closes a run with how it ended; the output is stopped afterwards.
    ///
    /// # Errors
    /// The run failed.
    fn end(&mut self, outcome: Result<u32, PumpError>) -> Result<u32, PumpError>;
    /// Stops the output at once: the run was dropped before its end.
    fn abort(&mut self);
}

/// Stops the output if the run is dropped before its end.
struct Open<'p, P: SteppedPump> {
    pump: &'p mut P,
    ended: bool,
}

impl<P: SteppedPump> Drop for Open<'_, P> {
    fn drop(&mut self) {
        if !self.ended {
            self.pump.abort();
        }
    }
}

/// One dose: the run stepped with `wait` between steps (ended early once
/// `stopped()`), `reader` alongside. Returns the run's outcome, the output
/// stopped, and whether the reader ended first. Dropped before its end, it
/// aborts the run (the output stops).
pub async fn run_dose<P, W, F, T>(
    pump: &mut P,
    dose: &WaterDose,
    wait: W,
    stopped: impl Fn() -> bool,
    reader: T,
) -> (Result<u32, PumpError>, bool)
where
    P: SteppedPump,
    W: FnMut(u32) -> F,
    F: Future<Output = ()>,
    T: Future<Output = ()>,
{
    let mut run = match pump.begin(dose) {
        Ok(run) => run,
        Err(e) => return (Err(e), false),
    };
    let mut open = Open { pump, ended: false };
    let (outcome, reader_ended) = {
        let steps = step_to_end(|| open.pump.step(&mut run), wait, stopped);
        alongside(steps, reader).await
    };
    open.ended = true;
    (open.pump.end(outcome), reader_ended)
}

/// Most messages a [`Backlog`] holds.
pub const BACKLOG_ITEMS: usize = 16;
/// Most payload bytes a [`Backlog`] holds (the RP2350 heap is 160 KiB).
pub const BACKLOG_BYTES: usize = 16 * 1024;

/// Messages received while the session loop was busy (a dose, a download),
/// for it to handle afterwards in arrival order. Bounded: past
/// [`BACKLOG_ITEMS`] or [`BACKLOG_BYTES`] a message is refused and the
/// backlog remembers it, so the caller reconnects (the broker sends the
/// retained configuration again; a refused command gets no result and
/// expires at the Hub, which never waters on its own). A stop never depends
/// on this queue: it disarmed on receipt.
#[derive(Debug, Default)]
pub struct Backlog<T> {
    items: Vec<T>,
    bytes: usize,
    refused: bool,
}

impl<T> Backlog<T> {
    /// Empty.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            items: Vec::new(),
            bytes: 0,
            refused: false,
        }
    }

    /// Keeps `item` (its payload `size` bytes) unless the backlog is full.
    /// Returns whether it was kept.
    pub fn push(&mut self, item: T, size: usize) -> bool {
        if self.items.len() >= BACKLOG_ITEMS || self.bytes.saturating_add(size) > BACKLOG_BYTES {
            self.refused = true;
            return false;
        }
        self.bytes += size;
        self.items.push(item);
        true
    }

    /// Everything held, oldest first, and whether a message was refused
    /// since the last take; empties it.
    pub fn take(&mut self) -> (Vec<T>, bool) {
        self.bytes = 0;
        (
            core::mem::take(&mut self.items),
            core::mem::replace(&mut self.refused, false),
        )
    }

    /// Messages held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// The stop on receipt wired into rust-mqtt, ahead of the acknowledgement.
#[cfg(feature = "mqtt")]
pub mod receipt {
    use super::{NodeId, PumpArming, stop_on_receipt};
    use crate::pump_run::AckWatch;
    use rust_mqtt::client::event::Publish;
    use rust_mqtt::client::options::TopicReference;

    /// For `Client::ack_manually_when`: the client calls it on every decoded
    /// publication *before* it sends the PUBACK and flushes, so a disabling
    /// configuration disarms however long the acknowledgement then takes,
    /// and `watch` notes from `now_ms` that an acknowledgement is waiting
    /// (the reader marks it delivered once the client hands the publication
    /// over). Always `false`: acknowledgements stay automatic. A topic alias
    /// (never sent: the client allows none) is passed over.
    pub fn gate<const S: usize, const U: usize>(
        arming: &PumpArming,
        watch: &AckWatch,
        own: &NodeId,
        publish: &Publish<'_, S, U>,
        now_ms: u64,
    ) -> bool {
        watch.decoded(now_ms);
        if let TopicReference::Name(name) | TopicReference::Mapping(name, _) = &publish.topic {
            let topic: &str = name.as_ref().as_ref();
            stop_on_receipt(arming, own, topic, &publish.message);
        }
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::command::{GateInputs, WaterStart, start_water};
    use crate::fakes::FakeNvs;
    use crate::persist::PersistedState;
    use crate::ports::NvsStore;
    use crate::pump_run::{AlwaysPowered, Drive, POLL_MS, PumpOutput};
    use core::cell::{Cell, RefCell};
    use core::task::{Context, Waker};
    use rhizo_mqtt_contract::payload::WaterCommand;
    use rhizo_mqtt_contract::safety::LeakState;
    use rhizo_mqtt_contract::{CommandId, UtcMillis};

    #[derive(Default)]
    struct Output {
        running: bool,
        stops: u32,
    }
    impl PumpOutput for Output {
        fn forward(&mut self) -> Result<(), PumpError> {
            self.running = true;
            Ok(())
        }
        fn stop(&mut self) -> Result<(), PumpError> {
            self.running = false;
            self.stops += 1;
            Ok(())
        }
    }

    /// Polls a future to its end with a no-op waker; every pending poll is
    /// one turn of the executor.
    fn block_on<F: Future>(f: F) -> F::Output {
        let mut f = pin!(f);
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..1_000_000 {
            if let Poll::Ready(out) = f.as_mut().poll(&mut cx) {
                return out;
            }
        }
        panic!("the future never finished");
    }

    /// A wait on the fake clock: pending once (other futures get a turn),
    /// then the clock has moved on by `ms`.
    fn wait<'c>(clock: &'c Cell<u64>, ms: u32) -> impl Future<Output = ()> + 'c {
        let mut first = true;
        core::future::poll_fn(move |_| {
            if first {
                first = false;
                return Poll::Pending;
            }
            clock.set(clock.get() + u64::from(ms));
            Poll::Ready(())
        })
    }

    /// A reader that delivers `messages` at their times, then stalls, or
    /// ends at `end_at` (the session failed).
    fn reader<'c>(
        clock: &'c Cell<u64>,
        arming: &'c PumpArming,
        messages: Vec<(u64, String, Vec<u8>)>,
        end_at: Option<u64>,
    ) -> impl Future<Output = ()> + 'c {
        let queue = RefCell::new(messages);
        core::future::poll_fn(move |_| {
            let now = clock.get();
            let own = NodeId::parse("node-01").unwrap();
            let mut q = queue.borrow_mut();
            while q.first().is_some_and(|(at, _, _)| *at <= now) {
                let (_, topic, payload) = q.remove(0);
                stop_on_receipt(arming, &own, &topic, &payload);
            }
            if end_at.is_some_and(|t| now >= t) {
                return Poll::Ready(());
            }
            Poll::Pending
        })
    }

    fn config(version: u32, enabled: bool) -> Vec<u8> {
        let mut c: serde_json::Value = serde_json::from_slice(include_bytes!(
            "../../../test/fixtures/protocol/valid/config.json"
        ))
        .unwrap();
        c["node_id"] = serde_json::json!("node-01");
        c["data"]["config_version"] = serde_json::json!(version);
        c["data"]["pump"]["enabled"] = serde_json::json!(enabled);
        serde_json::to_vec(&c).unwrap()
    }

    const OWN_CONFIG: &str = "rhizo/v1/nodes/node-01/config";

    fn armed() -> PumpArming {
        let arming = PumpArming::new();
        let c: Envelope<NodeConfig> = Envelope::from_json(&config(5, true)).unwrap();
        arming.applied(&c.data);
        assert!(arming.is_armed());
        arming
    }

    /// The Pico's pump on the fake clock: the shared drive, the arming as
    /// its permission, and a record of how the run was closed.
    struct FakeStepped<'c> {
        clock: &'c Cell<u64>,
        arming: &'c PumpArming,
        output: Output,
        faulted: bool,
        ended: Option<Result<u32, PumpError>>,
        aborted: bool,
        /// As the RP2350 step: a stuck acknowledgement also ends the run.
        watch: Option<&'c crate::pump_run::AckWatch>,
    }
    impl<'c> FakeStepped<'c> {
        fn new(clock: &'c Cell<u64>, arming: &'c PumpArming) -> Self {
            Self {
                clock,
                arming,
                output: Output::default(),
                faulted: false,
                ended: None,
                aborted: false,
                watch: None,
            }
        }
    }
    impl SteppedPump for FakeStepped<'_> {
        type Run = Drive;
        fn begin(&mut self, dose: &WaterDose) -> Result<Drive, PumpError> {
            if self.faulted {
                return Err(PumpError::Faulted);
            }
            Ok(Drive::new(dose.allowed_ms(), 0))
        }
        fn step(&mut self, run: &mut Drive) -> Step {
            let (arming, watch, now) = (self.arming, self.watch, self.clock.get());
            run.step(&mut self.output, &mut AlwaysPowered, now, &mut || {
                arming.is_armed() && watch.is_none_or(|w| !w.stalled(now))
            })
        }
        fn end(&mut self, outcome: Result<u32, PumpError>) -> Result<u32, PumpError> {
            self.ended = Some(outcome);
            let _ = self.output.stop();
            outcome
        }
        fn abort(&mut self) {
            self.aborted = true;
            let _ = self.output.stop();
            self.faulted = true;
        }
    }

    fn water(n: u128, ml: f32) -> WaterCommand {
        WaterCommand {
            command_id: CommandId::from_uuid(uuid::Uuid::from_u128(n)),
            requested_ml: ml,
            issued_at_ms: UtcMillis(1_000),
            expires_at_ms: UtcMillis(121_000),
        }
    }

    fn gate_inputs() -> GateInputs {
        GateInputs {
            clock_synced: true,
            now_ms: UtcMillis(2_000),
            leak: LeakState::Clear,
            tank_percent: Some(60.0),
            tank_min_percent: 15.0,
            pump_enabled: true,
            pump_faulted: false,
            pump_ml_per_second: 8.0,
        }
    }

    /// A dose of `ml` at 8 ml/s, started through the real gate.
    fn dose(state: &mut PersistedState, nvs: &mut FakeNvs, n: u128, ml: f32) -> WaterDose {
        match start_water(state, nvs, &water(n, ml), &gate_inputs()) {
            WaterStart::Dose(d) => d,
            WaterStart::Finished(h) => panic!("refused: {:?}", h.result.reason),
        }
    }

    /// One whole dose through `run_dose` with the given reader; returns the
    /// outcome, whether the reader ended, the time it finished and the pump.
    fn whole_dose<'c, T: Future<Output = ()>>(
        clock: &'c Cell<u64>,
        arming: &'c PumpArming,
        ml: f32,
        reader: T,
    ) -> (Result<u32, PumpError>, bool, u64, FakeStepped<'c>) {
        let (mut state, mut nvs) = (PersistedState::default(), FakeNvs::new());
        let d = dose(&mut state, &mut nvs, 1, ml);
        let mut pump = FakeStepped::new(clock, arming);
        let (outcome, ended) = block_on(run_dose(
            &mut pump,
            &d,
            |ms| wait(clock, ms),
            || !arming.is_armed(),
            reader,
        ));
        (outcome, ended, clock.get(), pump)
    }

    #[test]
    fn a_stop_received_mid_run_stops_the_pump_in_the_same_turn() {
        // Received at 700 ms: the wait in progress ends at once and the
        // stopping step runs before the clock moves again.
        let (clock, arming) = (Cell::new(0), armed());
        let messages = vec![(700, OWN_CONFIG.into(), config(6, false))];
        let (outcome, ended, end, pump) = whole_dose(
            &clock,
            &arming,
            40.0,
            reader(&clock, &arming, messages, None),
        );
        assert_eq!(outcome, Ok(700));
        assert_eq!(end, 700, "no further wait after the receipt");
        assert!(!pump.output.running && !pump.aborted);
        assert_eq!(pump.ended, Some(Ok(700)));
        assert!(!ended);
        assert!(!arming.is_armed());
    }

    #[test]
    fn another_nodes_or_an_enabling_config_does_not_stop_it() {
        let (clock, arming) = (Cell::new(0), armed());
        let messages = vec![
            (
                100,
                "rhizo/v1/nodes/node-02/config".into(),
                config(6, false),
            ),
            (200, OWN_CONFIG.into(), config(7, true)),
            (
                300,
                "rhizo/v1/nodes/node-01/commands/water".into(),
                b"{}".to_vec(),
            ),
        ];
        let (outcome, _, _, pump) = whole_dose(
            &clock,
            &arming,
            8.0,
            reader(&clock, &arming, messages, None),
        );
        assert_eq!(outcome, Ok(1_000));
        assert!(!pump.output.running);
    }

    #[test]
    fn a_stalled_reader_never_delays_the_run() {
        // The reader is pending for ever (a read stuck mid-packet, a PUBACK
        // that never leaves): the run still ends at its deadline.
        let (clock, arming) = (Cell::new(0), armed());
        let (outcome, ended, end, pump) =
            whole_dose(&clock, &arming, 16.0, core::future::pending::<()>());
        assert_eq!(outcome, Ok(2_000));
        assert!(end <= 2_000 + u64::from(POLL_MS));
        assert!(!ended);
        assert!(!pump.output.running);
    }

    #[test]
    fn a_failed_reader_leaves_the_run_going_alone() {
        // The session fails at 300 ms: the run goes on to its end, and the
        // caller learns the session must reconnect.
        let (clock, arming) = (Cell::new(0), armed());
        let (outcome, ended, _, pump) = whole_dose(
            &clock,
            &arming,
            16.0,
            reader(&clock, &arming, vec![], Some(300)),
        );
        assert_eq!(outcome, Ok(2_000));
        assert!(ended);
        assert!(!pump.output.running);
    }

    #[test]
    fn continuous_traffic_never_starves_the_run() {
        // A message ready on every poll (a flood): the reader yields after
        // each, so the run keeps its deadline; a stop inside the flood still
        // stops it in the same turn.
        let (clock, arming) = (Cell::new(0), armed());
        let seen = Cell::new(0u32);
        let flood = async {
            let own = NodeId::parse("node-01").unwrap();
            loop {
                let at = clock.get();
                let (topic, payload) = if at >= 1_500 {
                    (OWN_CONFIG, config(6, false))
                } else {
                    ("rhizo/v1/nodes/node-01/commands/water", b"{}".to_vec())
                };
                stop_on_receipt(&arming, &own, topic, &payload);
                seen.set(seen.get() + 1);
                yield_now().await;
            }
        };
        let (outcome, _, end, pump) = whole_dose(&clock, &arming, 40.0, flood);
        assert_eq!(outcome, Ok(1_500));
        assert_eq!(end, 1_500);
        assert!(seen.get() > 150, "the reader kept reading: {}", seen.get());
        assert!(!pump.output.running);
        // Without the stop, the flood leaves the deadline as it was.
        let (clock, arming) = (Cell::new(0), armed());
        let flood = async {
            loop {
                stop_on_receipt(
                    &arming,
                    &NodeId::parse("node-01").unwrap(),
                    "rhizo/v1/nodes/node-01/commands/water",
                    b"{}",
                );
                yield_now().await;
            }
        };
        let (outcome, _, end, _) = whole_dose(&clock, &arming, 8.0, flood);
        assert_eq!(outcome, Ok(1_000));
        assert!(end <= 1_000 + u64::from(POLL_MS));
    }

    #[test]
    fn a_disarmed_pump_never_starts() {
        let (clock, arming) = (Cell::new(0), PumpArming::new());
        let (outcome, _, end, pump) =
            whole_dose(&clock, &arming, 16.0, core::future::pending::<()>());
        assert_eq!(outcome, Ok(0));
        assert_eq!(end, 0);
        assert!(!pump.output.running);
    }

    #[test]
    fn a_disarm_cuts_one_wait_short_and_never_spins() {
        // Disarmed before the run: the first step refuses at once; the
        // early end of a wait is spent at most once per run, so a step that
        // keeps waiting still waits on the clock.
        let clock = Cell::new(0u64);
        let steps = Cell::new(0u32);
        let out = block_on(step_to_end(
            || {
                steps.set(steps.get() + 1);
                if steps.get() < 4 {
                    Step::Wait(10)
                } else {
                    Step::Done(Ok(0))
                }
            },
            |ms| wait(&clock, ms),
            || true,
        ));
        assert_eq!(out, Ok(0));
        assert_eq!(clock.get(), 20, "one wait cut short, the other two ran");
    }

    #[test]
    fn a_cancelled_dose_stops_the_pump_through_its_guard() {
        // The session future dropped mid-run: the real guard in `run_dose`
        // aborts the run (output stopped, pump faulted), `end` never runs,
        // and the dose record stays in flight, so no second dose starts.
        let (clock, arming) = (Cell::new(0), armed());
        let (mut state, mut nvs) = (PersistedState::default(), FakeNvs::new());
        let d = dose(&mut state, &mut nvs, 1, 40.0);
        let mut pump = FakeStepped::new(&clock, &arming);
        {
            let mut fut = pin!(run_dose(
                &mut pump,
                &d,
                |ms| wait(&clock, ms),
                || !arming.is_armed(),
                core::future::pending::<()>(),
            ));
            let mut cx = Context::from_waker(Waker::noop());
            for _ in 0..20 {
                assert!(fut.as_mut().poll(&mut cx).is_pending());
            }
        }
        assert!(clock.get() > 0, "it was running");
        assert!(pump.aborted && !pump.output.running && pump.faulted);
        assert_eq!(pump.ended, None);
        assert!(state.in_flight_dose.is_some());
        assert!(nvs.load().unwrap().in_flight_dose.is_some());
        assert!(matches!(
            start_water(&mut state, &mut nvs, &water(2, 8.0), &gate_inputs()),
            WaterStart::Finished(_)
        ));
        // A faulted pump refuses the next run outright.
        let (outcome, _) = block_on(run_dose(
            &mut pump,
            &d,
            |ms| wait(&clock, ms),
            || false,
            core::future::pending::<()>(),
        ));
        assert_eq!(outcome, Err(PumpError::Faulted));
    }

    #[test]
    fn the_backlog_keeps_order_and_refuses_past_its_bounds() {
        let mut b = Backlog::new();
        for n in 0..BACKLOG_ITEMS {
            assert!(b.push(n, 10));
        }
        assert!(!b.push(99, 1), "full by count");
        let (items, refused) = b.take();
        assert_eq!(items, (0..BACKLOG_ITEMS).collect::<Vec<_>>());
        assert!(refused);
        assert!(b.is_empty());
        assert_eq!(b.take(), (vec![], false), "the refusal is reported once");
        assert!(b.push(1, BACKLOG_BYTES - 5));
        assert!(!b.push(2, 6), "full by bytes");
        assert!(b.push(3, 5), "what fits still goes in");
        assert_eq!(b.take(), (vec![1, 3], true));
        assert!(b.push(4, BACKLOG_BYTES), "bytes start again after a take");
    }

    /// rust-mqtt 0.6 against a fake socket whose writes block for ever after
    /// the CONNECT: the decoded publication reaches the gate before the
    /// client tries to send its PUBACK.
    #[cfg(feature = "mqtt")]
    mod acknowledgement {
        use super::*;
        use crate::pump_run::{ACK_STALL_MS, AckWatch, may_continue};
        use rust_mqtt::buffer::AllocBuffer;
        use rust_mqtt::client::Client;
        use rust_mqtt::client::event::Publish;
        use rust_mqtt::client::options::ConnectOptions;
        use rust_mqtt::types::MqttString;

        type Never = embedded_io_async::ErrorKind;

        /// Reads `script`, then stalls; writes go through until `blocked`.
        struct Socket<'a> {
            script: &'a RefCell<Vec<u8>>,
            blocked: &'a Cell<bool>,
            writes_tried: &'a Cell<u32>,
        }
        impl embedded_io_async::ErrorType for Socket<'_> {
            type Error = Never;
        }
        impl embedded_io_async::Read for Socket<'_> {
            async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Never> {
                let n = {
                    let mut s = self.script.borrow_mut();
                    let n = buf.len().min(s.len());
                    buf[..n].copy_from_slice(&s[..n]);
                    s.drain(..n);
                    n
                };
                if n == 0 {
                    core::future::pending::<()>().await;
                }
                Ok(n)
            }
        }
        impl embedded_io_async::Write for Socket<'_> {
            async fn write(&mut self, buf: &[u8]) -> Result<usize, Never> {
                if self.blocked.get() {
                    self.writes_tried.set(self.writes_tried.get() + 1);
                    core::future::pending::<()>().await;
                }
                Ok(buf.len())
            }
            async fn flush(&mut self) -> Result<(), Never> {
                if self.blocked.get() {
                    core::future::pending::<()>().await;
                }
                Ok(())
            }
        }

        /// An MQTT 5 QoS 1 PUBLISH of `payload` to `topic`, packet `id`.
        fn publish_packet(topic: &str, payload: &[u8], id: u16) -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(&u16::try_from(topic.len()).unwrap().to_be_bytes());
            body.extend_from_slice(topic.as_bytes());
            body.extend_from_slice(&id.to_be_bytes());
            body.push(0); // no properties
            body.extend_from_slice(payload);
            let mut packet = vec![0x32];
            let mut len = body.len();
            loop {
                let mut byte = u8::try_from(len % 128).unwrap();
                len /= 128;
                if len > 0 {
                    byte |= 0x80;
                }
                packet.push(byte);
                if len == 0 {
                    break;
                }
            }
            packet.extend(body);
            packet
        }

        #[test]
        fn a_stop_disarms_before_its_puback_is_sent() {
            let arming = armed();
            let own = NodeId::parse("node-01").unwrap();
            let watch = AckWatch::new();
            let hook = |p: &Publish<'_, 0, 0>| receipt::gate(&arming, &watch, &own, p, 0);
            // CONNACK: no session present, success, no properties.
            let script = RefCell::new(vec![0x20, 0x03, 0x00, 0x00, 0x00]);
            let (blocked, writes_tried) = (Cell::new(false), Cell::new(0));
            let mut buffer = AllocBuffer;
            let mut client: Client<'_, '_, Socket<'_>, AllocBuffer, 1, 4, 16, 0, 0, 0, 0> =
                Client::new(&mut buffer);
            client.ack_manually_when(&hook);
            let socket = Socket {
                script: &script,
                blocked: &blocked,
                writes_tried: &writes_tried,
            };
            block_on(client.connect(
                socket,
                &ConnectOptions::new().clean_start(),
                Some(MqttString::try_from("node-01").unwrap()),
            ))
            .unwrap();
            // From now on nothing leaves: PUBACK write and flush stall.
            blocked.set(true);
            script
                .borrow_mut()
                .extend(publish_packet(OWN_CONFIG, &config(6, false), 1));
            let mut cx = Context::from_waker(Waker::noop());
            let header = match pin!(client.poll_header()).poll(&mut cx) {
                Poll::Ready(h) => h.unwrap(),
                Poll::Pending => panic!("the header is all there"),
            };
            {
                let mut body = pin!(client.poll_body(header));
                for _ in 0..10 {
                    assert!(body.as_mut().poll(&mut cx).is_pending());
                }
            }
            assert!(writes_tried.get() > 0, "the PUBACK is stuck in its write");
            assert!(!arming.is_armed(), "disarmed although nothing was sent");
        }

        /// Seventh review P2-01: the whole dose path, `run_dose` with the
        /// real client as its reader and the RP2350's checks. An ordinary
        /// QoS 1 publication's PUBACK never leaves and a stop waits behind
        /// it: the run ends once the acknowledgement has waited the limit,
        /// the pump still armed (the stop was never read).
        #[test]
        fn a_whole_dose_ends_behind_a_stuck_acknowledgement() {
            let clock = Cell::new(0u64);
            let arming = armed();
            let own = NodeId::parse("node-01").unwrap();
            let watch = AckWatch::new();
            let hook = |p: &Publish<'_, 0, 0>| receipt::gate(&arming, &watch, &own, p, clock.get());
            let script = RefCell::new(vec![0x20, 0x03, 0x00, 0x00, 0x00]);
            let (blocked, writes_tried) = (Cell::new(false), Cell::new(0));
            let mut buffer = AllocBuffer;
            let mut client: Client<'_, '_, Socket<'_>, AllocBuffer, 1, 4, 16, 0, 0, 0, 0> =
                Client::new(&mut buffer);
            client.ack_manually_when(&hook);
            let socket = Socket {
                script: &script,
                blocked: &blocked,
                writes_tried: &writes_tried,
            };
            block_on(client.connect(
                socket,
                &ConnectOptions::new().clean_start(),
                Some(MqttString::try_from("node-01").unwrap()),
            ))
            .unwrap();
            blocked.set(true);
            {
                let mut s = script.borrow_mut();
                s.extend(publish_packet("rhizo/v1/nodes/node-01/cmd/water", b"{}", 1));
                s.extend(publish_packet(OWN_CONFIG, &config(6, false), 2));
            }
            let (mut state, mut nvs) = (PersistedState::default(), FakeNvs::new());
            let d = dose(&mut state, &mut nvs, 1, 80.0);
            let mut pump = FakeStepped::new(&clock, &arming);
            pump.watch = Some(&watch);
            watch.reset();
            let reader = async {
                loop {
                    let Ok(header) = client.poll_header().await else {
                        return;
                    };
                    let body = client.poll_body(header).await;
                    watch.delivered(clock.get());
                    if body.is_err() {
                        return;
                    }
                    yield_now().await;
                }
            };
            let (outcome, _) = block_on(run_dose(
                &mut pump,
                &d,
                |ms| wait(&clock, ms),
                || !may_continue(&arming, &watch, clock.get()),
                reader,
            ));
            let ran = outcome.unwrap();
            let limit = ACK_STALL_MS;
            assert!(
                (limit..=limit + POLL_MS).contains(&ran),
                "ran {ran} ms of 10 000"
            );
            assert!(writes_tried.get() > 0, "the PUBACK is stuck");
            assert!(!pump.output.running && !pump.aborted);
            assert!(arming.is_armed(), "the stop behind it was never read");
        }

        /// The case the receipt hook alone cannot cover: an ordinary QoS 1
        /// publication whose PUBACK never leaves, a stop queued behind it.
        /// The client reads one packet at a time, so the stop stays unread;
        /// the waiting acknowledgement ends the run instead, once it has
        /// waited `ACK_STALL_MS`.
        #[test]
        fn a_stop_behind_a_stuck_acknowledgement_still_ends_the_run() {
            let arming = armed();
            let own = NodeId::parse("node-01").unwrap();
            let watch = AckWatch::new();
            let clock = Cell::new(1_000u64);
            let hook = |p: &Publish<'_, 0, 0>| receipt::gate(&arming, &watch, &own, p, clock.get());
            let script = RefCell::new(vec![0x20, 0x03, 0x00, 0x00, 0x00]);
            let (blocked, writes_tried) = (Cell::new(false), Cell::new(0));
            let mut buffer = AllocBuffer;
            let mut client: Client<'_, '_, Socket<'_>, AllocBuffer, 1, 4, 16, 0, 0, 0, 0> =
                Client::new(&mut buffer);
            client.ack_manually_when(&hook);
            let socket = Socket {
                script: &script,
                blocked: &blocked,
                writes_tried: &writes_tried,
            };
            block_on(client.connect(
                socket,
                &ConnectOptions::new().clean_start(),
                Some(MqttString::try_from("node-01").unwrap()),
            ))
            .unwrap();
            blocked.set(true);
            {
                let mut s = script.borrow_mut();
                s.extend(publish_packet("rhizo/v1/nodes/node-01/cmd/water", b"{}", 1));
                s.extend(publish_packet(OWN_CONFIG, &config(6, false), 2));
            }
            let mut cx = Context::from_waker(Waker::noop());
            let header = match pin!(client.poll_header()).poll(&mut cx) {
                Poll::Ready(h) => h.unwrap(),
                Poll::Pending => panic!("the header is all there"),
            };
            {
                let mut body = pin!(client.poll_body(header));
                for step in 0..=u64::from(ACK_STALL_MS) / 10 {
                    clock.set(1_000 + step * 10);
                    assert!(body.as_mut().poll(&mut cx).is_pending());
                }
            }
            assert!(writes_tried.get() > 0, "the first PUBACK is stuck");
            assert!(arming.is_armed(), "the stop behind it is still unread");
            assert!(
                may_continue(&arming, &watch, 1_000 + u64::from(ACK_STALL_MS) - 1),
                "a short wait is an ordinary round trip"
            );
            assert!(
                !may_continue(&arming, &watch, 1_000 + u64::from(ACK_STALL_MS)),
                "the run ends once the acknowledgement has waited its limit"
            );
        }
    }
}
