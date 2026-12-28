use super::*;
use std::sync::Arc;

pub(super) const TOKEN: &str = "telegram";
pub(super) const SMTP: &str = "smtp";
pub(super) const WEBHOOK: &str = "webhook";

pub(super) enum Outcome {
    Sent,
    Retry(i64),
    Failed,
}

/// One delivery channel. A provider never touches the queue itself.
pub(super) trait Provider {
    const CHANNEL: &'static str;
    /// Its secret's file name, and the settings request field that sets it.
    const SECRET: &'static str = "";
    const SECRET_FIELD: &'static str = "";
    fn needs_secret(_s: &Settings) -> bool {
        !Self::SECRET.is_empty()
    }
    fn enabled(s: &Settings) -> bool;
    fn recipients(s: &Settings) -> Vec<String>;
    /// Whether a settings change re-addresses it: what waits for it then is
    /// cancelled, as on disabling it or on a new secret.
    fn addressed(_old: &Settings, _new: &Settings) -> bool {
        false
    }
    fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        now: i64,
        credential: Option<&str>,
    ) -> impl std::future::Future<Output = Outcome> + Send;
}

/// What the rest of the notifier needs of a channel, taken from its
/// [`Provider`] so it is stated once (MOD-17): routing, settings validation,
/// test dispatch and the settings page read [`CHANNELS`].
pub(super) struct Channel {
    /// Its name in settings, routes and the `notifications` table.
    pub(super) name: &'static str,
    /// Whether the owner switched it on.
    pub(super) enabled: fn(&Settings) -> bool,
    /// Every destination configured for it, on or not.
    pub(super) recipients: fn(&Settings) -> Vec<String>,
    /// Its secret's file name and the request field that sets it.
    pub(super) secret: &'static str,
    pub(super) secret_field: &'static str,
    pub(super) needs_secret: fn(&Settings) -> bool,
    /// Whether a settings change re-addresses it.
    pub(super) addressed: fn(&Settings, &Settings) -> bool,
    /// Its supervised delivery worker, built from what all providers share.
    pub(super) start:
        fn(Workers) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>,
}

/// What every provider's worker is started with.
#[derive(Clone)]
pub(super) struct Workers {
    pub(super) db: rhizo_storage::HubDb,
    pub(super) clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    pub(super) stop: tokio::sync::watch::Receiver<bool>,
    /// The HTTP client the HTTP providers share (TLS 1.3, no redirects).
    pub(super) client: reqwest::Client,
    pub(super) hub_id: String,
}

/// A provider made from what the workers share (MOD-17): its own client
/// settings and secrets stay in its constructor.
pub(super) trait Build: Provider + Send + Sync + Sized + 'static {
    fn build(w: &Workers) -> Self;
}

fn start<P: Build>(w: Workers) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    let provider = Arc::new(P::build(&w));
    Box::pin(supervised(w.db, w.clock, w.stop, provider))
}

const fn channel<P: Build>() -> Channel {
    Channel {
        name: P::CHANNEL,
        enabled: P::enabled,
        recipients: P::recipients,
        secret: P::SECRET,
        secret_field: P::SECRET_FIELD,
        needs_secret: P::needs_secret,
        addressed: P::addressed,
        start: start::<P>,
    }
}

/// Every channel, the default (a route with no channel) first. A new
/// provider is its module, its `Provider` and `Build` impls, and one row
/// here: routing, validation, test dispatch, the settings page's options and
/// its worker all come from the row.
pub(super) const CHANNELS: &[Channel] = &[
    channel::<Telegram>(),
    channel::<Email>(),
    channel::<Webhook>(),
];

/// The channel of a name; the default for an empty one, `None` for an unknown.
pub(super) fn channel_named(name: &str) -> Option<&'static Channel> {
    if name.is_empty() {
        return CHANNELS.first();
    }
    CHANNELS.iter().find(|c| c.name == name)
}

