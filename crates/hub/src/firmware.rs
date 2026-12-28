//! Node firmware at the Hub: the registry of signed releases, updates and
//! rollbacks of one Node, and remote diagnostics (ADR-026, M13-025, M13-027,
//! protocol §5.17).
//!
//! - **Registry.** A package is checked on import with the same code a Node
//!   runs (`rhizo-firmware`) and kept in SQLite. That check only catches
//!   mistakes early; the Node checks again and decides. The Hub holds no
//!   private key.
//! - **Update.** One command on `commands/manage`, persisted before it is
//!   published. The image is fetched by the Node from the Node-facing listener
//!   (`ingest.rs`) with a token bound to this Node, release and command. Progress
//!   and the result come back in the retained `node.status`.
//! - **Diagnostics.** The newest answer of each Node, replaced by the next.
//!
//! Nothing here can start an actuator. An update is refused while the Hub
//! knows of an open watering command of the Node, and the Node refuses it
//! while its pump runs or a dose is open.
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rhizo_firmware::{Manifest, Package, TrustStore};
use rhizo_mqtt_contract::payload::{
    FirmwareDownload, LogLevelRequest, ManageAction, ManageCommand, NodeDiagnostics, NodeStatus,
    UpdateReport, UpdateSupport,
};
use rhizo_mqtt_contract::{CommandId, Envelope, MessageId, MessageKind, NodeId, Topic, UtcMillis};
use serde_json::{Value, json};
use sqlx::Row;

use crate::control::transport::Transport;

/// The largest package the Hub imports.
pub const MAX_PACKAGE_BYTES: usize = 4 * 1024 * 1024;
/// How long a Node may take to accept a command.
pub const COMMAND_TTL_MS: i64 = 120_000;
/// How long the download token of an update lasts.
pub const DOWNLOAD_TTL_MS: i64 = 15 * 60_000;
/// After this without news an update that is not final is shown as unknown.
pub const SILENT_MS: i64 = 20 * 60_000;
/// Releases kept per board, besides those a Node runs or an update uses.
pub const KEPT_PER_BOARD: i64 = 6;
/// Updates kept per Node in the history.
pub const KEPT_HISTORY: i64 = 50;
/// Largest stored diagnostics answer.
pub const MAX_DIAGNOSTICS_BYTES: usize = 16 * 1024;

/// Why a request is refused: HTTP status, code, message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// HTTP status.
    pub status: u16,
    /// Stable code.
    pub code: &'static str,
    /// For people.
    pub message: String,
}

fn refuse(status: u16, code: &'static str, message: impl Into<String>) -> Refusal {
    Refusal {
        status,
        code,
        message: message.into(),
    }
}

fn storage(e: sqlx::Error) -> Refusal {
    tracing::warn!(error = %e, "firmware storage");
    refuse(503, "storage_unavailable", "storage failed")
}

