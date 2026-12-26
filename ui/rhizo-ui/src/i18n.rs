//! One locale per browser document. Catalogs are embedded in WASM so the
//! desktop and offline builds never need to fetch a translation file.
use std::{cell::Cell, collections::BTreeMap, sync::LazyLock};

type Catalog = BTreeMap<String, String>;
pub struct Language {
    pub code: &'static str,
    pub name: &'static str,
    json: &'static str,
}

macro_rules! languages {
    ($($code:literal => $name:literal),*) => {
        &[$(Language {code:$code,name:$name,json:include_str!(concat!("locales/",$code,".json"))}),*]
    };
}
pub const LANGUAGES: &[Language] =
    languages!("en"=>"English","ru"=>"Русский","de"=>"Deutsch","es"=>"Español");
static CATALOGS: LazyLock<Vec<Catalog>> = LazyLock::new(|| {
    LANGUAGES
        .iter()
        .map(|l| serde_json::from_str(l.json).expect("invalid translation catalog"))
        .collect()
});
thread_local! { static CURRENT:Cell<usize>=const {Cell::new(0)}; }

fn resolve(saved: Option<&str>, browser: &str) -> usize {
    let find = |tag: &str| {
        let base = tag.split(['-', '_']).next().unwrap_or_default();
        LANGUAGES
            .iter()
            .position(|l| l.code.eq_ignore_ascii_case(base))
    };
    saved.and_then(find).or_else(|| find(browser)).unwrap_or(0)
}

#[cfg(target_arch = "wasm32")]
pub fn init() -> usize {
    let browser = leptos::prelude::window()
        .navigator()
        .language()
        .unwrap_or_default();
    let index = resolve(crate::browser::setting("language").as_deref(), &browser);
    activate(index);
    index
}

#[cfg(target_arch = "wasm32")]
pub fn activate(index: usize) {
    let lang = &LANGUAGES[index];
    CURRENT.set(index);
    let doc = leptos::prelude::document();
    if let Some(html) = doc.document_element() {
        let _ = html.set_attribute("lang", lang.code);
    }
    doc.set_title(&format!("Rhizo Edge | {}", t("title")));
}

/// The code of the language in use.
#[cfg(target_arch = "wasm32")]
pub fn current() -> &'static str {
    LANGUAGES[CURRENT.get()].code
}

fn lookup<'a>(catalog: &'a Catalog, english: &'a Catalog, key: &str) -> Option<&'a str> {
    catalog
        .get(key)
        .filter(|s| !s.is_empty())
        .or_else(|| english.get(key))
        .map(String::as_str)
}