/// Telegram Bot API. `base` and `token` are fixed in production (the public
/// API and the saved token file); tests point them at a local server.
pub(super) struct Telegram {
    pub(super) client: reqwest::Client,
    pub(super) base: String,
    pub(super) token: Option<String>,
}
impl Telegram {
    pub(super) fn new(client: reqwest::Client) -> Self {
        Self {
            client,
            base: "https://api.telegram.org".into(),
            token: None,
        }
    }
}
impl Provider for Telegram {
    const CHANNEL: &'static str = "telegram";
    const SECRET: &'static str = TOKEN;
    const SECRET_FIELD: &'static str = "token";
    fn addressed(old: &Settings, new: &Settings) -> bool {
        old.recipients != new.recipients
    }
    fn enabled(s: &Settings) -> bool {
        s.telegram
    }
    fn recipients(s: &Settings) -> Vec<String> {
        s.recipients.clone()
    }
    async fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        _: i64,
        credential: Option<&str>,
    ) -> Outcome {
        let Some(token) = self.token.as_deref().or(credential) else {
            return Outcome::Failed;
        };
        let text = message(s, r).1;
        let Ok(mut response)=self.client.post(format!("{}/bot{token}/sendMessage", self.base)).json(&json!({"chat_id":r.get::<&str,_>("recipient"),"text":text,"link_preview_options":{"is_disabled":true}})).send().await else{return Outcome::Retry(0)};
        let code = response.status().as_u16();
        let mut body = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(bytes)) if body.len() + bytes.len() <= 65536 => body.extend(bytes),
                Ok(None) => break,
                _ => return Outcome::Retry(0),
            }
        }
        telegram_result(code, &body)
    }
}

/// SMTP. `roots` replaces the platform trust store in tests only; `timeout`
/// bounds one whole session (30 s in production).
pub(super) struct Email {
    pub(super) roots: Option<rustls::RootCertStore>,
    pub(super) timeout: Duration,
}
impl Provider for Email {
    const CHANNEL: &'static str = "email";
    const SECRET: &'static str = SMTP;
    const SECRET_FIELD: &'static str = "smtp_password";
    fn needs_secret(s: &Settings) -> bool {
        !s.email.username.is_empty()
    }
    fn addressed(old: &Settings, new: &Settings) -> bool {
        old.email != new.email
    }
    fn enabled(s: &Settings) -> bool {
        s.email.enabled
    }
    fn recipients(s: &Settings) -> Vec<String> {
        s.email.to.clone()
    }
    async fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        now: i64,
        credential: Option<&str>,
    ) -> Outcome {
        if Self::needs_secret(s) && credential.is_none() {
            return Outcome::Failed;
        }
        let (subject, text) = message(s, r);
        let to: &str = r.get("recipient");
        let content = super::smtp::message(&s.email.from, to, &subject, &text, r.get("id"), now);
        super::smtp::send(
            &s.email,
            credential,
            to,
            &content,
            self.roots.clone(),
            self.timeout,
        )
        .await
    }
}

pub(super) struct Webhook {
    pub(super) hub_id: String,
    /// Test only: deliver to these addresses without resolution or scope
    /// check, to stand in for a slow or hanging endpoint on loopback.
    #[cfg(test)]
    pub(super) pinned: Option<Vec<std::net::SocketAddr>>,
    pub(super) timeout: Duration,
}
impl Provider for Webhook {
    const CHANNEL: &'static str = "webhook";
    const SECRET: &'static str = WEBHOOK;
    const SECRET_FIELD: &'static str = "webhook_secret";
    fn needs_secret(s: &Settings) -> bool {
        s.webhook.auth != "none"
    }
    fn addressed(old: &Settings, new: &Settings) -> bool {
        old.webhook != new.webhook
    }
    fn enabled(s: &Settings) -> bool {
        s.webhook.enabled
    }
    fn recipients(_: &Settings) -> Vec<String> {
        vec!["webhook".into()]
    }
    async fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        now: i64,
        credential: Option<&str>,
    ) -> Outcome {
        let body = payload(&self.hub_id, s, r, now).to_string();
        #[cfg(test)]
        if let (Some(addrs), Ok(url)) = (&self.pinned, reqwest::Url::parse(&s.webhook.url)) {
            let host = url.host_str().unwrap_or_default().to_owned();
            return super::webhook::deliver(
                &s.webhook,
                credential,
                &url,
                &host,
                addrs,
                r.get("id"),
                body.as_bytes(),
                now,
                self.timeout,
            )
            .await;
        }
        super::webhook::send(
            &s.webhook,
            credential,
            r.get("id"),
            body.as_bytes(),
            now,
            self.timeout,
        )
        .await
    }
}

