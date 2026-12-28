use super::*;
use crate::api::{
    ApiState,
    support::{error, storage_error},
};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};

pub(crate) fn routes() -> Router<ApiState> {
    Router::new()
        .route(
            "/api/v1/hardware/bench-history",
            get(bench_cursor).post(bench),
        )
        .route("/api/v1/journal/unprocessed", get(unprocessed))
        .route(
            "/api/v1/journal/unprocessed/{id}/{action}",
            post(handle).options(crate::api::annotations::preflight),
        )
        .route("/api/v1/journal", get(journal))
        .route("/api/v1/journal/catalog", get(catalog))
        .route("/api/v1/alerts", get(alerts))
        .route("/api/v1/notifications/preview", get(preview))
        .route(
            "/api/v1/alerts/{id}/ack",
            post(ack).options(crate::api::annotations::preflight),
        )
        .route("/api/v1/notifications", get(inbox))
        .route(
            "/api/v1/notifications/read",
            post(read).options(crate::api::annotations::preflight),
        )
        .route(
            "/api/v1/notifications/test",
            post(test).options(crate::api::annotations::preflight),
        )
        .route("/api/v1/notifications/deliveries", get(deliveries))
        .route(
            "/api/v1/notifications/settings",
            get(settings)
                .post(save)
                .options(crate::api::annotations::preflight),
        )
}

async fn catalog() -> Json<Value> {
    Json(
        json!({"schema_version":1,"rules":RULES,"stages":["detected","active","cleared","escalated","acknowledged","reminder","resolved"],"actions":["ack","read"],"parameters":{"bench.*":{"events":["started","step","unmarked","completed","connected","verified","measuring","measurement","outside","passed","failed","problem","stopped"],"walkthrough":"string","revision":"string","step":"integer?","action":"integer?","instrument":"p4390|scope|manual?","mode":"string?","value":"number?","unit":"string?","range":"[lo,hi]?","measurement":"id?","verdict":"pass|fail|inconclusive?","owner_confirmed":"boolean"},"pump.stop_requested":{"http_status":"integer"},"watering.rejected":{"http_status":"integer"},"notification.sent":{"channel":"telegram","stage":"string","attempts":"integer"},"alert":{"first_at":"unix_ms","count":"integer"},"bench.compared":{"measurement":"string","walkthrough":"string","revision":"string","step":"integer","value":"number","unit":"string","min":"number","max":"number","passed":"boolean"},"hub.started":{},"notification.failed":{"delivery":"integer"},"annotation.*":{"verification":"string","volume_ml":"number?"},"command.*":{"action":"string","mode":"string","reason":"string?"},"node.*":{},"plant.*":{},"config.*":{"revision":"integer?","version":"integer?"},"lighting.command":{"commanded_percent":"integer"},"command.request":{"action":"string","mode":"string","requested_ml":"number?"},"watering.*":{"mode":"string","requested_ml":"number?","reported_ml":"number?","completed_at":"unix_ms?"},"ota.request":{"action":"string","version":"string?"},"ota.published":{"version":"string"},"ota.*":{},"calibration.*":{"unit":"integer","method":"string?"}}}),
    )
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Filter {
    id: Option<String>,
    kind: Option<String>,
    category: Option<String>,
    severity: Option<String>,
    source: Option<String>,
    node_id: Option<String>,
    plant_id: Option<String>,
    component_id: Option<String>,
    correlation_id: Option<String>,
    from: Option<i64>,
    to: Option<i64>,
    before: Option<i64>,
    cursor: Option<String>,
    q: Option<String>,
    format: Option<String>,
    limit: Option<i64>,
    simulated: Option<bool>,
}

fn csv(v: &Value) -> String {
    let text = match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        _ => v.to_string(),
    };
    let prefix = if text.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", text.replace('"', "\"\""))
}