pub fn t(key: &'static str) -> &'static str {
    lookup(&CATALOGS[CURRENT.get()], &CATALOGS[0], key).unwrap_or(key)
}

/// The text for a code the Hub sent, or the code itself when it is new.
pub fn coded(prefix: &str, code: &str) -> String {
    lookup(
        &CATALOGS[CURRENT.get()],
        &CATALOGS[0],
        &format!("{prefix}_{code}"),
    )
    .map_or_else(|| crate::measurements::bounded(code), Into::into)
}

/// The text of a key the Hub names, such as a measurement kind, or the key
/// itself when this page has none.
pub fn word(key: &str) -> String {
    lookup(&CATALOGS[CURRENT.get()], &CATALOGS[0], key)
        .map_or_else(|| crate::measurements::bounded(key), Into::into)
}

/// Words for an error code of the Hub that has its own text here.
pub fn refusal(code: &str, reason: Option<&str>) -> Option<String> {
    let text = |key: &str| lookup(&CATALOGS[CURRENT.get()], &CATALOGS[0], key);
    let base = text(&format!("err_{code}"))?;
    Some(match reason {
        Some(reason) => format!("{base} {}", coded("h_why", reason)),
        None => base.to_owned(),
    })
}

// Insert each argument exactly once. Braces in names or text are literal.
pub fn message(key: &'static str, args: &[&dyn std::fmt::Display]) -> String {
    let mut parts = t(key).split("{}");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for arg in args {
        use std::fmt::Write;
        write!(out, "{arg}").unwrap();
        out.push_str(parts.next().unwrap_or_default());
    }
    out
}
macro_rules! msg {
    ($key:literal,$($arg:expr),+ $(,)?) => {
        crate::i18n::message($key,&[$(&$arg),+])
    };
}

// Hub supplies English registry labels and diagnostics. Leave unfamiliar
// labels intact so future event types remain usable on older dashboards.
static ENGLISH: LazyLock<BTreeMap<&str, &str>> = LazyLock::new(|| {
    CATALOGS[0]
        .iter()
        .map(|(key, value)| (value.as_str(), key.as_str()))
        .chain(WIRE)
        .collect()
});
/// Texts the Hub sends that this page words differently. The API keeps them.
const WIRE: [(&str, &str); 5] = [
    ("Node", "group_node"),
    ("unknown Node", "no_node"),
    ("this Node has no such sensor", "no_sensor_api"),
    (
        "this event type cannot be recorded by hand. Pump runs come from the Node",
        "bad_type",
    ),
    ("Shut down by the Node", "shutdown_event"),
];
pub fn known(value: &str) -> &str {
    ENGLISH.get(value).map_or(value, |key| t(key))
}

pub fn decimal(value: String) -> String {
    value.replace('.', t("decimal"))
}

/// Group large counts without changing precision or editable field values.
pub fn count(n: i64) -> String {
    let mut digits = n.to_string();
    let mut pos = digits.len();
    while pos > 3 + usize::from(n < 0) {
        pos -= 3;
        digits.insert_str(pos, t("group"));
    }
    digits
}

pub fn detail(line: &str) -> String {
    let Some((field, value)) = line.split_once(": ") else {
        return line.to_owned();
    };
    let value = match field {
        "Condition" | "Hail" => known(value).to_owned(),
        "Temperature" | "Wind" | "Rain" | "Snow depth" => decimal(value.to_owned()),
        _ => value.to_owned(),
    };
    format!("{}: {value}", known(field))
}

pub fn hub_error(text: &str) -> String {
    if let Some((field, range)) = text.split_once(" must be between ")
        && let Some((lo, rest)) = range.split_once(" and ")
        && let Some((hi, unit)) = rest.split_once(' ')
    {
        return msg!(
            "bounds",
            known(field),
            decimal(lo.into()),
            decimal(hi.into()),
            unit
        );
    }
    if let Some((field, limit)) = text.split_once(" can have at most ")
        && let Some(n) = limit.strip_suffix(" characters")
    {
        return msg!("field_limit", known(field), n);
    }
    if let Some(field) = text.strip_suffix(" must be one of the listed values") {
        return msg!("choice", known(field));
    }
    if let Some((kind, field)) = text.split_once(" has no detail ") {
        return msg!("bad_field", known(kind), field);
    }
    known(text).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogs_match_english_and_templates() {
        for (lang, dict) in LANGUAGES.iter().zip(CATALOGS.iter()) {
            assert!(dict.keys().eq(CATALOGS[0].keys()), "{}", lang.code);
            // A key written twice would silently replace the first text.
            let lines = lang.json.lines().filter(|l| l.starts_with("  \"")).count();
            assert_eq!(lines, dict.len(), "{} repeats a key", lang.code);
            for (key, value) in dict {
                assert!(!value.is_empty(), "{} {key}", lang.code);
                assert_eq!(
                    value.matches("{}").count(),
                    CATALOGS[0][key].matches("{}").count(),
                    "{} {key}",
                    lang.code
                );
            }
            assert_eq!(dict["months"].split_whitespace().count(), 12);
        }
        assert_eq!(
            lookup(&Catalog::new(), &CATALOGS[0], "title"),
            Some("Telemetry")
        );
    }
    /// Every event type the Hub can record has a label (the catalog test
    /// above then requires it in all four languages), and a type from a
    /// newer Hub shows its own code instead of nothing.
    #[test]
    fn every_known_event_type_has_a_label() {
        let families: [(&str, &[&str]); 8] = [
            (
                "node",
                &[
                    "registered",
                    "online",
                    "offline",
                    "boot",
                    "stale",
                    "isolated",
                    "reconciled",
                    "node_restart",
                    "capabilities_changed",
                    "config_drift",
                    "shutdown",
                    "boot_id_thrash",
                    "sequence_regression",
                    "sensor_invalid",
                    "history_unavailable",
                    "watering_offline_autonomous",
                    "offline_refused",
                    "history_gap",
                    "policy_activated",
                    "lockout_set",
                    "lockout_cleared",
                ],
            ),
            (
                "plant",
                &[
                    "clock_step",
                    "lockout_set",
                    "lockout_cleared",
                    "irrigation_state_changed",
                    "threshold_warning",
                    "threshold_critical",
                    "threshold_normal",
                    "anomaly",
                ],
            ),
            (
                "ota",
                &[
                    "published",
                    "request",
                    "accepted",
                    "downloading",
                    "verified",
                    "restarting",
                    "trial",
                    "confirmed",
                    "rolled_back",
                    "refused",
                    "failed",
                    "cancelled",
                    "completed",
                    "expired",
                    "publish_failed",
                    "unknown",
                ],
            ),
            (
                "config",
                &["sent", "applied", "rejected", "failed", "replaced"],
            ),
            ("calibration", &["started", "accepted", "discarded"]),
            (
                "command",
                &[
                    "request",
                    "issued",
                    "published",
                    "sent",
                    "in_flight",
                    "completed",
                    "failed",
                    "interrupted",
                    "rejected",
                    "refused",
                    "expired",
                    "cancelled",
                ],
            ),
            (
                "watering",
                &[
                    "started",
                    "running",
                    "completed",
                    "failed",
                    "interrupted",
                    "rejected",
                ],
            ),
            ("hub", &["started", "test"]),
        ];
        let mut missing = Vec::new();
        for (family, kinds) in families {
            for kind in kinds {
                let key = format!("notice_{family}.{kind}");
                if lookup(&CATALOGS[0], &CATALOGS[0], &key).is_none() {
                    missing.push(key);
                }
            }
        }
        for key in [
            "notice_notification.failed",
            "notice_lighting.command",
            "notice_pump.stop_requested",
            "notice_observer.unprocessed",
            "notice_unknown",
        ] {
            if lookup(&CATALOGS[0], &CATALOGS[0], key).is_none() {
                missing.push(key.to_owned());
            }
        }
        assert!(missing.is_empty(), "{missing:?}");
        CURRENT.set(2);
        assert_eq!(
            coded("notice", "future.kind_v9"),
            crate::measurements::bounded("future.kind_v9")
        );
        CURRENT.set(0);
    }
    #[test]
    fn saved_language_wins_and_unknown_locales_fall_back() {
        for (saved, browser, expected) in [
            (Some("ru"), "de-DE", "ru"),
            (None, "es-MX", "es"),
            (Some("xx"), "DE_at", "de"),
            (None, "ja-JP", "en"),
        ] {
            assert_eq!(LANGUAGES[resolve(saved, browser)].code, expected);
        }
    }
    #[test]
    fn dates_counts_and_registry_fields_follow_the_language() {
        for (index, date, rows) in [
            (0, "Jan 1", "25,920"),
            (1, "1 янв", "25\u{202f}920"),
            (2, "1. Jan", "25.920"),
            (3, "1 ene", "25.920"),
        ] {
            CURRENT.set(index);
            assert_eq!(crate::plot::formatted(0, "%b %-d"), date);
            assert_eq!(count(25920), rows);
            assert_eq!(detail("Hail: yes"), format!("{}: {}", t("hail"), t("yes")));
            assert_eq!(
                hub_error("Wind must be between 0 and 500 km/h"),
                msg!("bounds", t("wind"), 0, 500, "km/h")
            );
        }
        CURRENT.set(0);
    }
    #[test]
    fn switching_preserves_free_text_and_numeric_precision() {
        for (index, title) in ["Telemetry", "Показания", "Messwerte", "Telemetría"]
            .iter()
            .enumerate()
        {
            CURRENT.set(index);
            assert_eq!(t("title"), *title);
            assert_eq!(
                decimal("21.50".into()),
                if index == 0 { "21.50" } else { "21,50" }
            );
            assert!(detail("From: Rain 2.5 {}").ends_with(": Rain 2.5 {}"));
            assert_eq!(known("Future event"), "Future event");
            assert_eq!(hub_error("unknown Node"), t("no_node"));
            assert!(WIRE.iter().all(|(text, key)| known(text) == t(key)));
        }
        CURRENT.set(0);
    }
}