/// Version 1 of the webhook body. Identifiers, codes and times only: the
/// receiver localizes. No recipient, secret or raw evidence.
pub(super) fn payload(hub: &str, s: &Settings, r: &sqlx::sqlite::SqliteRow, now: i64) -> Value {
    json!({
        "schema_version": 1,
        "type": "rhizo.notification",
        "hub_id": hub,
        "notification_id": r.get::<i64,_>("id"),
        "episode_id": r.get::<Option<&str>,_>("episode"),
        "kind": r.get::<&str,_>("kind"),
        "stage": r.get::<&str,_>("stage"),
        "severity": r.get::<&str,_>("severity"),
        "object": r.get::<&str,_>("object"),
        "node_id": r.get::<Option<&str>,_>("node_id"),
        "plant_id": r.get::<Option<&str>,_>("plant_id"),
        "component_id": r.get::<Option<&str>,_>("component_id"),
        "first_at": r.get::<Option<i64>,_>("first_at"),
        "created_at": r.get::<i64,_>("created"),
        "sent_at": now,
        "simulated": r.get::<Option<bool>,_>("simulated").unwrap_or(false),
        "message": message(s, r).1,
        "link": (!s.hub_url.is_empty()).then(|| format!("{}/#/notifications", s.hub_url.trim_end_matches('/'))),
    })
}

fn telegram_result(code: u16, body: &[u8]) -> Outcome {
    let data = serde_json::from_slice::<Value>(body).unwrap_or_default();
    match code {
        200 if data["ok"] == true => Outcome::Sent,
        429 => Outcome::Retry(
            data["parameters"]["retry_after"]
                .as_i64()
                .unwrap_or(60)
                .clamp(1, 86400),
        ),
        400..=499 => Outcome::Failed,
        _ => Outcome::Retry(0),
    }
}

/// Subject and full text, localized at delivery time from stored codes.
pub(super) fn message(s: &Settings, r: &sqlx::sqlite::SqliteRow) -> (String, String) {
    let words = match s.language.as_str() {
        "de" => ["Alarm", "Behoben", "Erinnerung", "Test", "Kritisch"],
        "ru" => [
            "Проблема",
            "Устранено",
            "Напоминание",
            "Проверка",
            "Критично",
        ],
        "es" => ["Alerta", "Resuelta", "Recordatorio", "Prueba", "Crítica"],
        _ => ["Alert", "Resolved", "Reminder", "Test", "Critical"],
    };
    let stage = match r.get::<&str, _>("stage") {
        "resolved" => 1,
        "reminder" => 2,
        "test" => 3,
        _ if r.get::<&str, _>("severity") == "critical" => 4,
        _ => 0,
    };
    let link = if s.hub_url.is_empty() {
        String::new()
    } else {
        format!("\n{}/#/notifications", s.hub_url.trim_end_matches('/'))
    };
    let index = match s.language.as_str() {
        "de" => 1,
        "ru" => 2,
        "es" => 3,
        _ => 0,
    };
    let label = label(r.get::<&str, _>("kind")).unwrap_or(["Hub"; 4]);
    let subject = format!("Rhizo Edge · {} · {}", words[stage], label[index]);
    let text = format!(
        "{subject} ({}) · {}{}",
        r.get::<&str, _>("kind"),
        r.get::<&str, _>("object"),
        link
    );
    (subject, text)
}

