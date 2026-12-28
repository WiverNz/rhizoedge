//! Rhizo Edge ingestion process.
#![forbid(unsafe_code)]
use clap::Parser;
use rhizo_hub::{
    config::{self, CliOverrides},
    metrics::Metrics,
    mqtt::ingress,
    state::cache::LatestSampleCache,
    supervisor::Supervisor,
};
use std::{path::PathBuf, process::ExitCode, sync::Arc, time::Duration};

#[derive(Debug, Parser)]
#[command(name = "rhizo-hub", version = env!("RHIZO_BUILD_VERSION"))]
struct Cli {
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    #[arg(long, value_name = "DIRECTIVE")]
    log_level: Option<String>,
}

#[tokio::main]
async fn main() -> ExitCode {
    match start().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
async fn start() -> Result<(), String> {
    let cli = Cli::parse();
    let loaded = config::load(&CliOverrides {
        config_path: cli.config,
        log_level: cli.log_level,
    })
    .map_err(|e| format!("{e} (key {})", e.key()))?;
    let format = loaded
        .config
        .log
        .parsed_format()
        .map_err(|e| e.to_string())?;
    rhizo_telemetry::init_tracing(format, &loaded.config.log.level).map_err(|e| e.to_string())?;
    tracing::info!(version = env!("RHIZO_BUILD_VERSION"), "Hub starting");
    loaded.emit_warnings();
    let c = loaded.config;
    let metrics = Metrics::new().map_err(|e| e.to_string())?;
    let db = rhizo_storage::HubDb::connect(&c.storage.path)
        .await
        .map_err(|e| e.to_string())?;
    db.migrate().await.map_err(|e| e.to_string())?;
    // SQL classifies events by this build's registry (`events_by_category`).
    rhizo_hub::event_types::sync(db.pool())
        .await
        .map_err(|e| e.to_string())?;
    rhizo_storage::repo::outbox::configure(&db, c.cloud.enabled, c.cloud.outbox_max_rows)
        .await
        .map_err(|e| e.to_string())?;
    let nodes = rhizo_storage::repo::query::node_count(&db)
        .await
        .map_err(|e| e.to_string())?;
    let cache = LatestSampleCache::restore(&db)
        .await
        .map_err(|e| e.to_string())?;
    tracing::info!(
        nodes,
        latest_samples = cache.len(),
        "restored persistent Hub state"
    );
    let opts = ingress::options(
        &c.mqtt.broker_url,
        &c.mqtt.client_id,
        &c.mqtt.username,
        c.mqtt.password.expose(),
    )?;
    let (client, eventloop) = ingress::connect(opts, 64);
    let (tx, rx) = tokio::sync::mpsc::channel(128);
    #[allow(
        clippy::disallowed_methods,
        reason = "the binary is the host-clock boundary the domain is kept pure of"
    )]
    let host_utc = chrono::Utc::now();
    // Only accelerated time needs an anchor, and only accelerated time needs
    // this: virtual time runs far ahead of the host, so restarting from the
    // host would move the logical clock *backwards* - Nodes would reject the
    // next `hub.time` and every safety-dated command after it. Anchoring past
    // the last durable ingress receipt keeps a restart monotonic.
    //
    // At production scale the clock is the host clock and reads it afresh every
    // time, so there is no anchor to compute and this query is not run.
    let base_utc = if c.time_scale == 1.0 {
        host_utc
    } else {
        let durable_high_water: Option<i64> =
            sqlx::query_scalar("SELECT max(received_at) FROM processed_messages")
                .fetch_one(db.pool())
                .await
                .map_err(|e| e.to_string())?;
        durable_high_water
            .and_then(|millis| chrono::DateTime::from_timestamp_millis(millis.saturating_add(1)))
            .map_or(host_utc, |durable| durable.max(host_utc))
    };
    let clock: Arc<dyn rhizo_domain::Clock> =
        Arc::new(rhizo_hub::clock::HostClock::new(base_utc, c.time_scale));
    tracing::info!(
        time_scale = c.time_scale,
        variable = "RHIZO_HUB__TIME_SCALE",
        accelerated = c.time_scale != 1.0,
        "Hub wall clock configured"
    );
    // The M6 commander. Unlike M5's evaluation pass it holds a transport, so the
    // control plane can move water - and every path from a decision to the wire
    // goes through it, which persists before it publishes.
    let commander = rhizo_hub::control::command::Commander::new(
        db.clone(),
        clock.clone(),
        Arc::new(rhizo_hub::control::transport::MqttTransport::new(
            client.clone(),
        )),
        metrics.clone(),
    )
    .with_pump_nodes(c.control.pump_nodes.clone());
    tracing::info!(pump_nodes = ?c.control.pump_nodes, "pumps that may run");
    // Node camera pictures (PRD 200): a separate listener, loopback unless the
    // owner states a trusted bench.
    let ingest = if c.ingest.enabled {
        Some(
            rhizo_hub::ingest::Ingest::new(db.clone(), clock.clone(), c.ingest.clone())
                .await
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let commander = match &ingest {
        Some(i) => commander.with_ingest(i.clone()),
        None => commander,
    };
    // SAFETY-010's recovery procedure, before anything can issue a new command:
    // expire what has timed out, await what has not, and re-publish **nothing**.
    let recovery = commander.reconcile().await.map_err(|e| e.to_string())?;
    rhizo_hub::control::intents::reconcile(&commander, clock.now())
        .await
        .map_err(|e| e.to_string())?;
    tracing::info!(
        expired = recovery.expired,
        awaiting = recovery.awaiting,
        "reconciled the command ledger at startup"
    );
    let mut supervisor = Supervisor::new(metrics.clone(), Duration::from_secs(10));
    if let Some(i) = ingest.clone() {
        if c.ingest.trusted_lan {
            tracing::warn!(bind = %c.ingest.bind, "camera pictures over plain HTTP on a trusted bench: not ready for use (ADR-031)");
        }
        let bind = c.ingest.bind;
        let mut shutdown = supervisor.shutdown_receiver();
        supervisor.spawn("ingest", async move {
            let listener = tokio::net::TcpListener::bind(bind)
                .await
                .map_err(|e| e.to_string())?;
            axum::serve(
                listener,
                rhizo_hub::ingest::router(i)
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                while shutdown.changed().await.is_ok() {
                    if *shutdown.borrow() {
                        break;
                    }
                }
            })
            .await
            .map_err(|e| e.to_string())
        });
    }
    if c.cloud.enabled {
        let cloud_client = rhizo_cloud_client::CloudClient::with_transport(
            &c.cloud.base_url,
            c.id.clone(),
            Duration::from_secs(c.cloud.request_timeout_seconds),
            c.cloud.transport(),
            None,
        )
        .map_err(|e| e.to_string())?
        // History and photos alike: the Cloud asks for it on every route.
        .with_token(c.cloud.token.expose());
        // Photos of plants: sent automatically in the prototype, with no
        // consent step yet (M14-017), never across the internet unencrypted.
        supervisor.spawn(
            "cloud_photos",
            rhizo_hub::cloud::photos::run(
                db.clone(),
                cloud_client.clone(),
                clock.clone(),
                supervisor.shutdown_receiver(),
            ),
        );
        supervisor.spawn(
            "cloud_outbox",
            rhizo_hub::cloud::drain::run(
                db.clone(),
                cloud_client,
                clock.clone(),
                metrics.clone(),
                c.cloud.batch_size,
                supervisor.shutdown_receiver(),
            ),
        );
    }
    // Every connection to the broker puts each Node's newest configuration
    // back, word for word (MOD-11): a broker that lost its retained state, or
    // a version committed while the broker was away, reaches the Node.
    let (connections, mut connected) = tokio::sync::watch::channel(0u64);
    supervisor.spawn(
        "mqtt_ingress",
        ingress::run_signalling(
            client.clone(),
            eventloop,
            tx,
            supervisor.shutdown_receiver(),
            metrics.clone(),
            Some(connections),
        ),
    );
    {
        let commander = commander.clone();
        let mut shutdown = supervisor.shutdown_receiver();
        supervisor.spawn("config_restore", async move {
            loop {
                tokio::select! {
                    changed = connected.changed() => {
                        if changed.is_err() {
                            return Ok(());
                        }
                        if let Err(e) = rhizo_hub::control::config::restore_retained(&commander).await {
                            tracing::warn!(error = %e, "configuration restore failed; next connection");
                        }
                    }
                    _ = shutdown.changed() => return Ok(()),
                }
            }
        });
    }
    {
        // The bounded retry of configuration versions that could not be
        // enqueued or that a Node refused for now (MOD-11).
        let commander = commander.clone();
        let clock = clock.clone();
        let mut shutdown = supervisor.shutdown_receiver();
        supervisor.spawn("config_retry", async move {
            let mut every = tokio::time::interval(Duration::from_secs(30));
            loop {
                tokio::select! {
                    _ = every.tick() => {
                        if let Err(e) = rhizo_hub::control::config::retry_pending(&commander, clock.now()).await {
                            tracing::warn!(error = %e, "configuration retry pass failed");
                        }
                    }
                    _ = shutdown.changed() => return Ok(()),
                }
            }
        });
    }
    supervisor.spawn(
        "pipeline",
        rhizo_hub::pipeline::run(
            rx,
            db.clone(),
            clock.clone(),
            client.clone(),
            Some(commander.clone()),
            cache,
            supervisor.shutdown_receiver(),
            metrics.clone(),
        ),
    );
    supervisor.spawn(
        "retention",
        rhizo_hub::retention::run(
            db.clone(),
            c.storage.path.clone(),
            c.retention,
            c.time_scale,
            clock.clone(),
            supervisor.shutdown_receiver(),
            metrics.clone(),
        ),
    );
    if c.annotations.detect_watering {
        supervisor.spawn(
            "watering_detector",
            rhizo_hub::watering_detector::run(
                db.clone(),
                clock.clone(),
                supervisor.shutdown_receiver(),
            ),
        );
    }
    supervisor.spawn(
        "node_health",
        rhizo_hub::node::health::run(
            db.clone(),
            clock.clone(),
            client.clone(),
            metrics.clone(),
            supervisor.shutdown_receiver(),
        ),
    );
    // Grow lights: renews leases while a light should be on (lighting.rs).
    supervisor.spawn(
        "lighting",
        rhizo_hub::lighting::run(
            commander.clone(),
            clock.clone(),
            std::time::Duration::from_secs_f64((15.0 / c.time_scale).max(0.01)),
            supervisor.shutdown_receiver(),
        ),
    );
    // Plant cameras: the daily picture, kept on the Hub only (camera.rs).
    supervisor.spawn(
        "cameras",
        rhizo_hub::camera::run(
            db.clone(),
            clock.clone(),
            Some(commander.transport().clone()),
            supervisor.shutdown_receiver(),
        ),
    );
    // Power profiles: maintenance windows and adaptive intervals (energy.rs).
    supervisor.spawn(
        "energy",
        rhizo_hub::energy::run(
            commander.clone(),
            clock.clone(),
            std::time::Duration::from_secs_f64((60.0 / c.time_scale).max(0.01)),
            supervisor.shutdown_receiver(),
        ),
    );
    // Rain gauges: events on rain and on postponed watering (rain.rs).
    supervisor.spawn(
        "rain",
        rhizo_hub::rain::run(db.clone(), clock.clone(), supervisor.shutdown_receiver()),
    );
    supervisor.spawn(
        "plant_control",
        rhizo_hub::control::tick::run_control(
            commander.clone(),
            clock.clone(),
            metrics.clone(),
            std::time::Duration::from_secs_f64(
                (c.control.tick_interval_seconds as f64 / c.time_scale).max(0.01),
            ),
            c.time_scale,
            supervisor.shutdown_receiver(),
        ),
    );
    // One sensible default profile, so a first-run system is usable without the
    // operator inventing numbers. Inserted only when the id is free, so an
    // operator who edits it keeps their edit.
    if rhizo_hub::api::profiles::seed_default(&db, clock.now().timestamp_millis())
        .await
        .map_err(|e| e.to_string())?
    {
        tracing::info!(
            profile = rhizo_hub::api::profiles::DEFAULT_PROFILE_ID,
            "seeded the default plant profile"
        );
    }
    // Observers have no authority to terminate the Hub on failure.
    let observer = tokio::spawn(rhizo_hub::notify::run(
        db.clone(),
        clock.clone(),
        metrics.clone(),
        supervisor.shutdown_receiver(),
    ));
    let delivery = tokio::spawn(rhizo_hub::notify::deliver(
        db.clone(),
        clock.clone(),
        c.id.clone(),
        supervisor.shutdown_receiver(),
    ));
    // Read-only Home Assistant discovery on its own MQTT connection; idle
    // until enabled in the notification settings.
    let home_assistant = tokio::spawn(rhizo_hub::notify::homeassistant::run(
        db.clone(),
        clock.clone(),
        rhizo_hub::notify::homeassistant::Target {
            url: c.mqtt.broker_url.clone(),
            client_id: c.mqtt.client_id.clone(),
            username: c.mqtt.username.clone(),
            password: c.mqtt.password.expose().to_owned(),
        },
        c.id.clone(),
        supervisor.shutdown_receiver(),
    ));
    let bind = c.api.bind;
    let cors_allowed_origins = c.api.cors_allowed_origins;
    let api_state = rhizo_hub::api::ApiState {
        db: db.clone(),
        metrics: metrics.clone(),
        clock: clock.clone(),
        commander: commander.clone(),
        hub_id: c.id.clone(),
        time_scale: c.time_scale,
        detect_watering: c.annotations.detect_watering,
        retention: c.retention,
    };
    let mut shutdown = supervisor.shutdown_receiver();
    supervisor.spawn("api", async move {
        let app = rhizo_hub::api::server::router(api_state, cors_allowed_origins);
        let listener = tokio::net::TcpListener::bind(bind)
            .await
            .map_err(|e| e.to_string())?;
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                while shutdown.changed().await.is_ok() {
                    if *shutdown.borrow() {
                        break;
                    }
                }
            })
            .await
            .map_err(|e| e.to_string())
    });
    let result = supervisor.run().await;
    observer.abort();
    delivery.abort();
    home_assistant.abort();
    db.close().await;
    result
}
