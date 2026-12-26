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
        .route("/api/v1/hardware/bench-history", post(bench))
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
    reply(list(a.db.pool(),"SELECT json_object('id',id,'episode',episode,'kind',kind,'stage',stage,'recipient',recipient,'status',status,'attempts',attempts,'due',due,'log',(SELECT json_group_array(json_object('at',at,'outcome',outcome)) FROM notification_log WHERE delivery=n.id)) FROM notifications n WHERE channel='telegram' AND id<? ORDER BY id DESC LIMIT 50",page.before.unwrap_or(i64::MAX)).await)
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
 let mut tx=a.db.pool().begin().await?;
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
    reply(Settings::load(a.db.pool()).await.map(
        |s| json!({"settings":s,"configured":std::path::Path::new(delivery::TOKEN).is_file()}),
    ))
}
async fn save(State(a): State<ApiState>, Json(body): Json<Value>) -> Response {
    let Ok(s) = serde_json::from_value::<Settings>(body["settings"].clone()) else {
        return invalid();
    };
    let token = body["token"].as_str().unwrap_or_default();
    let Ok(old) = Settings::load(a.db.pool()).await else {
        return storage_error();
    };
    if !super::routes::valid(&s)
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
        || s.telegram
            && (s.recipients.is_empty()
                || token.is_empty() && !std::path::Path::new(delivery::TOKEN).is_file())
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
    if !token.is_empty() && delivery::save(token).is_err() {
        return storage_error();
    }
    reply(async {
 let mut tx=a.db.pool().begin().await?;
 sqlx::query("UPDATE notification_settings SET settings=?").bind(json!(s).to_string()).execute(&mut *tx).await?;
 if !s.telegram || old.recipients!=s.recipients || !token.is_empty(){
 sqlx::query("UPDATE notifications SET status='cancelled' WHERE channel='telegram' AND status='pending'").execute(&mut *tx).await?;
 }
 tx.commit().await?;
 Ok(json!({}))
 }.await)
}
async fn test(State(a): State<ApiState>) -> Response {
    let Ok(s) = Settings::load(a.db.pool()).await else {
        return storage_error();
    };
    if !s.telegram || s.recipients.is_empty() {
        return invalid();
    }
    let now = a.clock.now().timestamp_millis();
    reply(async{
 let mut tx=a.db.pool().begin().await?;
 for recipient in s.recipients{
 sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) SELECT 'hub.test','','test','info',?,'telegram',?,'pending',? WHERE NOT EXISTS(SELECT 1 FROM notifications WHERE stage='test' AND recipient=? AND (status='pending' OR created>?))").bind(now).bind(&recipient).bind(now).bind(&recipient).bind(now-60000).execute(&mut *tx).await?;
 }
 tx.commit().await?;
 Ok(json!({}))
 }.await)
}

// The wiring sidecar cannot submit arbitrary journal, alert or safety codes.
async fn bench(
    State(a): State<ApiState>,
    headers: axum::http::HeaderMap,
    Json(e): Json<rhizo_wiring::history::Entry>,
) -> Response {
    if headers.contains_key("origin") || !e.valid() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let now = a.clock.now().timestamp_millis();
    // An instant the Hub cannot read takes the time of arrival; the reported
    // text stays in the record. Refusing it would make the bridge retry the
    // same entry for ever and hold back every later one.
    let at = chrono::DateTime::parse_from_rfc3339(&e.at).map_or(now, |t| t.timestamp_millis());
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
        .bind(json!(e).to_string())
        .execute(a.db.pool())
        .await
        .map(|r| json!({"changed":r.rows_affected()})),
    )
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
        let chats = super::routes::recipients(&s, &q.kind, &q.severity, &[q.object], &q.stage);
        json!({"matches":chats})
    }))
}