/// RFC 3339 of milliseconds.
fn at(ms: Option<i64>) -> Value {
    ms.and_then(DateTime::<Utc>::from_timestamp_millis)
        .map_or(Value::Null, |t| {
            json!(t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        })
}

/// The keys the Hub checks against: the ones compiled into every image. Tests
/// use fixed test keys instead, because the real private keys never leave the
/// owner's computer.
fn trust() -> TrustStore {
    #[cfg(test)]
    return rhizo_firmware::testing::trust();
    #[cfg(not(test))]
    TrustStore::built_in()
}

/// The registry id of a release.
#[must_use]
pub fn release_id(m: &Manifest) -> String {
    format!("{}-r{}", m.board, m.release)
}

/// Imports a package: signatures, image, uniqueness; keeps the newest per board.
///
/// # Errors
/// A refusal with the code of the first failed check.
pub async fn import(
    db: &rhizo_storage::HubDb,
    now_ms: i64,
    bytes: &[u8],
) -> Result<Value, Refusal> {
    let package = Package::parse(bytes).map_err(|_| {
        refuse(
            422,
            "package_malformed",
            "not a Rhizo Edge firmware package",
        )
    })?;
    let trust = trust();
    let manifest = rhizo_firmware::verify(package.signed, &trust)
        .map_err(|e| refuse(422, e.code(), "the signed manifest does not verify"))?;
    rhizo_firmware::check_image(&manifest, package.image)
        .map_err(|e| refuse(422, e.code(), "the image does not match its manifest"))?;
    let signed: rhizo_firmware::SignedManifest = serde_json::from_slice(package.signed)
        .map_err(|_| refuse(422, "package_malformed", "unreadable signed manifest"))?;
    let signatures: Vec<Value> = signed
        .signatures
        .iter()
        .map(|s| json!({"alg": s.alg.name(), "key_id": s.key_id}))
        .collect();
    let id = release_id(&manifest);
    let existing: Option<String> =
        sqlx::query_scalar("SELECT sha256 FROM firmware_releases WHERE release_id=?")
            .bind(&id)
            .fetch_optional(db.pool())
            .await
            .map_err(storage)?;
    match existing {
        Some(sha) if sha == manifest.sha256 => return release(db, &id).await,
        Some(_) => {
            return Err(refuse(
                409,
                "release_exists",
                "another image has this board and release number",
            ));
        }
        None => {}
    }
    let mut tx = db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(storage)?;
    sqlx::query(
        "INSERT INTO firmware_releases(release_id,board,chip,version,release,security_epoch,layout,size,sha256,experimental,build_id,git_commit,built_at,notes,manifest_json,signed,signatures_json,imported_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(&id)
    .bind(&manifest.board)
    .bind(&manifest.chip)
    .bind(&manifest.version)
    .bind(i64::from(manifest.release))
    .bind(i64::from(manifest.security_epoch))
    .bind(i64::from(manifest.layout))
    .bind(i64::from(manifest.size))
    .bind(&manifest.sha256)
    .bind(i64::from(manifest.experimental))
    .bind(&manifest.build_id)
    .bind(&manifest.git_commit)
    .bind(&manifest.built_at)
    .bind(&manifest.notes)
    .bind(&signed.manifest)
    .bind(package.signed)
    .bind(Value::Array(signatures).to_string())
    .bind(now_ms)
    .execute(&mut *tx)
    .await
    .map_err(|e| match &e {
        sqlx::Error::Database(d) if d.is_unique_violation() => {
            refuse(409, "release_exists", "this image is already imported under another id")
        }
        _ => storage(e),
    })?;
    sqlx::query("INSERT INTO firmware_images(release_id,image) VALUES(?,?)")
        .bind(&id)
        .bind(package.image)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    tx.commit().await.map_err(storage)?;
    prune(db, &manifest.board).await?;
    tracing::info!(release = %id, version = %manifest.version, "firmware imported");
    release(db, &id).await
}

/// Versions that Nodes run now, by board.
/// What one Node runs: Node, board, version and, from a Node that reports it,
/// the release number.
type User = (String, String, String, Option<i64>);

async fn in_use(db: &rhizo_storage::HubDb) -> Result<Vec<User>, Refusal> {
    let rows = sqlx::query("SELECT node_id, status_json FROM nodes WHERE status_json IS NOT NULL")
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
    Ok(rows
        .iter()
        .filter_map(|r| {
            let status: NodeStatus = serde_json::from_str(r.get::<&str, _>("status_json")).ok()?;
            let board = status.hardware.as_ref()?.board.clone();
            let release = status
                .firmware
                .as_ref()
                .and_then(|f| f.release)
                .map(i64::from);
            Some((r.get("node_id"), board, status.firmware_version?, release))
        })
        .collect())
}

/// Whether a Node runs this release. Development builds share one version
/// string, so the release number decides where the Node reports it.
fn runs(user: &User, board: &str, version: &str, release: i64) -> bool {
    user.1 == board
        && match user.3 {
            Some(running) => running == release,
            None => user.2 == version,
        }
}

/// Removes old releases of a board that no Node runs and no update uses.
async fn prune(db: &rhizo_storage::HubDb, board: &str) -> Result<(), Refusal> {
    let used = in_use(db).await?;
    let rows = sqlx::query(
        "SELECT release_id, version, release FROM firmware_releases WHERE board=? ORDER BY release DESC LIMIT -1 OFFSET ?",
    )
    .bind(board)
    .bind(KEPT_PER_BOARD)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    for r in rows {
        let id: String = r.get("release_id");
        let version: String = r.get("version");
        let number: i64 = r.get("release");
        if used.iter().any(|u| runs(u, board, &version, number)) || active_use(db, &id).await? {
            continue;
        }
        delete_row(db, &id).await?;
    }
    Ok(())
}

async fn active_use(db: &rhizo_storage::HubDb, id: &str) -> Result<bool, Refusal> {
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM firmware_updates WHERE release_id=? AND state NOT IN ('confirmed','rolled_back','refused','failed','cancelled','completed','expired','unknown','publish_failed')",
    )
    .bind(id)
    .fetch_one(db.pool())
    .await
    .map_err(storage)?;
    Ok(n > 0)
}

async fn delete_row(db: &rhizo_storage::HubDb, id: &str) -> Result<(), Refusal> {
    let mut tx = db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(storage)?;
    sqlx::query("DELETE FROM firmware_images WHERE release_id=?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("DELETE FROM firmware_releases WHERE release_id=?")
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    tx.commit().await.map_err(storage)
}

/// Deletes a release that no Node runs and no update uses.
///
/// # Errors
/// 404 for an unknown release, 409 for one in use.
pub async fn delete(db: &rhizo_storage::HubDb, id: &str) -> Result<(), Refusal> {
    let row =
        sqlx::query("SELECT board, version, release FROM firmware_releases WHERE release_id=?")
            .bind(id)
            .fetch_optional(db.pool())
            .await
            .map_err(storage)?
            .ok_or_else(|| refuse(404, "release_not_found", "unknown release"))?;
    let (board, version): (String, String) = (row.get("board"), row.get("version"));
    let number: i64 = row.get("release");
    let users: Vec<String> = in_use(db)
        .await?
        .into_iter()
        .filter(|u| runs(u, &board, &version, number))
        .map(|(n, ..)| n)
        .collect();
    if !users.is_empty() {
        return Err(refuse(
            409,
            "release_in_use",
            format!("running on {}", users.join(", ")),
        ));
    }
    if active_use(db, id).await? {
        return Err(refuse(409, "release_in_use", "an update uses it"));
    }
    delete_row(db, id).await
}

fn release_json(r: &sqlx::sqlite::SqliteRow, users: &[User]) -> Value {
    let board: String = r.get("board");
    let version: String = r.get("version");
    let number: i64 = r.get("release");
    let running_on: Vec<&String> = users
        .iter()
        .filter(|u| runs(u, &board, &version, number))
        .map(|(n, ..)| n)
        .collect();
    json!({
        "release_id": r.get::<String, _>("release_id"),
        "board": board,
        "chip": r.get::<String, _>("chip"),
        "version": version,
        "release": r.get::<i64, _>("release"),
        "security_epoch": r.get::<i64, _>("security_epoch"),
        "size": r.get::<i64, _>("size"),
        "sha256": r.get::<String, _>("sha256"),
        "experimental": r.get::<i64, _>("experimental") == 1,
        "build_id": r.get::<Option<String>, _>("build_id"),
        "git_commit": r.get::<Option<String>, _>("git_commit"),
        "built_at": r.get::<Option<String>, _>("built_at"),
        "notes": r.get::<Option<String>, _>("notes"),
        "signatures": serde_json::from_str::<Value>(r.get::<&str, _>("signatures_json")).unwrap_or(Value::Null),
        "imported_at": at(Some(r.get::<i64, _>("imported_at"))),
        "running_on": running_on,
    })
}

async fn release(db: &rhizo_storage::HubDb, id: &str) -> Result<Value, Refusal> {
    let users = in_use(db).await?;
    let row = sqlx::query("SELECT * FROM firmware_releases WHERE release_id=?")
        .bind(id)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?
        .ok_or_else(|| refuse(404, "release_not_found", "unknown release"))?;
    Ok(release_json(&row, &users))
}

/// Every release, newest first, and the keys the Hub checks against.
///
/// # Errors
/// On a storage failure.
pub async fn list(db: &rhizo_storage::HubDb) -> Result<Value, Refusal> {
    let users = in_use(db).await?;
    let rows = sqlx::query("SELECT * FROM firmware_releases ORDER BY board, release DESC")
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
    let trust = trust();
    Ok(json!({
        "releases": rows.iter().map(|r| release_json(r, &users)).collect::<Vec<_>>(),
        "trust": {
            "required": trust.required.iter().map(|a| a.name()).collect::<Vec<_>>(),
            "keys": trust.keys.iter().map(|k| json!({"alg": k.alg.name(), "key_id": k.key_id})).collect::<Vec<_>>(),
        },
    }))
}

/// The firmware facts of one Node.
struct NodeFacts {
    online: bool,
    experimental: bool,
    status: Option<NodeStatus>,
}

async fn node_facts(db: &rhizo_storage::HubDb, node: &str) -> Result<NodeFacts, Refusal> {
    let row = sqlx::query(
        "SELECT n.status, n.status_json, coalesce(r.experimental,0) AS experimental FROM nodes n LEFT JOIN node_roles r ON r.node_id=n.node_id WHERE n.node_id=?",
    )
    .bind(node)
    .fetch_optional(db.pool())
    .await
    .map_err(storage)?
    .ok_or_else(|| refuse(404, "node_not_found", "unknown Node"))?;
    Ok(NodeFacts {
        online: row.get::<String, _>("status") == "online",
        experimental: row.get::<i64, _>("experimental") == 1,
        status: row
            .get::<Option<String>, _>("status_json")
            .and_then(|s| serde_json::from_str(&s).ok()),
    })
}

/// What the Hub knows of a Node's image, for the compatibility check.
fn running(status: &NodeStatus) -> Option<rhizo_firmware::Running<'_>> {
    let hw = status.hardware.as_ref()?;
    let fw = status.firmware.as_ref()?;
    let two = fw.update == UpdateSupport::TwoSlot;
    let inactive = fw
        .slots
        .iter()
        .find(|s| Some(&s.slot) != fw.active_slot.as_ref())
        .map(|s| s.size_bytes);
    Some(rhizo_firmware::Running {
        board: &hw.board,
        board_revision: hw.board_revision.as_deref(),
        chip: &hw.chip,
        chip_revision: hw.chip_revision.as_deref(),
        layout: if two {
            rhizo_firmware::LAYOUT_TWO_SLOT
        } else {
            1
        },
        slot_size: inactive.unwrap_or(if two { 0x1e_0000 } else { 0 }),
        release: fw.release.unwrap_or(0),
        security_epoch: fw.security_epoch.unwrap_or(0),
        state_schema: 0,
        hub_protocol: rhizo_mqtt_contract::PROTOCOL_VERSION,
    })
}

/// Why this release cannot go to this Node, if so.
fn why_not(facts: &NodeFacts, m: &Manifest) -> Option<&'static str> {
    let status = facts.status.as_ref()?;
    let fw = status.firmware.as_ref();
    if fw.and_then(|f| f.update_client)
        != Some(rhizo_mqtt_contract::payload::UpdateClient::SignedV1)
    {
        return Some("update_client_missing");
    }
    if m.experimental && !facts.experimental {
        return Some("experimental_release");
    }
    let r = running(status)?;
    rhizo_firmware::check_install(m, &r).err().map(|e| e.code())
}

