//! A pump run stepped asynchronously, with the MQTT session read alongside
//! (RP2350). Hardware-free and `no_std`: the run is the shared
//! [`crate::pump_run::Drive`], the waits and the reader are the caller's
//! futures, so every case (a stop received mid-run, a reader that stalls or
//! fails, a run cancelled) is tested here with a fake clock.
//!
//! The rules:
//!
//! - the run is stepped until it is done, whatever the reader does: a read
//!   that stalls or fails never delays or ends a step;
//! - the reader is polled before every step, so a stop it receives is seen
//!   by the next permission check;
//! - a configuration for this Node is acted on as it is received
//!   ([`stop_on_receipt`]): one that disables the pump disarms at once, as
//!   the ESP image's receive callback does. Arming stays with the session
//!   loop's apply, after the run.

#[allow(unused_imports)]
use crate::prelude::*;

use core::future::Future;
use core::pin::pin;
use core::task::Poll;

use rhizo_mqtt_contract::payload::NodeConfig;
use rhizo_mqtt_contract::{Envelope, NodeId, Topic};

use crate::ports::PumpError;
use crate::pump_run::{PumpArming, Step};

/// Steps a run to its end: `step` advances it, `wait(ms)` waits before the
/// next step. The run's own deadlines are absolute, so a late wait never
/// lengthens it.
pub async fn step_to_end<W, F>(
    mut step: impl FnMut() -> Step,
    mut wait: W,
) -> Result<u32, PumpError>
where
    W: FnMut(u32) -> F,
    F: Future<Output = ()>,
{
    loop {
        match step() {
            Step::Wait(ms) => wait(ms).await,
            Step::Done(outcome) => return outcome,
        }
    }
}

/// Runs `run` to its end with `reader` alongside, polling the reader first
/// each time. Returns the run's output and whether the reader ended first
/// (the session failed). A reader that never ends is dropped with this
/// future once the run is done.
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

/// Acts on a message received during a run: a configuration for `own` that
/// disables the pump disarms it at once. Returns whether the pump is still
/// armed. Anything else changes nothing here.
pub fn stop_on_receipt(arming: &PumpArming, own: &NodeId, topic: &str, payload: &[u8]) -> bool {
    if let Ok(Topic::Config(id)) = Topic::parse(topic)
        && &id == own
        && let Ok(config) = Envelope::<NodeConfig>::from_json(payload)
    {
        arming.received(&config.data);
    }
    arming.is_armed()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::pump_run::{AlwaysPowered, Drive, POLL_MS, PumpOutput};
    use core::cell::{Cell, RefCell};
    use core::task::{Context, Waker};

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

    /// A reader that delivers `messages` at their times, then behaves as
    /// `after`: stall forever, or end (the session failed).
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

    fn armed() -> PumpArming {
        let arming = PumpArming::new();
        let c: Envelope<NodeConfig> = Envelope::from_json(&config(5, true)).unwrap();
        arming.applied(&c.data);
        assert!(arming.is_armed());
        arming
    }

    /// One run of `ms` with a reader that delivers `messages` at their
    /// times and ends at `end_at` (else stalls); returns the outcome, whether
    /// the reader ended, the time it finished and the output.
    fn run(
        ms: u32,
        arming: &PumpArming,
        messages: Vec<(u64, String, Vec<u8>)>,
        end_at: Option<u64>,
    ) -> (Result<u32, PumpError>, bool, u64, Output) {
        let clock = Cell::new(0u64);
        let output = RefCell::new(Output::default());
        let mut drive = Drive::new(ms, 0);
        let steps = step_to_end(
            || {
                let mut out = output.borrow_mut();
                drive.step(&mut *out, &mut AlwaysPowered, clock.get(), &mut || {
                    arming.is_armed()
                })
            },
            |ms| wait(&clock, ms),
        );
        let (outcome, ended) = block_on(alongside(steps, reader(&clock, arming, messages, end_at)));
        let end = clock.get();
        (outcome, ended, end, output.into_inner())
    }

    #[test]
    fn a_stop_received_mid_run_stops_the_pump_within_one_poll() {
        let arming = armed();
        let (outcome, ended, end, out) = run(
            5_000,
            &arming,
            vec![(
                700,
                "rhizo/v1/nodes/node-01/config".into(),
                config(6, false),
            )],
            None,
        );
        let ran = outcome.unwrap();
        // Seen by the first step after it arrived: at most one poll later.
        assert!((700..=700 + POLL_MS).contains(&ran), "{ran}");
        assert!(end < 700 + 2 * u64::from(POLL_MS));
        assert!(!out.running);
        assert!(!ended);
        assert!(!arming.is_armed());
    }

    #[test]
    fn another_nodes_or_an_enabling_config_does_not_stop_it() {
        let arming = armed();
        let (outcome, _, _, out) = run(
            1_000,
            &arming,
            vec![
                (
                    100,
                    "rhizo/v1/nodes/node-02/config".into(),
                    config(6, false),
                ),
                (200, "rhizo/v1/nodes/node-01/config".into(), config(7, true)),
                (
                    300,
                    "rhizo/v1/nodes/node-01/commands/water".into(),
                    b"{}".to_vec(),
                ),
            ],
            None,
        );
        assert_eq!(outcome, Ok(1_000));
        assert!(!out.running);
    }

    #[test]
    fn a_stalled_reader_never_delays_the_run() {
        // The reader is pending for ever (a read stuck mid-packet): the run
        // still ends at its deadline.
        let arming = armed();
        let (outcome, ended, end, out) = run(2_000, &arming, vec![], None);
        assert_eq!(outcome, Ok(2_000));
        assert!(end <= 2_000 + u64::from(POLL_MS));
        assert!(!ended);
        assert!(!out.running);
    }

    #[test]
    fn a_failed_reader_leaves_the_run_going_alone() {
        // The session fails at 300 ms: the run goes on to its end, and the
        // caller learns the session must reconnect.
        let arming = armed();
        let (outcome, ended, _, out) = run(2_000, &arming, vec![], Some(300));
        assert_eq!(outcome, Ok(2_000));
        assert!(ended);
        assert!(!out.running);
    }

    #[test]
    fn a_disarmed_pump_never_starts() {
        let arming = PumpArming::new();
        let (outcome, _, _, out) = run(2_000, &arming, vec![], None);
        assert_eq!(outcome, Ok(0));
        assert!(!out.running);
    }

    #[test]
    fn a_cancelled_run_leaves_its_drive_open_for_the_callers_stop() {
        // Dropping the future mid-run stops nothing by itself: the drive is
        // still running, which is why the RP2350 caller holds a guard that
        // stops the output when the future is dropped (`OpenRun`).
        let arming = armed();
        let clock = Cell::new(0u64);
        let output = RefCell::new(Output::default());
        let mut drive = Drive::new(5_000, 0);
        {
            let steps = step_to_end(
                || {
                    let mut out = output.borrow_mut();
                    drive.step(&mut *out, &mut AlwaysPowered, clock.get(), &mut || {
                        arming.is_armed()
                    })
                },
                |ms| wait(&clock, ms),
            );
            let mut fut = pin!(alongside(steps, core::future::pending::<()>()));
            let mut cx = Context::from_waker(Waker::noop());
            for _ in 0..20 {
                assert!(fut.as_mut().poll(&mut cx).is_pending());
            }
        }
        assert!(output.borrow().running, "the caller's guard must stop it");
        assert!(!drive.is_done());
        // The guard's stop.
        output.borrow_mut().stop().unwrap();
        assert!(!output.borrow().running);
    }
}