#[derive(Serialize)]
struct JournalEvent<'a> {
    schema_version: u8,
    hub_id: &'a str,
    id: &'a str,
    kind: &'a str,
    message_key: &'a str,
    category: &'a str,
    severity: &'a str,
    source: &'a str,
    occurred_at: i64,
    received_at: i64,
    node_id: Option<&'a str>,
    plant_id: Option<&'a str>,
    component_id: Option<&'a str>,
    correlation_id: Option<&'a str>,
    data: Value,
    simulated: bool,
}

async fn journal(State(a): State<ApiState>, Query(f): Query<Filter>) -> Response {
    let limit = f.limit.unwrap_or(50).clamp(1, 500);
    let rows=sqlx::query("SELECT e.*,coalesce(e.simulated,n.simulated,p.simulated,0) sim FROM event_journal e LEFT JOIN observer_nodes n USING(node_id) LEFT JOIN observer_plants p USING(plant_id)
 WHERE occurred_at BETWEEN ?1 AND ?2 AND (occurred_at,id)<(?3,?4)
 AND (?5 IS NULL OR id=?5) AND (?6 IS NULL OR kind=?6) AND (?7 IS NULL OR substr(kind,1,instr(kind,'.')-1)=?7)
 AND (?8 IS NULL OR severity=?8) AND (?9 IS NULL OR source=?9) AND (?10 IS NULL OR e.node_id=?10)
 AND (?11 IS NULL OR e.plant_id=?11) AND (?12 IS NULL OR component_id=?12) AND (?13 IS NULL OR correlation_id=?13)
 AND (?14 IS NULL OR instr(lower(concat_ws(' ',kind,id,e.node_id,e.plant_id,component_id,correlation_id)),lower(?14))>0)
 AND (?15 IS NULL OR sim=?15) ORDER BY occurred_at DESC,id DESC LIMIT ?16")
 .bind(f.from.unwrap_or(i64::MIN)).bind(f.to.unwrap_or(i64::MAX)).bind(f.before.unwrap_or(i64::MAX)).bind(f.cursor.unwrap_or_default())
 .bind(f.id).bind(f.kind).bind(f.category).bind(f.severity).bind(f.source).bind(f.node_id).bind(f.plant_id).bind(f.component_id).bind(f.correlation_id).bind(f.q).bind(f.simulated).bind(limit+1).fetch_all(a.db.pool()).await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let items: Vec<_> = rows
        .iter()
        .take(limit as usize)
        .map(|r| {
            let kind: &str = r.get("kind");
            json!(JournalEvent {
                schema_version: 1,
                hub_id: &a.hub_id,
                id: r.get("id"),
                kind,
                message_key: kind,
                category: kind.split('.').next().unwrap_or(kind),
                severity: r.get("severity"),
                source: r.get("source"),
                occurred_at: r.get("occurred_at"),
                received_at: r.get("received_at"),
                node_id: r.get("node_id"),
                plant_id: r.get("plant_id"),
                component_id: r.get("component_id"),
                correlation_id: r.get("correlation_id"),
                data: serde_json::from_str::<Value>(r.get("data")).unwrap_or_default(),
                simulated: r.get("sim")
            })
        })
        .collect();
    if f.format.as_deref() == Some("csv") {
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if let Some(fields) = item.as_object() {
                if i == 0 {
                    out.push_str(&fields.keys().cloned().collect::<Vec<_>>().join(","));
                    out.push('\n');
                }
                out.push_str(&fields.values().map(csv).collect::<Vec<_>>().join(","));
                out.push('\n');
            }
        }
        return (
            [
                ("content-type", "text/csv; charset=utf-8"),
                ("content-disposition", "attachment; filename=journal.csv"),
            ],
            out,
        )
            .into_response();
    }
    Json(json!({"items":items,"more":rows.len()>items.len()})).into_response()
}