fn manifest_of(row: &sqlx::sqlite::SqliteRow) -> Option<Manifest> {
    serde_json::from_str(row.get::<&str, _>("manifest_json")).ok()
}

/// Final and silent rows get their final state: a command nobody accepted in
/// time is `expired`, a running update without news for a long time `unknown`.
async fn settle(db: &rhizo_storage::HubDb, node: &str, now: i64) -> Result<(), Refusal> {
    sqlx::query(
        "UPDATE firmware_updates SET state='expired', reason=coalesce(reason,'no_answer'), finished_at=?1, updated_at=?1 WHERE node_id=?2 AND state='published' AND expires_at<?1",
    )
    .bind(now)
    .bind(node)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    sqlx::query(
        "UPDATE firmware_updates SET state='unknown', reason=coalesce(reason,'no_news'), finished_at=?1, updated_at=?1 WHERE node_id=?2 AND state IN ('accepted','downloading','verified','restarting','trial') AND updated_at<?3",
    )
    .bind(now)
    .bind(node)
    .bind(now - SILENT_MS)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}

/// Whether the Node still holds the image it confirmed before: the newest
/// update or rollback that changed a slot is a confirmed update. Restarts and
/// commands the Node refused change no slot; neither does a download that
/// ended before its first byte. The Node checks again and refuses with
/// `no_previous_image`; this only decides whether the button is offered.
fn rollback_possible(history: &[sqlx::sqlite::SqliteRow]) -> bool {
    history
        .iter()
        .find(|r| {
            let (action, state) = (r.get::<&str, _>("action"), r.get::<&str, _>("state"));
            let untouched = matches!(state, "failed" | "cancelled")
                && r.get::<Option<i64>, _>("bytes_done").unwrap_or(0) == 0
                && r.get::<Option<&str>, _>("reason") != Some("interrupted");
            matches!(action, "update" | "rollback")
                && !matches!(state, "refused" | "expired" | "publish_failed")
                && !untouched
        })
        .is_some_and(|r| {
            r.get::<&str, _>("action") == "update" && r.get::<&str, _>("state") == "confirmed"
        })
}

