//! Ordered per-chat routing. Local inbox creation is independent of every rule.
use super::*;

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Route {
    enabled: bool,
    priority: u16,
    /// telegram (default when empty), email or webhook.
    channel: String,
    recipient: String,
    category: String,
    object: String,
    critical_only: bool,
    escalation_only: bool,
    mute: bool,
}

/// Every configured destination, whether or not its channel is enabled.
fn destinations(s: &Settings, channel: &str) -> Vec<String> {
    match channel {
        "" | "telegram" => s.recipients.clone(),
        "email" => s.email.to.clone(),
        "webhook" => vec!["webhook".into()],
        _ => Vec::new(),
    }
}

fn channel(r: &Route) -> &'static str {
    match r.channel.as_str() {
        "email" => "email",
        "webhook" => "webhook",
        _ => "telegram",
    }
}

pub(super) fn valid(s: &Settings) -> bool {
    s.rules.len() <= 64
        && (s.escalate_s == 0 || (60..=2592000).contains(&s.escalate_s))
        && s.rules.iter().all(|r| {
            matches!(r.channel.as_str(), "" | "telegram" | "email" | "webhook")
                && destinations(s, &r.channel).contains(&r.recipient)
                && [&r.category, &r.object].iter().all(|id| {
                    id.len() <= 96
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        })
}

/// The (channel, recipient) pairs that get this transition, at most once each.
pub(super) fn recipients(
    s: &Settings,
    kind: &str,
    severity: &str,
    objects: &[String],
    stage: &str,
) -> Vec<(&'static str, String)> {
    if stage == "resolved" && s.no_recovery {
        return Vec::new();
    }
    let category = kind.split('.').next().unwrap_or(kind);
    let critical = severity == "critical";
    let mut all = Vec::new();
    for (name, on) in [
        ("telegram", s.telegram),
        ("email", s.email.enabled),
        ("webhook", s.webhook.enabled),
    ] {
        if !on {
            continue;
        }
        for to in destinations(s, name) {
            let chosen = if s.rules.is_empty() {
                (!s.critical_only || critical)
                    && (s.categories.is_empty() || s.categories.iter().any(|c| c == category))
                    && (s.objects.is_empty() || objects.iter().any(|o| s.objects.contains(o)))
            } else {
                // Later row wins ties. A destination appears once per channel.
                s.rules
                    .iter()
                    .filter(|r| {
                        r.enabled
                            && channel(r) == name
                            && r.recipient == to
                            && (!r.critical_only || critical)
                            && (!r.escalation_only || matches!(stage, "escalated" | "resolved"))
                            && (r.category.is_empty()
                                || r.category == category
                                || r.category == kind)
                            && (r.object.is_empty() || objects.contains(&r.object))
                    })
                    .max_by_key(|r| r.priority)
                    .is_some_and(|r| !r.mute)
            };
            if chosen {
                all.push((name, to));
            }
        }
    }
    all
}

pub(super) async fn escalate(pool: &SqlitePool, s: &Settings, now: i64) -> Result<()> {
    if s.escalate_s == 0 {
        return Ok(());
    }
    let ids=sqlx::query_scalar::<_,String>("SELECT id FROM alert_episodes WHERE acknowledged IS NULL AND resolved IS NULL AND opened<=? AND id NOT IN (SELECT episode FROM observer_escalations) LIMIT 32")
        .bind(now-i64::from(s.escalate_s)*1000).fetch_all(pool).await?;
    for id in ids {
        let mut tx = pool.begin().await?;
        let inserted=sqlx::query("INSERT OR IGNORE INTO observer_escalations SELECT id,? FROM alert_episodes WHERE id=? AND acknowledged IS NULL AND resolved IS NULL")
            .bind(now).bind(&id).execute(&mut *tx).await?.rows_affected();
        if inserted > 0 {
            // Escalate delivery only. The physical hazard keeps its measured severity.
            sqlx::query("UPDATE alert_episodes SET reminded=? WHERE id=?")
                .bind(now)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
            notify(&mut tx, s, &id, "escalated", now).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap_priority_and_mute() {
        let route = |priority, mute| Route {
            enabled: true,
            priority,
            mute,
            recipient: "42".into(),
            ..Route::default()
        };
        let mut s = Settings {
            telegram: true,
            recipients: vec!["42".into()],
            rules: vec![route(1, false), route(2, false)],
            ..Settings::default()
        };
        assert_eq!(
            recipients(&s, "node.offline", "warning", &[], "active"),
            [("telegram", "42".to_owned())]
        );
        s.rules.push(route(5, true));
        assert!(recipients(&s, "node.offline", "warning", &[], "active").is_empty());
    }
}