/// One attempt of the next due job of this provider's channel.
pub(super) async fn process<P: Provider>(pool: &SqlitePool, now: i64, provider: &P) -> Result<()> {
    // Select the job and its destination from the same snapshot. Copy the
    // credential before releasing it. Never keep a database lock across I/O
    // to the provider.
    let mut snapshot = pool.begin().await?;
    let s = Settings::read(&mut *snapshot).await?;
    if !P::enabled(&s) {
        return Ok(());
    }
    let row=sqlx::query("SELECT n.*,e.node_id,e.plant_id,e.component_id,e.first_at,e.simulated FROM notifications n LEFT JOIN alert_episodes e ON e.id=n.episode WHERE n.channel=? AND n.status='pending' AND n.due<=? AND (?=0 OR n.severity='critical' OR n.stage='test') ORDER BY n.severity='critical' DESC,n.due,n.id LIMIT 1").bind(P::CHANNEL).bind(now).bind(s.quiet(now)).fetch_optional(&mut *snapshot).await?;
    let Some(r) = row else { return Ok(()) };
    // A credential file that is blank or unreadable is a broken credential:
    // the job fails with it, as a missing one does, instead of the whole
    // channel stalling with its jobs pending and an error every second.
    let (credential, broken) = if !P::needs_secret(&s) {
        (None, false)
    } else {
        match secrets::read(pool, P::SECRET, s.secrets_revision) {
            Ok(c) => (c, false),
            Err(_) => (None, true),
        }
    };
    snapshot.commit().await?;
    let id: i64 = r.get("id");
    let recipient: &str = r.get("recipient");
    let attempts: i64 = r.get("attempts");
    let outcome = if broken {
        tracing::warn!(
            channel = P::CHANNEL,
            "the channel's credential file is blank or unreadable; the message failed"
        );
        Outcome::Failed
    } else if !P::recipients(&s).iter().any(|v| v == recipient) {
        Outcome::Failed
    } else {
        provider.send(&s, &r, now, credential.as_deref()).await
    };
    let (state, delay) = match outcome {
        Outcome::Sent => ("sent", 0),
        Outcome::Retry(after) if attempts < 7 => ("pending", after.max(30 << attempts)),
        _ => ("failed", 0),
    };
    let mut tx = pool.begin_write().await?;
    sqlx::query("INSERT INTO notification_log(delivery,at,outcome) VALUES(?,?,?)")
        .bind(id)
        .bind(now)
        .bind(state)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE notifications SET attempts=attempts+1,status=?,due=? WHERE id=? AND status='pending'").bind(state).bind(now+delay*1000).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    if state == "failed" {
        record(pool, Fact::DeliveryFailed(id), now).await?;
    }
    Ok(())
}

pub(super) async fn worker<P: Provider>(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut stop: tokio::sync::watch::Receiver<bool>,
    provider: P,
) {
    loop {
        tokio::select! {
            _ = stop.changed() => return,
            () = tokio::time::sleep(Duration::from_secs(1)) => {
                if process(db.pool(), clock.now().timestamp_millis(), &provider).await.is_err() {
                    tracing::warn!(channel = P::CHANNEL, "delivery queue unavailable");
                }
            }
        }
    }
}

/// Deliver queued messages independently of control. One worker per channel,
/// so a slow SMTP server does not hold back Telegram or a webhook.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    hub_id: String,
    stop: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .min_tls_version(reqwest::tls::Version::TLS_1_3)
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())?;
    let shared = Workers {
        db,
        clock,
        stop,
        client,
        hub_id,
    };
    // One supervised worker per registered channel, each its own task.
    let mut workers = tokio::task::JoinSet::new();
    for c in CHANNELS {
        workers.spawn((c.start)(shared.clone()));
    }
    while workers.join_next().await.is_some() {}
    Ok(())
}

impl Build for Telegram {
    fn build(w: &Workers) -> Self {
        Self::new(w.client.clone())
    }
}

impl Build for Email {
    fn build(_: &Workers) -> Self {
        Self {
            roots: None,
            timeout: Duration::from_secs(30),
        }
    }
}