fn update_json(r: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "command_id": r.get::<String, _>("command_id"),
        "action": r.get::<String, _>("action"),
        "release_id": r.get::<Option<String>, _>("release_id"),
        "target_version": r.get::<Option<String>, _>("target_version"),
        "target_release": r.get::<Option<i64>, _>("target_release"),
        "from_version": r.get::<Option<String>, _>("from_version"),
        "state": r.get::<String, _>("state"),
        "final": is_final(r.get::<&str, _>("state")),
        "bytes_done": r.get::<Option<i64>, _>("bytes_done"),
        "bytes_total": r.get::<Option<i64>, _>("bytes_total"),
        "reason": r.get::<Option<String>, _>("reason"),
        "requested_at": at(Some(r.get("requested_at"))),
        "updated_at": at(Some(r.get("updated_at"))),
        "finished_at": at(r.get("finished_at")),
    })
}

/// Whether a stored update state ends the update.
#[must_use]
pub fn is_final(state: &str) -> bool {
    matches!(
        state,
        "confirmed"
            | "rolled_back"
            | "refused"
            | "failed"
            | "cancelled"
            | "completed"
            | "expired"
            | "unknown"
            | "publish_failed"
    )
}

/// Everything the Node page shows about firmware.
///
/// # Errors
/// 404 for an unknown Node.
pub async fn node_view(db: &rhizo_storage::HubDb, node: &str, now: i64) -> Result<Value, Refusal> {
    let facts = node_facts(db, node).await?;
    settle(db, node, now).await?;
    let fw = facts.status.as_ref().and_then(|s| s.firmware.as_deref());
    let hw = facts.status.as_ref().and_then(|s| s.hardware.as_deref());
    let board = hw.map(|h| h.board.clone());
    let rows = sqlx::query("SELECT * FROM firmware_releases WHERE board=? ORDER BY release DESC")
        .bind(board.as_deref().unwrap_or(""))
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
    let users = in_use(db).await?;
    let releases: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut v = release_json(r, &users);
            v["why_not"] = manifest_of(r)
                .map_or(Some("manifest_unreadable"), |m| why_not(&facts, &m))
                .map_or(Value::Null, |c| json!(c));
            v
        })
        .collect();
    let history = sqlx::query(
        "SELECT * FROM firmware_updates WHERE node_id=? ORDER BY requested_at DESC, command_id DESC LIMIT ?",
    )
    .bind(node)
    .bind(KEPT_HISTORY)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    let current = history
        .first()
        .filter(|r| !is_final(r.get::<&str, _>("state")))
        .map(update_json);
    let diagnostics_at: Option<i64> =
        sqlx::query_scalar("SELECT received_at FROM node_diagnostics WHERE node_id=?")
            .bind(node)
            .fetch_optional(db.pool())
            .await
            .map_err(storage)?;
    let update = facts.status.as_ref().and_then(|s| s.update.as_deref());
    Ok(json!({
        "node_id": node,
        "online": facts.online,
        "experimental": facts.experimental,
        "board": board,
        "chip": hw.map(|h| h.chip.clone()),
        "version": facts.status.as_ref().and_then(|s| s.firmware_version.clone()),
        "release": fw.and_then(|f| f.release),
        "security_epoch": fw.and_then(|f| f.security_epoch),
        "git_commit": fw.and_then(|f| f.git_commit.clone()),
        "built_at": fw.and_then(|f| f.built_at.clone()),
        "active_slot": fw.and_then(|f| f.active_slot.clone()),
        "slots": fw.map(|f| &f.slots),
        "slot_layout": fw.map(|f| f.update),
        "update_client": fw.and_then(|f| f.update_client),
        "pending_verify": fw.is_some_and(|f| f.pending_verify),
        "rollback_possible": rollback_possible(&history),
        "reported_update": update,
        "releases": releases,
        "current": current,
        "history": history.iter().map(update_json).collect::<Vec<_>>(),
        "diagnostics_at": at(diagnostics_at),
        "download_available": true,
    }))
}

