//! The process-level run loop.
//!
//! Owns the pieces that only exist in a running process - the broker
//! connection, the tick that converts real elapsed time into virtual time, and
//! the shutdown path - and keeps them out of [`Node`], which stays testable
//! without any of them.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::cli::Cli;
use crate::clock::AcceleratedClock;
use crate::mqtt::{Connection, MqttError, Step};
use crate::node::Node;
use crate::shutdown;

/// How often the run loop converts real elapsed time into virtual time.
///
/// The *sampling* rate of the conversion, not the resolution of the model: a
/// tick's worth of virtual time is applied to the Node in bounded steps
/// (`AcceleratedClock::steps`), so the physical model evolves identically at
/// every scale.
pub const TICK_INTERVAL: Duration = Duration::from_millis(100);

/// The most real time one tick may spend applying virtual time.
///
/// Virtual time a tick could not apply within this budget is handed back to the
/// clock and applied on the next tick, so on a machine too slow for the chosen
/// scale the simulation runs *slower* rather than falling ever further behind.
/// Without it a slow tick produced a longer interval, the longer interval a
/// slower tick, and the Node mutex was never free for the control API: on a
/// WSL2 disk with ~16 ms `fsync`, `/sim/state` stopped answering for hours.
pub const TICK_WORK_BUDGET: Duration = Duration::from_millis(50);

