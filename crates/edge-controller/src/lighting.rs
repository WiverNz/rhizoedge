//! Grow-light channels: off, a manual level, or a daily schedule.
//!
//! Edge decides each declared light's level and sends it as `command.light`
//! with a short lease, renewing it while the light should stay on. The device
//! turns a channel off when its lease runs out, so if Edge, the broker or the
//! network goes away the lights go off within [`LEASE_SECONDS`] instead of
//! staying on. Everything runs locally; no cloud is involved.
//!
//! Lights are **not** part of irrigation. This module never touches the water
//! gate, a pump, a policy or a plant binding.
//!
//! Schedules use a fixed UTC offset chosen by the operator. Daylight-saving
//! changes are not followed automatically.

use chrono::{DateTime, Utc};
use rhizo_mqtt_contract::payload::{LightCommand, SensorId};
use rhizo_mqtt_contract::{CommandId, Envelope, MessageId, MessageKind, Topic, UtcMillis};
use serde::{Deserialize, Serialize};
use sqlx::Row as _;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::sync::watch;

use crate::control::command::Commander;
use crate::error::EdgeError;

/// How long a level holds on the device without renewal.
pub const LEASE_SECONDS: u32 = 180;
/// How often a lit channel's lease is renewed.
pub const RENEW_EVERY_MS: i64 = 60_000;
/// How long a light command may wait in transit before the device ignores it.
const COMMAND_TTL_MS: i64 = 60_000;

/// What a channel is asked to do.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Off. The default for a light nobody has configured.
    #[default]
    Off,
    /// A fixed level, optionally until a time.
    Manual,
    /// A daily on/off window.
    Schedule,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Manual => "manual",
            Self::Schedule => "schedule",
        }
    }
    fn parse(s: &str) -> Self {
        match s {
            "manual" => Self::Manual,
            "schedule" => Self::Schedule,
            _ => Self::Off,
        }
    }
}

/// A daily on/off window in a fixed UTC offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    /// Local minute of day the light turns on, 0-1439.
    pub on_minute: u16,
    /// Local minute of day it turns off, 0-1439. Before `on_minute` wraps
    /// past midnight; equal to it means never on.
    pub off_minute: u16,
    /// Level while on, 1-100.
    pub output_percent: u8,
    /// Offset of the schedule's local time from UTC, minutes.
    pub utc_offset_minutes: i16,
}

impl Schedule {
    /// Whether the window is open at `now_ms`.
    #[must_use]
    pub fn is_on(&self, now_ms: i64) -> bool {
        let minute = (now_ms.div_euclid(60_000) + i64::from(self.utc_offset_minutes))
            .rem_euclid(1440) as u16;
        match self.on_minute.cmp(&self.off_minute) {
            std::cmp::Ordering::Less => (self.on_minute..self.off_minute).contains(&minute),
            std::cmp::Ordering::Greater => minute >= self.on_minute || minute < self.off_minute,
            std::cmp::Ordering::Equal => false,
        }
    }

    /// Checks ranges.
    ///
    /// # Errors
    /// Names the first field out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.on_minute >= 1440 || self.off_minute >= 1440 {
            return Err("schedule times must be within one day");
        }
        if self.output_percent == 0 || self.output_percent > 100 {
            return Err("schedule output_percent must be 1-100");
        }
        if !(-720..=840).contains(&self.utc_offset_minutes) {
            return Err("utc_offset_minutes must be -720..=840");
        }
        Ok(())
    }
}

/// One light channel's stored settings and last command.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// The device driving the light.
    pub device_id: String,
    /// The declared `grow_light` actuator.
    pub actuator_id: String,
    /// What the channel is asked to do.
    pub mode: Mode,
    /// Level in manual mode, 0-100.
    pub manual_output: u8,
    /// End of a manual level, epoch ms. `None` holds until changed.
    pub manual_until: Option<i64>,
    /// The daily window, kept while another mode is active.
    pub schedule: Option<Schedule>,
    /// The level last sent, if any.
    pub last_sent_output: Option<u8>,
    /// When it was sent, epoch ms.
    pub last_sent_at: Option<i64>,
}

/// The level a channel should have now.
#[must_use]
pub fn desired(channel: &Channel, now_ms: i64) -> u8 {
    match channel.mode {
        Mode::Off => 0,
        Mode::Manual if channel.manual_until.is_some_and(|until| now_ms >= until) => 0,
        Mode::Manual => channel.manual_output.min(100),
        Mode::Schedule => channel
            .schedule
            .filter(|s| s.is_on(now_ms))
            .map_or(0, |s| s.output_percent),
    }
}

/// Whether a command must go out now: a change, or a lit channel's renewal.
#[must_use]
pub fn due(channel: &Channel, desired: u8, now_ms: i64) -> bool {
    match (channel.last_sent_output, channel.last_sent_at) {
        (Some(previous), _) if previous != desired => true,
        (Some(_), Some(at)) if desired > 0 => now_ms - at >= RENEW_EVERY_MS,
        (Some(_), _) => false,
        // Never sent: only an "on" needs saying. A device starts with lights off.
        (None, _) => desired > 0,
    }
}