/// Marks a Node experimental or not.
///
/// # Errors
/// 404 for an unknown Node.
pub async fn set_experimental(
    db: &rhizo_storage::HubDb,
    node: &str,
    on: bool,
) -> Result<(), Refusal> {
    node_facts(db, node).await?;
    sqlx::query(
        "INSERT INTO node_roles(node_id,experimental) VALUES(?,?) ON CONFLICT(node_id) DO UPDATE SET experimental=excluded.experimental",
    )
    .bind(node)
    .bind(i64::from(on))
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}

/// What the API asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    /// Install a release.
    Update(String),
    /// Return to the previous image.
    Rollback,
    /// Stop a running download.
    Cancel,
    /// Diagnostics once.
    Diagnostics,
    /// Restart the Node, pump off.
    Restart,
    /// A temporary log level.
    LogLevel(LogLevelRequest),
    /// Flash the Node's status LED, so a person finds the board.
    Identify,
}

/// What a history row starts with: action, release, version, release number.
type HistoryRow = (&'static str, Option<String>, Option<String>, Option<i64>);

/// The pieces a request needs.
pub struct Sender<'a> {
    /// Database.
    pub db: &'a rhizo_storage::HubDb,
    /// MQTT.
    pub transport: &'a Arc<dyn Transport>,
    /// The Node-facing listener, without which no image can be fetched.
    pub ingest: Option<&'a Arc<crate::ingest::Ingest>>,
    /// Now.
    pub now: DateTime<Utc>,
    /// Who asked, for the history.
    pub source: String,
}