/// Runs one Node until it is asked to stop.
///
/// # Errors
///
/// Returns a startup failure. Connection failures are not errors: a Node
/// reconnects indefinitely (PRD 020 §Failure modes).
pub async fn run(cli: Cli) -> Result<shutdown::Signal, MqttError> {
    let store = crate::state::StateStore::load(cli.resolved_state_file());
    tracing::info!(
        state_file = %store.path().display(),
        boot_count = store.state().boot_count,
        actuation_permitted = store.actuation_permitted(),
        "persistent state loaded"
    );
    let node = Arc::new(Mutex::new(Node::with_store(&cli, store)));
    let mut connection = Connection::new(&cli, Arc::clone(&node))?;

    // The control API runs beside the Node, not inside it: a scenario test
    // injects a fault while the run loop keeps ticking. Loopback by default;
    // M8's isolated Compose network opts into a remote bind explicitly.
    let control_state = crate::control::ControlState::new(Arc::clone(&node), Arc::new(cli.clone()));
    let restarted = Arc::clone(&control_state.restarted);
    let control = (!cli.no_control_api).then(|| {
        let state = control_state.clone();
        let address = cli.resolved_control_bind();
        tokio::spawn(async move {
            if let Err(e) = crate::control::serve(state, address).await {
                tracing::error!(error = %e, %address, "the control API could not start");
            }
        })
    });

    // One clock for the whole process. Nothing else reads a clock, so nothing
    // can age at a different rate from the rest of the Node (ADR-013).
    let mut clock = AcceleratedClock::new(cli.time_scale);
    tracing::info!(
        time_scale = clock.scale(),
        "virtual time running at this multiple of real time"
    );

    let mut ticker = tokio::time::interval(TICK_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let stopping = Box::pin(stop_signal(cli.duration));
    tokio::pin!(stopping);

    // Camera uploads run beside the loop; their outcome comes back here, so
    // the Node itself never waits on the network (PRD 200).
    let (upload_tx, mut upload_rx) = tokio::sync::mpsc::channel::<(
        rhizo_mqtt_contract::CommandId,
        crate::camera::UploadOutcome,
    )>(16);

    // Firmware downloads too (M13-027).
    let (firmware_tx, mut firmware_rx) =
        tokio::sync::mpsc::channel::<crate::ota::DownloadOutcome>(4);

    let signal = loop {
        tokio::select! {
            Some((capture_id, outcome)) = upload_rx.recv() => {
                crate::mqtt::lock(&node).camera_upload_done(capture_id, outcome);
            }
            Some(outcome) = firmware_rx.recv() => {
                let publications = crate::mqtt::lock(&node).firmware_download_done(outcome);
                connection.publish_all(&publications).await;
            }
            step = connection.step() => {
                if let Step::Disconnected { retry_in } = step {
                    tokio::time::sleep(retry_in).await;
                }
                // The `disconnect` fault holds the Node off the broker for a
                // stated duration. Dropping the connection is what makes it a
                // real isolation rather than a flag: the socket closes, the
                // will fires, and nothing can be published until it elapses.
                if crate::mqtt::lock(&node).is_isolated_by_fault() {
                    connection = isolate(&cli, &node, &mut clock, connection).await?;
                }
            }
            _ = ticker.tick() => {
                let (publications, restarted_by_fault) = advance(&node, &mut clock);
                connection.publish_all(&publications).await;
                for job in crate::mqtt::lock(&node).take_firmware_downloads() {
                    let tx = firmware_tx.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(crate::ota::download(job).await).await;
                    });
                }
                for job in crate::mqtt::lock(&node).take_camera_uploads() {
                    let tx = upload_tx.clone();
                    tokio::spawn(async move {
                        let id = job.capture_id;
                        let outcome = crate::camera::upload(job).await;
                        let _ = tx.send((id, outcome)).await;
                    });
                }
                if restarted_by_fault {
                    rebuild(&cli, &node, &mut connection);
                }
                // A runtime-injected disconnect cannot wait for `step()` to
                // return: on a healthy broker that future may remain pending
                // indefinitely. Observe the injected state on the regular
                // Node tick so the socket is actually dropped promptly.
                if crate::mqtt::lock(&node).is_isolated_by_fault() {
                    connection = isolate(&cli, &node, &mut clock, connection).await?;
                }
                // The announcement has now gone out. *Then* the socket closes:
                // publishing after disconnecting is not possible, and the
                // ordering is what lets a fresh subscriber see a sleeping Node
                // rather than a stale online one (ADR-018 section 5).
                if crate::mqtt::lock(&node).take_sleep_notice() {
                    connection = deep_sleep(&cli, &node, &mut clock, connection).await?;
                }
            }
            () = restarted.notified() => {
                // The Node was replaced with a fresh boot. Rebuild the
                // connection so the new `boot_id`, the new will, and a fresh
                // session go to the broker - which is what a restart is.
                rebuild(&cli, &node, &mut connection);
            }
            signal = &mut stopping => break signal,
        }
    };

    // M8-001 verifies the container's signal handling by looking for these two
    // lines: `docker compose stop` sends SIGTERM to PID 1, and whether that
    // reached the binary or only a shell wrapper is invisible from outside.
    tracing::info!(reason = signal.reason(), "graceful shutdown requested");
    crate::mqtt::lock(&node).flush_state();
    connection.shutdown().await;
    if let (Some(capture), Some(directory)) = (connection.capture(), cli.capture_fixtures.as_ref())
    {
        match capture.write_to(directory) {
            Ok(written) => tracing::info!(
                directory = %directory.display(),
                files = written.len(),
                "captured fixtures written"
            ),
            Err(e) => tracing::error!(error = %e, "could not write the captured fixtures"),
        }
    }
    if let Some(control) = control {
        control.abort();
    }
    tracing::info!("graceful shutdown complete");
    Ok(signal)
}

/// Holds the Node off the broker until the injected isolation elapses.
///
/// The connection is dropped, not merely paused: an isolated Node is one whose
/// socket is gone, whose will has fired, and whose telemetry is going into its
/// bounded buffer instead of onto the wire. A "paused" connection would still
/// hold the session open and would test nothing.
async fn isolate(
    cli: &Cli,
    node: &Arc<Mutex<Node>>,
    clock: &mut AcceleratedClock,
    connection: Connection,
) -> Result<Connection, MqttError> {
    drop(connection);
    tracing::warn!(
        remaining_ms = crate::mqtt::lock(node).isolation_remaining_ms(),
        "isolated by an injected fault; sampling and buffering continue"
    );
    loop {
        tokio::time::sleep(TICK_INTERVAL).await;
        // The Node keeps running: virtual time advances at the same scale,
        // the model evolves, samples are taken, and everything goes to the ring.
        let _ = advance(node, clock);
        let still_isolated = crate::mqtt::lock(node).is_isolated_by_fault();
        if !still_isolated {
            break;
        }
    }
    tracing::info!("isolation over; reconnecting");
    // A failure here is fatal rather than retryable: `Connection::new` fails
    // only on an unusable broker URL or an unencodable will, both of which
    // already succeeded once at startup. Retrying would loop on a condition
    // that cannot change.
    Connection::new(cli, Arc::clone(node))
}