fn reply(result: Result<Value>) -> Response {
    match result {
        Ok(data) => Json(data).into_response(),
        Err(_) => storage_error(),
    }
}
async fn list(pool: &SqlitePool, query: &'static str, before: i64) -> Result<Value> {
    let rows = sqlx::query_scalar::<_, String>(query)
        .bind(before)
        .fetch_all(pool)
        .await?;
    Ok(Value::Array(
        rows.into_iter()
            .filter_map(|s| serde_json::from_str(&s).ok())
            .collect(),
    ))
}
#[derive(Deserialize)]
struct Page {
    before: Option<i64>,
}
async fn alerts(State(a): State<ApiState>) -> Response {
    reply(list(a.db.pool(),"SELECT json_object('id',id,'kind',kind,'severity',severity,'node_id',node_id,'plant_id',plant_id,'component_id',component_id,'metric',metric,'simulated',simulated,'first_at',first_at,'last_at',last_at,'count',occurrences,'opened',opened,'acknowledged',acknowledged,'resolved',resolved,'state',CASE WHEN resolved IS NOT NULL THEN 'resolved' WHEN acknowledged IS NOT NULL THEN 'acknowledged' ELSE 'active' END) FROM alert_episodes WHERE opened IS NOT NULL AND (resolved IS NULL OR id IN (SELECT id FROM alert_episodes WHERE resolved IS NOT NULL AND opened IS NOT NULL ORDER BY resolved DESC LIMIT ?)) ORDER BY resolved IS NULL DESC,severity='critical' DESC,first_at DESC",100).await)
}
async fn inbox(State(a): State<ApiState>, Query(page): Query<Page>) -> Response {
    reply(async{
 let items=list(a.db.pool(),"SELECT json_object('id',id,'episode',episode,'kind',kind,'object',object,'stage',stage,'severity',severity,'created',created,'seen',seen) FROM notifications WHERE channel='ui' AND id<? ORDER BY id DESC LIMIT 50",page.before.unwrap_or(i64::MAX)).await?;
 let unread:i64=sqlx::query_scalar("SELECT count(*) FROM notifications WHERE channel='ui' AND seen IS NULL").fetch_one(a.db.pool()).await?;
 Ok(json!({"items":items,"unread":unread}))
 }.await)
}
async fn deliveries(State(a): State<ApiState>, Query(page): Query<Page>) -> Response {
    reply(list(a.db.pool(),"SELECT json_object('id',id,'episode',episode,'kind',kind,'stage',stage,'channel',channel,'recipient',recipient,'status',status,'attempts',attempts,'due',due,'log',(SELECT json_group_array(json_object('at',at,'outcome',outcome)) FROM notification_log WHERE delivery=n.id)) FROM notifications n WHERE channel!='ui' AND id<? ORDER BY id DESC LIMIT 50",page.before.unwrap_or(i64::MAX)).await)
}
async fn read(State(a): State<ApiState>, Json(body): Json<Value>) -> Response {
    let id = body["id"].as_i64();
    if id.is_none() && body["all"] != true {
        return invalid();
    }
    reply(sqlx::query("UPDATE notifications SET seen=? WHERE channel='ui' AND seen IS NULL AND (? IS NULL OR id=?)").bind(a.clock.now().timestamp_millis()).bind(id).bind(id).execute(a.db.pool()).await.map(|_|json!({})))
}
async fn ack(State(a): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = a.clock.now().timestamp_millis();
    reply(async{
 let mut tx=a.db.pool().begin_write().await?;
 let changes=sqlx::query("UPDATE alert_episodes SET acknowledged=? WHERE id=? AND opened IS NOT NULL AND acknowledged IS NULL AND resolved IS NULL").bind(now).bind(&id).execute(&mut *tx).await?.rows_affected();
 if changes>0{transition(&mut tx,&id,"acknowledged",now).await?;}
 tx.commit().await?;
 Ok(json!({"changed":changes}))
 }.await)
}