/// Checks and sends one management command.
///
/// # Errors
/// A refusal; nothing is published then.
pub async fn send(s: &Sender<'_>, node: &str, request: Request) -> Result<Value, Refusal> {
    let now = s.now.timestamp_millis();
    let facts = node_facts(s.db, node).await?;
    if !facts.online {
        return Err(refuse(
            409,
            "node_offline",
            "the Node is not online; a sleeping Node is updated only while it is awake",
        ));
    }
    let status = facts.status.as_ref().ok_or_else(|| {
        refuse(
            409,
            "command_unsupported",
            "the Node has not reported its firmware",
        )
    })?;
    if !status
        .commands
        .as_ref()
        .is_some_and(|c| c.iter().any(|c| c == "manage"))
    {
        return Err(refuse(
            409,
            "command_unsupported",
            "this firmware does not accept management commands",
        ));
    }
    if request == Request::Identify
        && !status
            .commands
            .as_ref()
            .is_some_and(|c| c.iter().any(|c| c == "identify"))
    {
        return Err(refuse(
            409,
            "command_unsupported",
            "this Node has no status LED it can flash",
        ));
    }
    settle(s.db, node, now).await?;
    let open: Option<String> = sqlx::query_scalar(
        "SELECT command_id FROM firmware_updates WHERE node_id=? AND state NOT IN ('confirmed','rolled_back','refused','failed','cancelled','completed','expired','unknown','publish_failed') ORDER BY requested_at DESC, command_id DESC LIMIT 1",
    )
    .bind(node)
    .fetch_optional(s.db.pool())
    .await
    .map_err(storage)?;
    let command_id = CommandId::from_uuid(uuid::Uuid::now_v7());
    let mut command = ManageCommand {
        command_id,
        action: ManageAction::Diagnostics,
        update: None,
        log_level: None,
        issued_at_ms: UtcMillis(now),
        expires_at_ms: UtcMillis(now + COMMAND_TTL_MS),
    };
    let mut row: Option<HistoryRow> = None;
    match &request {
        Request::Update(release_id) => {
            if open.is_some() {
                return Err(refuse(
                    409,
                    "update_running",
                    "an update of this Node is not finished",
                ));
            }
            refuse_while_watering(s.db, node).await?;
            let ingest = s.ingest.ok_or_else(|| {
                refuse(
                    503,
                    "download_unavailable",
                    "the Node-facing listener (ingest) is off",
                )
            })?;
            let r = sqlx::query(
                "SELECT manifest_json, signed FROM firmware_releases WHERE release_id=?",
            )
            .bind(release_id)
            .fetch_optional(s.db.pool())
            .await
            .map_err(storage)?
            .ok_or_else(|| refuse(404, "release_not_found", "unknown release"))?;
            let manifest = manifest_of(&r)
                .ok_or_else(|| refuse(409, "manifest_unreadable", "stored manifest unreadable"))?;
            if let Some(code) = why_not(&facts, &manifest) {
                return Err(refuse(409, code, "this release does not fit this Node"));
            }
            let signed: Vec<u8> = r.get("signed");
            let until = now + DOWNLOAD_TTL_MS;
            let base = format!("/ingest/v1/firmware/{release_id}");
            command.action = ManageAction::Update;
            command.update = Some(FirmwareDownload {
                release_id: release_id.clone(),
                version: manifest.version.clone(),
                release: manifest.release,
                size: manifest.size,
                manifest_sha256: rhizo_firmware::sha256_hex(&signed),
                port: ingest.firmware_port(),
                manifest_path: format!("{base}/manifest"),
                image_path: format!("{base}/image"),
                token: ingest.firmware_token(&command_id.to_string(), node, release_id, until),
            });
            row = Some((
                "update",
                Some(release_id.clone()),
                Some(manifest.version),
                Some(i64::from(manifest.release)),
            ));
        }
        Request::Rollback => {
            if open.is_some() {
                return Err(refuse(
                    409,
                    "update_running",
                    "an update of this Node is not finished",
                ));
            }
            refuse_while_watering(s.db, node).await?;
            command.action = ManageAction::Rollback;
            row = Some(("rollback", None, None, None));
        }
        Request::Cancel => {
            if open.is_none() {
                return Err(refuse(
                    409,
                    "no_update",
                    "no update of this Node is running",
                ));
            }
            command.action = ManageAction::CancelUpdate;
        }
        Request::Diagnostics => command.action = ManageAction::Diagnostics,
        // Nothing but light: no history row, allowed during a dose or an update.
        Request::Identify => command.action = ManageAction::Identify,
        Request::Restart => {
            if open.is_some() {
                return Err(refuse(
                    409,
                    "update_running",
                    "an update of this Node is not finished",
                ));
            }
            refuse_while_watering(s.db, node).await?;
            command.action = ManageAction::Restart;
            row = Some(("restart", None, None, None));
        }
        Request::LogLevel(level) => {
            command.action = ManageAction::LogLevel;
            command.log_level = Some(*level);
        }
    }
    command
        .validate()
        .map_err(|_| refuse(422, "malformed_command", "the command is not valid"))?;
    // Persist before publish: a crash in between leaves a row that settles as
    // `expired`, never a command nobody recorded.
    if let Some((action, release_id, version, release)) = &row {
        sqlx::query(
            "INSERT INTO firmware_updates(command_id,node_id,action,release_id,target_version,target_release,from_version,state,requested_at,expires_at,download_until,updated_at,source) VALUES(?,?,?,?,?,?,?,'published',?,?,?,?,?)",
        )
        .bind(command_id.to_string())
        .bind(node)
        .bind(action)
        .bind(release_id)
        .bind(version)
        .bind(release)
        .bind(&status.firmware_version)
        .bind(now)
        .bind(now + COMMAND_TTL_MS)
        .bind(now + DOWNLOAD_TTL_MS)
        .bind(now)
        .bind(&s.source)
        .execute(s.db.pool())
        .await
        .map_err(storage)?;
        trim_history(s.db, node).await?;
    }
    if let Err(e) = publish(s.transport.as_ref(), node, &command).await {
        if row.is_some() {
            let _ = sqlx::query("UPDATE firmware_updates SET state='publish_failed', reason=?, finished_at=?, updated_at=? WHERE command_id=?")
                .bind(&e)
                .bind(now)
                .bind(now)
                .bind(command_id.to_string())
                .execute(s.db.pool())
                .await;
        }
        return Err(refuse(503, "broker_unavailable", e));
    }
    tracing::info!(node, action = ?command.action, command_id = %command_id, "management command sent");
    Ok(
        json!({"command_id": command_id.to_string(), "action": command.action, "expires_at": at(Some(command.expires_at_ms.0))}),
    )
}