/// Holds the Node off the broker for the announced sleep interval.
///
/// The connection is dropped rather than paused, for the same reason
/// [`isolate`] drops it: a sleeping ESP32 has no socket, and a paused one would
/// keep the session open and test nothing. The plant keeps drying throughout,
/// which is what makes a missed wake visible in the readings that follow it.
async fn deep_sleep(
    cli: &Cli,
    node: &Arc<Mutex<Node>>,
    clock: &mut AcceleratedClock,
    mut connection: Connection,
) -> Result<Connection, MqttError> {
    // A **clean** DISCONNECT, not a dropped socket. A Node entering deep sleep
    // leaves deliberately, so the broker must not publish its will: the retained
    // sleep announcement has to survive as the last word on this Node, and a
    // will would overwrite it with `connection_lost` and turn an expected
    // absence into an unexplained one. `sleep-without-announcing` is the case
    // that *does* drop the socket, and it does so by publishing nothing first.
    if crate::mqtt::lock(node).sleep_was_announced() {
        connection.disconnect_cleanly().await;
    }
    // An unannounced sleep drops the socket instead, so the broker publishes the
    // will and the absence reads as `connection_lost`.
    drop(connection);
    {
        let mut guard = crate::mqtt::lock(node);
        guard.on_disconnected();
        tracing::info!(
            sleep_ms = guard.power_state().sleep_remaining_ms(),
            "asleep; the radio is off and nothing is published or received"
        );
    }
    loop {
        tokio::time::sleep(TICK_INTERVAL).await;
        let _ = advance(node, clock);
        if !crate::mqtt::lock(node).is_sleeping() {
            break;
        }
    }
    tracing::info!("awake; reconnecting");
    Connection::new(cli, Arc::clone(node))
}

/// Advances the Node by the virtual time that has passed.
///
/// The interval is applied in bounded steps rather than as one jump: at
/// `--time-scale 600` a 100 ms tick is a minute of virtual time, and a
/// minute-long step would make the drying curve, the absorption pool, and the
/// overshoot decay each resolve to a single leap. The model would then behave
/// differently at different scales, and an accelerated test would be a test of
/// something other than the system it claims to exercise.
///
/// The Node mutex is taken per step, not for the whole interval, so the
/// control API is never locked out for longer than one step; and the interval
/// is cut off after [`TICK_WORK_BUDGET`] of real time, with the remainder
/// returned to the clock for the next tick.
fn advance(
    node: &Arc<Mutex<Node>>,
    clock: &mut AcceleratedClock,
) -> (Vec<crate::envelope::Publication>, bool) {
    advance_within(node, clock, TICK_WORK_BUDGET)
}

/// [`advance`] with an explicit real-time budget, for the tests.
fn advance_within(
    node: &Arc<Mutex<Node>>,
    clock: &mut AcceleratedClock,
    budget: Duration,
) -> (Vec<crate::envelope::Publication>, bool) {
    let elapsed = clock.take_elapsed_ms();
    let work = crate::clock::WorkBudget::start(budget);
    let mut publications = Vec::new();
    let mut applied = 0_u64;
    for step in AcceleratedClock::steps(elapsed) {
        if applied > 0 && work.exhausted() {
            clock.defer_ms(elapsed - applied);
            break;
        }
        let mut guard = crate::mqtt::lock(node);
        publications.extend(guard.tick(step));
        applied += step;
        if guard.take_restart_notice() {
            // A restart replaced the Node; the rest of this interval belongs
            // to the new boot, which starts its own clock at zero.
            return (publications, true);
        }
    }
    (publications, false)
}