fn storage(e: sqlx::Error) -> EdgeError {
    EdgeError::Storage(rhizo_storage::StorageError::Database(e.to_string()))
}

fn from_row(r: &sqlx::sqlite::SqliteRow) -> Channel {
    let schedule = match (
        r.get::<Option<i64>, _>("schedule_on_minute"),
        r.get::<Option<i64>, _>("schedule_off_minute"),
    ) {
        (Some(on), Some(off)) => Some(Schedule {
            on_minute: on.clamp(0, 1439) as u16,
            off_minute: off.clamp(0, 1439) as u16,
            output_percent: r.get::<i64, _>("schedule_output").clamp(0, 100) as u8,
            utc_offset_minutes: r.get::<i64, _>("utc_offset_minutes").clamp(-720, 840) as i16,
        }),
        _ => None,
    };
    Channel {
        device_id: r.get("device_id"),
        actuator_id: r.get("actuator_id"),
        mode: Mode::parse(r.get::<&str, _>("mode")),
        manual_output: r.get::<i64, _>("manual_output").clamp(0, 100) as u8,
        manual_until: r.get("manual_until"),
        schedule,
        last_sent_output: r
            .get::<Option<i64>, _>("last_sent_output")
            .map(|v| v.clamp(0, 100) as u8),
        last_sent_at: r.get("last_sent_at"),
    }
}

/// The columns `from_row` reads.
macro_rules! select {
    ($rest:literal) => {
        concat!("SELECT device_id,actuator_id,mode,manual_output,manual_until,schedule_on_minute,schedule_off_minute,schedule_output,utc_offset_minutes,last_sent_output,last_sent_at FROM light_channels", $rest)
    };
}

/// Every configured channel.
///
/// # Errors
/// On a storage failure.
pub async fn channels(db: &rhizo_storage::EdgeDb) -> Result<Vec<Channel>, EdgeError> {
    let rows = sqlx::query(select!(" ORDER BY device_id,actuator_id"))
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
    Ok(rows.iter().map(from_row).collect())
}

/// One channel, if configured.
///
/// # Errors
/// On a storage failure.
pub async fn channel(
    db: &rhizo_storage::EdgeDb,
    device_id: &str,
    actuator_id: &str,
) -> Result<Option<Channel>, EdgeError> {
    let row = sqlx::query(select!(" WHERE device_id=? AND actuator_id=?"))
        .bind(device_id)
        .bind(actuator_id)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
    Ok(row.as_ref().map(from_row))
}

/// Stores a channel's settings, keeping what was last sent.
///
/// # Errors
/// On a storage failure.
pub async fn save(db: &rhizo_storage::EdgeDb, c: &Channel, now_ms: i64) -> Result<(), EdgeError> {
    let s = c.schedule;
    sqlx::query(
        "INSERT INTO light_channels(device_id,actuator_id,mode,manual_output,manual_until,schedule_on_minute,schedule_off_minute,schedule_output,utc_offset_minutes,updated_at)
         VALUES(?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(device_id,actuator_id) DO UPDATE SET mode=excluded.mode,manual_output=excluded.manual_output,manual_until=excluded.manual_until,schedule_on_minute=excluded.schedule_on_minute,schedule_off_minute=excluded.schedule_off_minute,schedule_output=excluded.schedule_output,utc_offset_minutes=excluded.utc_offset_minutes,updated_at=excluded.updated_at",
    )
    .bind(&c.device_id)
    .bind(&c.actuator_id)
    .bind(c.mode.as_str())
    .bind(i64::from(c.manual_output))
    .bind(c.manual_until)
    .bind(s.map(|s| i64::from(s.on_minute)))
    .bind(s.map(|s| i64::from(s.off_minute)))
    .bind(s.map_or(100, |s| i64::from(s.output_percent)))
    .bind(s.map_or(0, |s| i64::from(s.utc_offset_minutes)))
    .bind(now_ms)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}

/// Publishes one `command.light`. Never retained.
///
/// # Errors
/// On an invalid id, an encoding failure or a broker failure.
pub async fn send(
    commander: &Commander,
    device_id: &str,
    actuator_id: &str,
    output_percent: u8,
    now: DateTime<Utc>,
) -> Result<(), EdgeError> {
    let device = rhizo_mqtt_contract::DeviceId::parse(device_id)
        .map_err(|_| EdgeError::Decode(format!("`{device_id}` is not a valid device id")))?;
    let actuator = SensorId::parse(actuator_id)
        .map_err(|_| EdgeError::Decode(format!("`{actuator_id}` is not a valid actuator id")))?;
    let at = now.timestamp_millis();
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::CommandLight,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        device_id: device.clone(),
        boot_id: None,
        sequence: None,
        device_time_ms: None,
        clock_synced: None,
        data: LightCommand {
            command_id: CommandId::from_uuid(uuid::Uuid::now_v7()),
            actuator_id: actuator,
            output_percent: output_percent.min(100),
            lease_seconds: LEASE_SECONDS,
            issued_at_ms: UtcMillis(at),
            expires_at_ms: UtcMillis(at + COMMAND_TTL_MS),
        },
    }
    .to_json()
    .map_err(|e| EdgeError::Decode(e.to_string()))?;
    commander
        .transport()
        .publish(
            Topic::CommandLight(device).as_string(),
            payload.into_bytes(),
            false,
        )
        .await
        .map_err(|e| EdgeError::Mqtt(e.to_string()))
}