/// Whether a watering command of the Node is still open: issued and not yet
/// settled. Updates and Component setups wait while it is.
///
/// # Errors
/// On a storage failure.
pub async fn watering_open(db: &rhizo_storage::HubDb, node: &str) -> Result<bool, sqlx::Error> {
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM commands WHERE node_id=? AND status NOT IN ('completed','rejected','expired','failed','interrupted')",
    )
    .bind(node)
    .fetch_one(db.pool())
    .await?;
    Ok(open > 0)
}

async fn refuse_while_watering(db: &rhizo_storage::HubDb, node: &str) -> Result<(), Refusal> {
    if watering_open(db, node).await.map_err(storage)? {
        return Err(refuse(
            409,
            "watering_in_progress",
            "a watering command of this Node is open",
        ));
    }
    Ok(())
}

async fn trim_history(db: &rhizo_storage::HubDb, node: &str) -> Result<(), Refusal> {
    sqlx::query(
        "DELETE FROM firmware_updates WHERE node_id=?1 AND command_id NOT IN (SELECT command_id FROM firmware_updates WHERE node_id=?1 ORDER BY requested_at DESC, command_id DESC LIMIT ?2)",
    )
    .bind(node)
    .bind(KEPT_HISTORY)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}

async fn publish(
    transport: &dyn Transport,
    node: &str,
    command: &ManageCommand,
) -> Result<(), String> {
    let node_id = NodeId::parse(node).map_err(|e| format!("{e:?}"))?;
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::CommandManage,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node_id.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: command,
    }
    .to_json()
    .map_err(|e| e.to_string())?;
    transport
        .publish(
            Topic::CommandManage(node_id).as_string(),
            payload.into_bytes(),
            false,
        )
        .await
        .map_err(|e| e.0)
}

/// Applies the `update` report of a status to the history.
///
/// A final row stays final; a report about a command this Hub never sent is
/// ignored. The Node's report wins over a Hub-side `expired` or `unknown`,
/// because it says what really happened.
///
/// # Errors
/// On a storage failure.
pub async fn apply_status(
    db: &rhizo_storage::HubDb,
    node: &str,
    report: &UpdateReport,
    now: i64,
) -> Result<(), sqlx::Error> {
    let Some(id) = report.command_id else {
        return Ok(());
    };
    let state = report.state.name();
    let done = report.state.is_final();
    let changed = sqlx::query(
        "UPDATE firmware_updates SET state=?1, bytes_done=CASE WHEN ?1 IN ('verified','restarting','trial','confirmed') THEN coalesce(?3,bytes_total,?2,bytes_done) ELSE coalesce(?2,bytes_done) END, bytes_total=coalesce(?3,bytes_total), reason=?4, target_version=coalesce(target_version,?5), target_release=coalesce(target_release,?6), updated_at=?7, finished_at=CASE WHEN ?8 THEN coalesce(finished_at,?7) ELSE NULL END
         WHERE command_id=?9 AND node_id=?10 AND state NOT IN ('confirmed','rolled_back','refused','failed','cancelled','completed','publish_failed')",
    )
    .bind(state)
    .bind(report.bytes_done.map(i64::from))
    .bind(report.bytes_total.map(i64::from))
    .bind(&report.reason)
    .bind(&report.target_version)
    .bind(report.target_release.map(i64::from))
    .bind(now)
    .bind(done)
    .bind(id.to_string())
    .bind(node)
    .execute(db.pool())
    .await?;
    if !done && changed.rows_affected() > 0 {
        let _ = crate::notify::record(
            db.pool(),
            crate::notify::Fact::Firmware(node, &id.to_string(), state),
            now,
        )
        .await;
    }
    Ok(())
}