impl Build for Webhook {
    fn build(w: &Workers) -> Self {
        Self {
            hub_id: w.hub_id.clone(),
            #[cfg(test)]
            pinned: None,
            timeout: Duration::from_secs(8),
        }
    }
}

/// Restart a channel's worker after a panic, after a pause, so one broken
/// provider neither ends delivery for good nor spins. Other channels and the
/// rest of the Hub never see it: the worker is its own task.
pub(super) async fn supervised<P: Provider + Send + Sync + 'static>(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    stop: tokio::sync::watch::Receiver<bool>,
    provider: Arc<P>,
) {
    loop {
        let task = tokio::spawn(worker(
            db.clone(),
            clock.clone(),
            stop.clone(),
            ArcProvider(provider.clone()),
        ));
        match task.await {
            Ok(()) => return,
            Err(e) if e.is_panic() => {
                tracing::error!(channel = P::CHANNEL, "delivery worker failed; restarting");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(_) => return,
        }
    }
}

struct ArcProvider<P>(Arc<P>);
impl<P: Provider + Send + Sync> Provider for ArcProvider<P> {
    const CHANNEL: &'static str = P::CHANNEL;
    const SECRET: &'static str = P::SECRET;
    fn needs_secret(s: &Settings) -> bool {
        P::needs_secret(s)
    }
    fn enabled(s: &Settings) -> bool {
        P::enabled(s)
    }
    fn recipients(s: &Settings) -> Vec<String> {
        P::recipients(s)
    }
    async fn send(
        &self,
        s: &Settings,
        r: &sqlx::sqlite::SqliteRow,
        now: i64,
        credential: Option<&str>,
    ) -> Outcome {
        self.0.send(s, r, now, credential).await
    }
}

/// The words of an alert or observer kind in English, German, Russian and
/// Spanish, for a message that leaves the Hub. `None` for a kind without its
/// own words; the message then names the Hub.
/// The words of a message kind: a rule's come from its declaration
/// ([`super::rule_words`], MOD-16); the few kinds that are no rule (a test
/// message, a measuring module's own events) are listed here.
pub(super) fn label(kind: &str) -> Option<[&'static str; 4]> {
    if let Some(words) = super::rule_words(kind) {
        return Some(words);
    }
    Some(match kind {
        "hub.test" => [
            "Test message",
            "Testnachricht",
            "Проверочное сообщение",
            "Mensaje de prueba",
        ],
        "scale.module_calibrated" => [
            "Scale module calibrated itself",
            "Waagenmodul hat sich selbst kalibriert",
            "Модуль весов откалибровал себя сам",
            "El módulo de balanza se calibró a sí mismo",
        ],
        "scale.module_tare" => [
            "Tare button pressed on the scale module",
            "Tara-Taste am Waagenmodul gedrückt",
            "На модуле весов нажата кнопка tare",
            "Botón de tara pulsado en el módulo de balanza",
        ],
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    /// MOD-17: each channel is registered once, by its provider's own name,
    /// the default first; names in settings resolve through the registry.
    #[test]
    fn every_channel_is_registered_once() {
        let names: Vec<&str> = CHANNELS.iter().map(|c| c.name).collect();
        assert_eq!(names, [Telegram::CHANNEL, Email::CHANNEL, Webhook::CHANNEL]);
        assert_eq!(names, ["telegram", "email", "webhook"]);
        assert_eq!(channel_named("").map(|c| c.name), Some("telegram"));
        assert!(channel_named("sms").is_none());
        let mut s = Settings::default();
        s.webhook.enabled = true;
        let webhook = channel_named("webhook").unwrap();
        assert!((webhook.enabled)(&s));
        assert_eq!((webhook.recipients)(&s), ["webhook"]);
    }
    struct Fake(bool);
    impl Provider for Fake {
        const CHANNEL: &'static str = "telegram";
        fn enabled(s: &Settings) -> bool {
            s.telegram
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(
            &self,
            s: &Settings,
            r: &sqlx::sqlite::SqliteRow,
            _: i64,
            _: Option<&str>,
        ) -> Outcome {
            assert!(message(s, r).1.contains("node.offline"));
            if self.0 {
                telegram_result(200, br#"{"ok":true}"#)
            } else {
                telegram_result(429, br#"{"parameters":{"retry_after":45}}"#)
            }
        }
    }
    /// A provider with a credential file, for the broken-credential case.
    struct Keyed;
    impl Provider for Keyed {
        const CHANNEL: &'static str = "telegram";
        const SECRET: &'static str = TOKEN;
        fn enabled(s: &Settings) -> bool {
            s.telegram
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(
            &self,
            _: &Settings,
            _: &sqlx::sqlite::SqliteRow,
            _: i64,
            _: Option<&str>,
        ) -> Outcome {
            panic!("nothing is sent with a broken credential")
        }
    }

    /// A blank credential file fails the message it was needed for, once,
    /// instead of stalling the channel with an error at every pass.
    #[tokio::test]
    async fn a_blank_credential_fails_the_message_not_the_channel() {
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let pool = db.pool();
        let _files = secrets::test_files(pool);
        let s = Settings {
            telegram: true,
            recipients: vec!["42".into()],
            delay_s: Some(0),
            ..Settings::default()
        };
        sqlx::query("UPDATE notification_settings SET settings=?")
            .bind(json!(s).to_string())
            .execute(pool)
            .await
            .unwrap();
        secrets::write(pool, TOKEN, 0, "  \n").unwrap();
        let object = Object {
            node: Some("n".into()),
            ..Object::default()
        };
        observe(pool, &s, Rule::Offline, object, true, false, 0)
            .await
            .unwrap();
        let noon = 43_200_000;
        process(pool, noon, &Keyed).await.unwrap();
        let status: String = sqlx::query_scalar(
            "SELECT status FROM notifications WHERE channel='telegram' ORDER BY id LIMIT 1",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(status, "failed");
        // The next pass finds nothing pending and is no error.
        process(pool, noon + 1_000, &Keyed).await.unwrap();
    }

    #[tokio::test]
    async fn retry_and_quiet() {
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let pool = db.pool();
        let s = Settings {
            telegram: true,
            recipients: vec!["42".into()],
            zone: "Europe/Berlin".into(),
            quiet_start: 23,
            quiet_end: 7,
            delay_s: Some(0),
            ..Settings::default()
        };
        assert!(s.quiet(0));
        sqlx::query("UPDATE notification_settings SET settings=?")
            .bind(json!(s).to_string())
            .execute(pool)
            .await
            .unwrap();
        let object = || Object {
            node: Some("n".into()),
            ..Object::default()
        };
        observe(pool, &s, Rule::Offline, object(), true, false, 0)
            .await
            .unwrap();
        process(pool, 0, &Fake(false)).await.unwrap();
        let noon = 43200000;
        process(pool, noon, &Fake(false)).await.unwrap();
        process(pool, noon + 44000, &Fake(true)).await.unwrap();
        process(pool, noon + 45000, &Fake(true)).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT attempts FROM notifications WHERE channel='telegram' AND status='sent'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            2
        );
        // Every attempt, the retry and the success, is in the attempt log.
        assert_eq!(
            sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT group_concat(outcome) FROM notification_log ORDER BY id"
            )
            .fetch_one(pool)
            .await
            .map(|v| String::from_utf8(v).unwrap())
            .unwrap(),
            "pending,sent"
        );
        observe(
            pool,
            &s,
            Rule::Offline,
            Object {
                simulated: true,
                ..object()
            },
            true,
            true,
            noon,
        )
        .await
        .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM notifications WHERE channel='telegram'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            1
        );
        observe(
            pool,
            &s,
            Rule::Offline,
            object(),
            false,
            false,
            noon + 46000,
        )
        .await
        .unwrap();
        observe(pool, &s, Rule::Offline, object(), true, false, noon + 47000)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM notifications WHERE status='suppressed'"
            )
            .fetch_one(pool)
            .await
            .unwrap(),
            1
        );
    }
}
