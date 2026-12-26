//! Ordered per-chat routing. Local inbox creation is independent of every rule.
use super::*;

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Route {
    enabled: bool,
    priority: u16,
    recipient: String,
    category: String,
    object: String,
    critical_only: bool,
    escalation_only: bool,
    mute: bool,
}

pub(super) fn valid(s: &Settings) -> bool {
    s.rules.len() <= 64
        && (s.escalate_s == 0 || (60..=2592000).contains(&s.escalate_s))
        && s.rules.iter().all(|r| {
            s.recipients.contains(&r.recipient)
                && [&r.category, &r.object].iter().all(|id| {
                    id.len() <= 96
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                })
        })
}

pub(super) fn recipients<'a>(
    s: &'a Settings,
    kind: &str,
    severity: &str,
    objects: &[String],
    stage: &str,
) -> Vec<&'a str> {
    if !s.telegram || (stage == "resolved" && s.no_recovery) {
        return Vec::new();
    }
    let category = kind.split('.').next().unwrap_or(kind);
    let critical = severity == "critical";
    s.recipients
        .iter()
        .filter(|chat| {
            if s.rules.is_empty() {
                return (!s.critical_only || critical)
                    && (s.categories.is_empty() || s.categories.iter().any(|c| c == category))
                    && (s.objects.is_empty() || objects.iter().any(|o| s.objects.contains(o)));
            }
            // Later row wins ties. A chat appears at most once in the validated list.
            s.rules
                .iter()
                .filter(|r| {
                    r.enabled
                        && &r.recipient == *chat
                        && (!r.critical_only || critical)
                        && (!r.escalation_only || matches!(stage, "escalated" | "resolved"))
                        && (r.category.is_empty() || r.category == category || r.category == kind)
                        && (r.object.is_empty() || objects.contains(&r.object))
                })
                .max_by_key(|r| r.priority)
                .is_some_and(|r| !r.mute)
        })
        .map(String::as_str)
        .collect()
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
            ["42"]
        );
        s.rules.push(route(5, true));
        assert!(recipients(&s, "node.offline", "warning", &[], "active").is_empty());
    }
}