/// Stores the newest diagnostics answer of a Node, replacing the last one.
///
/// # Errors
/// On a storage failure.
pub async fn store_diagnostics(
    db: &rhizo_storage::HubDb,
    node: &str,
    envelope: &Envelope<NodeDiagnostics>,
    now: i64,
) -> Result<(), sqlx::Error> {
    let mut data = envelope.data.clone();
    data.logs
        .truncate(rhizo_mqtt_contract::payload::MAX_LOG_LINES);
    for line in &mut data.logs {
        // The Node already hides such lines; the Hub does not trust that.
        line.text = rhizo_firmware::diag::clean(&line.text);
    }
    let mut text = serde_json::to_string(&data).unwrap_or_default();
    if text.len() > MAX_DIAGNOSTICS_BYTES {
        data.logs.clear();
        text = serde_json::to_string(&data).unwrap_or_default();
    }
    sqlx::query(
        "INSERT INTO node_diagnostics(node_id,received_at,payload_json) VALUES(?,?,?) ON CONFLICT(node_id) DO UPDATE SET received_at=excluded.received_at, payload_json=excluded.payload_json",
    )
    .bind(node)
    .bind(now)
    .bind(text)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// The newest diagnostics answer of a Node.
///
/// # Errors
/// 404 when none was received.
pub async fn diagnostics(db: &rhizo_storage::HubDb, node: &str) -> Result<Value, Refusal> {
    node_facts(db, node).await?;
    let row = sqlx::query("SELECT received_at, payload_json FROM node_diagnostics WHERE node_id=?")
        .bind(node)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?
        .ok_or_else(|| {
            refuse(
                404,
                "no_diagnostics",
                "no diagnostics received from this Node yet",
            )
        })?;
    Ok(json!({
        "node_id": node,
        "received_at": at(Some(row.get("received_at"))),
        "diagnostics": serde_json::from_str::<Value>(row.get::<&str, _>("payload_json")).unwrap_or(Value::Null),
    }))
}

/// A firmware download request from a Node: which file, if the token fits.
///
/// # Errors
/// 401 for a wrong or expired token, 404 for an unknown release.
pub async fn download(
    ingest: &crate::ingest::Ingest,
    release_id: &str,
    part: &str,
    token: &str,
) -> Result<Vec<u8>, Refusal> {
    let denied = || refuse(401, "token_invalid", "wrong or expired token");
    let (command_id, _) = token.split_once('.').ok_or_else(denied)?;
    let row = sqlx::query(
        "SELECT node_id, release_id, download_until, state FROM firmware_updates WHERE command_id=? AND action='update'",
    )
    .bind(command_id)
    .fetch_optional(ingest.db.pool())
    .await
    .map_err(storage)?
    .ok_or_else(denied)?;
    let node: String = row.get("node_id");
    let until: i64 = row.get::<Option<i64>, _>("download_until").unwrap_or(0);
    let expected = ingest.firmware_token(command_id, &node, release_id, until);
    if !crate::ingest::same_token(&expected, token)
        || row.get::<Option<String>, _>("release_id").as_deref() != Some(release_id)
        || ingest.clock.now().timestamp_millis() > until
        || is_final(row.get::<&str, _>("state"))
    {
        return Err(denied());
    }
    let query = match part {
        "manifest" => "SELECT signed FROM firmware_releases WHERE release_id=?",
        "image" => "SELECT image FROM firmware_images WHERE release_id=?",
        _ => return Err(refuse(404, "not_found", "unknown file")),
    };
    sqlx::query_scalar::<_, Vec<u8>>(query)
        .bind(release_id)
        .fetch_optional(ingest.db.pool())
        .await
        .map_err(storage)?
        .ok_or_else(|| refuse(404, "release_not_found", "unknown release"))
}

#[cfg(test)]
#[path = "firmware_tests.rs"]
mod tests;