/// Sends what one channel needs now, and records it if it went out.
///
/// # Errors
/// On a storage or broker failure.
pub async fn apply(
    commander: &Commander,
    c: &Channel,
    now: DateTime<Utc>,
) -> Result<u8, EdgeError> {
    let at = now.timestamp_millis();
    let level = desired(c, at);
    if due(c, level, at) {
        send(commander, &c.device_id, &c.actuator_id, level, now).await?;
        sqlx::query("UPDATE light_channels SET last_sent_output=?,last_sent_at=? WHERE device_id=? AND actuator_id=?")
            .bind(i64::from(level))
            .bind(at)
            .bind(&c.device_id)
            .bind(&c.actuator_id)
            .execute(commander.db().pool())
            .await
            .map_err(storage)?;
    }
    Ok(level)
}

/// One pass over every channel. A failure on one channel does not stop the rest.
pub async fn pass(commander: &Commander, now: DateTime<Utc>) {
    let all = match channels(commander.db()).await {
        Ok(all) => all,
        Err(error) => {
            tracing::warn!(%error, "could not read light channels");
            return;
        }
    };
    for c in all {
        if let Err(error) = apply(commander, &c, now).await {
            tracing::warn!(%error, device = c.device_id, light = c.actuator_id, "light command failed");
        }
    }
}

/// Runs [`pass`] every `interval` until shutdown.
pub async fn run(
    commander: Commander,
    clock: Arc<dyn rhizo_domain::Clock>,
    interval: StdDuration,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { return Ok(()); },
            _ = ticker.tick() => pass(&commander, clock.now()).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(mode: Mode) -> Channel {
        Channel {
            device_id: "plant-node-01".into(),
            actuator_id: "light-1".into(),
            mode,
            manual_output: 70,
            manual_until: None,
            schedule: Some(Schedule {
                on_minute: 6 * 60,
                off_minute: 22 * 60,
                output_percent: 80,
                utc_offset_minutes: 60,
            }),
            last_sent_output: None,
            last_sent_at: None,
        }
    }

    const MIN: i64 = 60_000;

    #[test]
    fn schedules_follow_their_offset_and_wrap_midnight() {
        let day = channel(Mode::Schedule);
        // 05:00 UTC is 06:00 at +60: on. 21:00 UTC is 22:00: off.
        assert_eq!(desired(&day, 5 * 60 * MIN), 80);
        assert_eq!(desired(&day, (5 * 60 - 1) * MIN), 0);
        assert_eq!(desired(&day, 21 * 60 * MIN), 0);
        let night = Schedule {
            on_minute: 20 * 60,
            off_minute: 4 * 60,
            output_percent: 50,
            utc_offset_minutes: 0,
        };
        assert!(night.is_on(23 * 60 * MIN) && night.is_on(MIN) && !night.is_on(12 * 60 * MIN));
        assert!(
            !Schedule {
                off_minute: 20 * 60,
                ..night
            }
            .is_on(20 * 60 * MIN)
        );
        assert!(
            Schedule {
                output_percent: 0,
                ..night
            }
            .validate()
            .is_err()
        );
        assert!(
            Schedule {
                on_minute: 1440,
                ..night
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn manual_levels_end_and_off_is_off() {
        let mut c = channel(Mode::Manual);
        assert_eq!(desired(&c, 0), 70);
        c.manual_until = Some(10 * MIN);
        assert_eq!(desired(&c, 10 * MIN - 1), 70);
        assert_eq!(desired(&c, 10 * MIN), 0);
        assert_eq!(desired(&channel(Mode::Off), 12 * 60 * MIN), 0);
    }

    #[test]
    fn only_changes_and_renewals_are_sent() {
        let mut c = channel(Mode::Manual);
        assert!(due(&c, 70, 0), "first on");
        assert!(!due(&c, 0, 0), "a never-lit channel needs no off");
        c.last_sent_output = Some(70);
        c.last_sent_at = Some(0);
        assert!(!due(&c, 70, RENEW_EVERY_MS - 1));
        assert!(due(&c, 70, RENEW_EVERY_MS), "renew before the lease ends");
        assert!(due(&c, 0, 1), "a change is sent at once");
        c.last_sent_output = Some(0);
        assert!(!due(&c, 0, 10 * RENEW_EVERY_MS), "off is not renewed");
        assert!(RENEW_EVERY_MS * 3 <= i64::from(LEASE_SECONDS) * 1000);
    }
}