fn invalid() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_settings",
        "Invalid notification settings",
    )
}
async fn settings(State(a): State<ApiState>) -> Response {
    reply(Settings::load(a.db.pool()).await.map(|s| {
        let mut result = json!({
            "settings": s,
            "channels": delivery::CHANNELS.iter().map(|c| c.name).collect::<Vec<_>>(),
        });
        let mut unusable = Vec::new();
        for c in delivery::CHANNELS.iter().filter(|c| !c.secret.is_empty()) {
            let stored = secrets::read(a.db.pool(), c.secret, s.secrets_revision);
            if stored.is_err() {
                unusable.push(c.secret_field);
            }
            // Telegram's original status field predates the channel registry.
            let key = if c.secret == delivery::TOKEN {
                "configured"
            } else {
                c.secret_field
            };
            result[key] = json!(matches!(stored, Ok(Some(_))));
        }
        result["unusable_secrets"] = json!(unusable);
        result
    }))
}
async fn save(State(a): State<ApiState>, Json(body): Json<Value>) -> Response {
    let Ok(mut s) = serde_json::from_value::<Settings>(body["settings"].clone()) else {
        return invalid();
    };
    let token = body["token"].as_str().unwrap_or_default();
    let smtp_password = body["smtp_password"].as_str().unwrap_or_default();
    let webhook_secret = body["webhook_secret"].as_str().unwrap_or_default();
    let pool = a.db.pool();
    // Read the base only after taking SQLite's writer lock. The file set and
    // pending-job decisions belong to this same settings revision.
    let Ok(mut tx) = pool.begin_write().await else {
        return storage_error();
    };
    let Ok(old) = Settings::read(&mut *tx).await else {
        return storage_error();
    };
    if s.revision != old.revision {
        return error(
            StatusCode::CONFLICT,
            "settings_changed",
            "Notification settings changed. Reload the page before saving again.",
        );
    }
    let Some(revision) = old.revision.checked_add(1) else {
        return storage_error();
    };
    s.revision = revision;
    let given: Vec<_> = delivery::CHANNELS
        .iter()
        .filter(|c| !c.secret.is_empty())
        .map(|c| secrets::Input {
            name: c.secret,
            value: body[c.secret_field].as_str().unwrap_or_default(),
            required: (c.enabled)(&s) && (c.needs_secret)(&s),
        })
        .collect();
    if !super::routes::valid(&s)
        || !s.email.valid()
        || !s.webhook.valid()
        || !s.home_assistant.valid()
        || smtp_password.len() > 256
        || !smtp_password.is_empty() && smtp_password.trim().is_empty()
        || smtp_password.contains(['\r', '\n', '\0'])
        || !webhook_secret.is_empty()
            && (webhook_secret.trim().len() < 16 || webhook_secret.len() > 256)
        || webhook_secret.contains(|c: char| c.is_control())
        || given.iter().any(|input| {
            input.required
                && input.value.is_empty()
                && !matches!(
                    secrets::read(pool, input.name, old.secrets_revision),
                    Ok(Some(_))
                )
        })
        || s.categories.iter().chain(&s.objects).any(|v| {
            v.is_empty()
                || v.len() > 96
                || !v
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        || s.recipients.len() > 10
        || s.recipients.iter().enumerate().any(|(i, r)| {
            r.parse::<i64>()
                .map_or(true, |v| v == 0 || v.to_string() != *r)
                || s.recipients[..i].contains(r)
        })
        || (old.recipients != s.recipients && token.is_empty())
        || s.telegram && s.recipients.is_empty()
        || s.delay_s.unwrap_or_default() > 86400
        || s.cooldown_s.unwrap_or_default() > 604800
        || s.repeat_s > 604800
        || (1..60).contains(&s.repeat_s)
        || s.quiet_start > 23
        || s.quiet_end > 23
        || (!s.zone.is_empty() && s.zone.parse::<chrono_tz::Tz>().is_err())
        || s.quiet_start != s.quiet_end && s.zone.is_empty()
        || !matches!(s.language.as_str(), "" | "ru" | "de" | "es" | "en")
        || !(1..=3650).contains(&s.retention_days.unwrap_or(90))
        || (!s.hub_url.is_empty()
            && !reqwest::Url::parse(&s.hub_url).is_ok_and(|u| {
                u.scheme() == "https"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
                    && u.path() == "/"
            }))
        || !token.is_empty()
            && !token.split_once(':').is_some_and(|(id, key)| {
                id.parse::<u64>().is_ok()
                    && (20..=100).contains(&key.len())
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            })
    {
        return invalid();
    }
    // A new secret makes a new secrets revision, written before the settings
    // that name it; the settings and their secrets change together (ninth
    // review P1-02). A client never sets the revision.
    let mut obsolete = Vec::new();
    s.secrets_revision = old.secrets_revision;
    if given.iter().any(|input| !input.value.is_empty()) {
        let Ok((next, files)) = secrets::prepare(pool, old.secrets_revision, &given) else {
            return storage_error();
        };
        s.secrets_revision = next;
        obsolete = files;
    }
    reply(async {
        sqlx::query("UPDATE notification_settings SET settings=?")
            .bind(json!(s).to_string())
            .execute(&mut *tx)
            .await?;
        for c in delivery::CHANNELS {
            let rekeyed = !c.secret_field.is_empty()
                && body[c.secret_field].as_str().is_some_and(|v| !v.is_empty());
            if !(c.enabled)(&s) || (c.addressed)(&old, &s) || rekeyed {
                sqlx::query("UPDATE notifications SET status='cancelled' WHERE channel=? AND status='pending'")
                    .bind(c.name)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.commit().await?;
        // Never prune a failed save, or files created by a subsequent save.
        for file in obsolete {
            if let Err(e) = std::fs::remove_file(file)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!("could not retire an old notification credential");
            }
        }
        Ok(json!({"revision": revision}))
    }.await)
}
/// Queue a test for the saved, enabled destinations of one channel.
async fn test(State(a): State<ApiState>, body: Option<Json<Value>>) -> Response {
    let Ok(s) = Settings::load(a.db.pool()).await else {
        return storage_error();
    };
    let channel = body
        .as_ref()
        .and_then(|b| b["channel"].as_str())
        .unwrap_or("telegram");
    let destinations = delivery::channel_named(channel)
        .filter(|c| !channel.is_empty() && (c.enabled)(&s))
        .map_or_else(Vec::new, |c| (c.recipients)(&s));
    if destinations.is_empty() {
        return invalid();
    }
    let now = a.clock.now().timestamp_millis();
    reply(async{
 let mut tx=a.db.pool().begin_write().await?;
 for recipient in destinations{
 sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) SELECT 'hub.test','','test','info',?,?,?,'pending',? WHERE NOT EXISTS(SELECT 1 FROM notifications WHERE stage='test' AND channel=? AND recipient=? AND (status='pending' OR created>?))").bind(now).bind(channel).bind(&recipient).bind(now).bind(channel).bind(&recipient).bind(now-60000).execute(&mut *tx).await?;
 }
 tx.commit().await?;
 Ok(json!({}))
 }.await)
}

// The wiring sidecar cannot submit arbitrary journal, alert or safety codes.
// An entry the Hub cannot accept is kept as an unprocessed record instead of
// being refused, so one bad entry neither blocks the bridge nor vanishes.
async fn bench(
    State(a): State<ApiState>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if headers.contains_key("origin") || body.len() > 16384 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let now = a.clock.now().timestamp_millis();
    let raw = String::from_utf8_lossy(&body);
    let entry = serde_json::from_slice::<rhizo_wiring::history::Entry>(&body)
        .ok()
        .filter(rhizo_wiring::history::Entry::valid);
    let Some(e) = entry else {
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_default();
        let kind = format!("bench.{}", parsed["event"].as_str().unwrap_or("unknown"));
        let reference = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(&body));
        return reply(
            async {
                let mut c = a.db.pool().acquire().await?;
                park(
                    &mut c,
                    "bench",
                    &reference,
                    &kind,
                    "invalid_entry",
                    &raw,
                    now,
                )
                .await?;
                Ok(json!({"changed":0,"parked":true}))
            }
            .await,
        );
    };
    // An instant the Hub cannot read takes the time of arrival and says so.
    // Bench facts never open or close a problem, so such a time cannot clear
    // a newer one.
    let reported = chrono::DateTime::parse_from_rfc3339(&e.at).ok();
    let at = reported.map_or(now, |t| t.timestamp_millis());
    let mut data = json!(e);
    data["time_source"] = json!(if reported.is_some() {
        "reported"
    } else {
        "received"
    });
    let warning = matches!(
        e.event.as_str(),
        "outside" | "failed" | "problem" | "stopped"
    );
    reply(
        sqlx::query(
            "INSERT OR IGNORE INTO observer_events VALUES(?,?,?,?,?,'bench',NULL,NULL,?,?,?,0)",
        )
        .bind(e.key())
        .bind(format!("bench.{}", e.event))
        .bind(if warning { "warning" } else { "info" })
        .bind(at)
        .bind(now)
        .bind(&e.component)
        .bind(format!("bench:{}", e.walkthrough))
        .bind(data.to_string())
        .execute(a.db.pool())
        .await
        .map(|r| json!({"changed":r.rows_affected()})),
    )
}

/// Where the bridge stands, rebuilt from what the Hub already recorded: the
/// latest revision per walkthrough, completed steps and handled measurements.
/// A restarted bridge continues from here instead of sending history again.
async fn bench_cursor(State(a): State<ApiState>) -> Response {
    reply(async {
        let pool = a.db.pool();
        let revisions: Vec<(String, String)> = sqlx::query_as("SELECT substr(correlation_id,7),json_extract(data,'$.revision') FROM observer_events e WHERE source='bench' AND json_valid(data) AND json_extract(data,'$.event') NOT IN ('measurement','measuring','outside','passed','failed') AND received_at=(SELECT max(received_at) FROM observer_events f WHERE f.source='bench' AND f.correlation_id=e.correlation_id AND json_extract(f.data,'$.event') NOT IN ('measurement','measuring','outside','passed','failed')) GROUP BY correlation_id").fetch_all(pool).await?;
        let measurements: Vec<String> = sqlx::query_scalar("SELECT DISTINCT json_extract(data,'$.measurement') FROM observer_events WHERE source='bench' AND json_valid(data) AND json_extract(data,'$.event')='measurement' AND json_extract(data,'$.measurement') IS NOT NULL").fetch_all(pool).await?;
        let marked: Vec<(String, i64)> = sqlx::query_as("SELECT w,step FROM (SELECT substr(correlation_id,7) w,json_extract(data,'$.step') step,json_extract(data,'$.event') ev,row_number() OVER (PARTITION BY correlation_id,json_extract(data,'$.step') ORDER BY occurred_at DESC,received_at DESC) n FROM observer_events WHERE source='bench' AND json_valid(data) AND json_extract(data,'$.event') IN ('step','unmarked') AND json_extract(data,'$.action') IS NULL) WHERE n=1 AND ev='step' AND step IS NOT NULL").fetch_all(pool).await?;
        Ok(json!({
            "revisions": revisions.into_iter().map(|(k, v)| (k, json!(v))).collect::<serde_json::Map<_, _>>(),
            "measurements": measurements,
            "marked": marked,
        }))
    }.await)
}

async fn unprocessed(State(a): State<ApiState>) -> Response {
    reply(list(a.db.pool(), "SELECT json_object('id',id,'source',source,'reference',reference,'kind',kind,'reason',reason,'detected_at',detected_at,'state',state,'safety',json(CASE WHEN safety THEN 'true' ELSE 'false' END),'truncated',json(CASE WHEN truncated THEN 'true' ELSE 'false' END),'handled_at',handled_at,'record',record) FROM observer_rejects WHERE id<? ORDER BY state='parked' DESC,id DESC LIMIT 100", i64::MAX).await)
}

/// Retry a parked record where that is safe, or dismiss it. Neither touches
/// equipment: a retried change goes back into the observer queue only.
async fn handle(State(a): State<ApiState>, Path((id, action)): Path<(i64, String)>) -> Response {
    let now = a.clock.now().timestamp_millis();
    let pool = a.db.pool();
    let Ok(Some(row)) = sqlx::query("SELECT * FROM observer_rejects WHERE id=? AND state='parked'")
        .bind(id)
        .fetch_optional(pool)
        .await
    else {
        return error(
            StatusCode::NOT_FOUND,
            "not_parked",
            "No parked record with this ID",
        );
    };
    if action == "dismiss" {
        return reply(sqlx::query("UPDATE observer_rejects SET state='dismissed',handled_at=? WHERE id=? AND state='parked'").bind(now).bind(id).execute(pool).await.map(|r| json!({"changed":r.rows_affected()})));
    }
    if action != "retry" {
        return error(StatusCode::NOT_FOUND, "unknown_action", "retry or dismiss");
    }
    let refuse = |code: &'static str, text: &'static str| error(StatusCode::CONFLICT, code, text);
    if row.get::<bool, _>("truncated") {
        return refuse("truncated", "The stored record is incomplete");
    }
    let record: Value = serde_json::from_str(row.get("record")).unwrap_or_default();
    match row.get::<&str, _>("source") {
        "observer_changes" => {
            let kind = record["kind"].as_str().unwrap_or_default();
            if super::evidence::change_rule(kind).is_none() && kind != "pump.stop_requested" {
                return refuse(
                    "still_unknown",
                    "This build does not know the record either",
                );
            }
            // Replaying an old level must not undo newer evidence of the same problem.
            let newer: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE kind=? AND node_id IS ? AND plant_id IS ? AND component_id IS ? AND last_at>?)")
                .bind(kind).bind(record["node_id"].as_str()).bind(record["plant_id"].as_str()).bind(record["component_id"].as_str()).bind(record["at"].as_i64().unwrap_or_default())
                .fetch_one(pool).await.unwrap_or(true);
            if newer {
                return refuse("newer_evidence", "Newer evidence of this problem exists");
            }
            reply(async {
                let mut tx = pool.begin_write().await?;
                sqlx::query("INSERT INTO observer_changes(kind,node_id,plant_id,component_id,at,value,simulated,reference) VALUES(?,?,?,?,?,?,?,?)")
                    .bind(kind).bind(record["node_id"].as_str()).bind(record["plant_id"].as_str()).bind(record["component_id"].as_str())
                    .bind(record["at"].as_i64().unwrap_or(now)).bind(record["value"].as_i64().unwrap_or_default()).bind(record["simulated"].as_bool().unwrap_or_default()).bind(record["reference"].as_str())
                    .execute(&mut *tx).await?;
                sqlx::query("UPDATE observer_rejects SET state='retried',handled_at=? WHERE id=?").bind(now).bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
                Ok(json!({"changed":1}))
            }.await)
        }
        "bench" => {
            let Some(e) = serde_json::from_value::<rhizo_wiring::history::Entry>(record)
                .ok()
                .filter(rhizo_wiring::history::Entry::valid)
            else {
                return refuse("still_invalid", "The entry is still not valid");
            };
            let response = bench(
                State(a.clone()),
                axum::http::HeaderMap::new(),
                axum::body::Bytes::from(json!(e).to_string()),
            )
            .await;
            if response.status().is_success() {
                let _ = sqlx::query(
                    "UPDATE observer_rejects SET state='retried',handled_at=? WHERE id=?",
                )
                .bind(now)
                .bind(id)
                .execute(pool)
                .await;
            }
            response
        }
        _ => refuse("unsupported", "This record cannot be retried"),
    }
}

#[derive(Deserialize)]
struct Preview {
    kind: String,
    object: String,
    severity: String,
    stage: String,
}

// Evaluate saved routing only. This never enqueues deliveries.
async fn preview(State(a): State<ApiState>, Query(q): Query<Preview>) -> Response {
    reply(Settings::load(a.db.pool()).await.map(|s| {
        let matches: Vec<String> =
            super::routes::recipients(&s, &q.kind, &q.severity, &[q.object], &q.stage)
                .into_iter()
                .map(|(channel, to)| format!("{channel}:{to}"))
                .collect();
        json!({"matches":matches})
    }))
}