/// Replaces the broker connection after a restart.
///
/// A restarted Node has a new `boot_id` and a new will; keeping the old
/// socket would publish the old identity and leave the previous will armed.
fn rebuild(cli: &Cli, node: &Arc<Mutex<Node>>, connection: &mut Connection) {
    match Connection::new(cli, Arc::clone(node)) {
        Ok(fresh) => {
            *connection = fresh;
            tracing::warn!("reconnecting after a restart");
        }
        Err(e) => tracing::error!(error = %e, "could not reconnect after a restart"),
    }
}

/// Resolves on a signal or when `--duration` elapses.
async fn stop_signal(duration: Option<u64>) -> shutdown::Signal {
    let signalled = async {
        match shutdown::wait().await {
            Ok(s) => s,
            Err(e) => {
                tracing::error!(error = %e, "could not install a signal handler");
                shutdown::Signal::Terminate
            }
        }
    };
    match duration {
        Some(seconds) => tokio::select! {
            s = signalled => s,
            () = tokio::time::sleep(Duration::from_secs(seconds)) => shutdown::Signal::DurationElapsed,
        },
        None => signalled.await,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// The stall `scenario_sleep_budget_cooldown` hit on WSL2, reproduced.
    ///
    /// An isolated Node buffers a telemetry cycle on every 60-second step, and
    /// each buffered event is written with `fsync`. With every write taking
    /// 16 ms (measured on the WSL2 volume) and the clock at 3 600x, one tick of
    /// virtual time costs more real time than it covers. The run loop used to
    /// hold the Node mutex for the whole interval, each interval grew, and the
    /// control API waited for minutes, then hours.
    #[test]
    fn a_slow_disk_never_locks_the_control_api_out_of_the_node() {
        let cli = crate::testutil::cli(&["--telemetry-interval", "10", "--time-scale", "3600"]);
        let mut node = Node::new(&cli);
        node.store_mut()
            .set_write_delay_for_test(Duration::from_millis(16));
        assert!(!node.is_connected());
        let node = Arc::new(Mutex::new(node));
        let stop = Arc::new(AtomicBool::new(false));

        let run_loop = {
            let node = Arc::clone(&node);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                let mut clock = AcceleratedClock::new(3_600.0);
                while !stop.load(Ordering::Relaxed) {
                    let _ = advance(&node, &mut clock);
                    std::thread::sleep(TICK_INTERVAL);
                }
            })
        };

        // The control API's side: take the lock, read, let go, every 10 ms.
        let mut worst = Duration::ZERO;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while tokio::time::Instant::now() < deadline {
            let asked = tokio::time::Instant::now();
            let uptime = crate::mqtt::lock(&node).uptime_ms();
            worst = worst.max(asked.elapsed());
            let _ = uptime;
            std::thread::sleep(Duration::from_millis(10));
        }
        stop.store(true, Ordering::Relaxed);
        run_loop.join().unwrap();

        let node = crate::mqtt::lock(&node);
        assert!(
            node.uptime_ms() >= 10 * 60_000,
            "virtual time still advances on a slow disk, only slower: {} ms",
            node.uptime_ms()
        );
        assert!(
            node.store().writes() > 10,
            "the slow disk was actually exercised"
        );
        // One step holds the lock at most for its own work: a write or two,
        // and the sampling. The stall this guards against held it for the
        // whole, growing interval: minutes. A real fsync on a Windows runner
        // alone can take hundreds of milliseconds, so the bound is the longest
        // write seen, twice for a step that writes twice, plus a fixed margin
        // for the CPU work of one step. It is not loosened by a slow write: a
        // lock held across several writes still fails it.
        let bound = node.store().longest_write() * 2 + Duration::from_millis(300);
        assert!(
            worst < bound,
            "the control API waited {worst:?} for the Node, more than one step ({bound:?})"
        );
    }
}
