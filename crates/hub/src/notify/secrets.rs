//! Write-once channel credentials. Only the settings transaction publishes
//! a generation. Never reuse a file left by an interrupted save.
use super::delivery::CHANNELS;
use sqlx::SqlitePool;
use std::{fs, io, path::PathBuf};

#[cfg(not(test))]
fn dir(_: &SqlitePool) -> PathBuf {
    PathBuf::from("local/secrets")
}

#[cfg(test)]
fn dir(pool: &SqlitePool) -> PathBuf {
    // HubDb::in_memory gives each database its own UUID, even in a single
    // cargo test process. Clones of the pool keep the same name.
    use std::hash::{Hash as _, Hasher as _};
    let mut id = std::hash::DefaultHasher::new();
    pool.connect_options().get_filename().hash(&mut id);
    std::env::temp_dir().join(format!(
        "rhizo-secrets-{}-{}",
        std::process::id(),
        id.finish()
    ))
}

#[cfg(test)]
pub(super) fn test_files(pool: &SqlitePool) -> impl Drop {
    struct Files(PathBuf);
    impl Drop for Files {
        fn drop(&mut self) {
            if let Ok(files) = fs::read_dir(&self.0) {
                for file in files.flatten() {
                    let _ = fs::remove_file(file.path());
                }
                let _ = fs::remove_dir(&self.0);
            }
        }
    }
    let root = dir(pool);
    assert!(
        fs::create_dir(&root).is_ok(),
        "test secrets must be isolated"
    );
    Files(root)
}

fn path(pool: &SqlitePool, name: &str, revision: u64) -> PathBuf {
    if revision == 0 {
        dir(pool).join(name)
    } else {
        dir(pool).join(format!("{name}.r{revision}"))
    }
}

#[cfg(test)]
pub(super) fn exists(pool: &SqlitePool, name: &str, revision: u64) -> bool {
    path(pool, name, revision).is_file()
}

pub(super) fn read(pool: &SqlitePool, name: &str, revision: u64) -> io::Result<Option<String>> {
    match fs::read_to_string(path(pool, name, revision)) {
        Ok(text) if !text.trim().is_empty() => Ok(Some(text.trim().to_owned())),
        Ok(_) => Err(io::Error::other("empty channel credential")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) fn write(pool: &SqlitePool, name: &str, revision: u64, value: &str) -> io::Result<()> {
    use io::Write as _;
    fs::create_dir_all(dir(pool))?;
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .create_new(true)
        .write(true)
        .open(path(pool, name, revision))?;
    file.write_all(value.as_bytes())?;
    file.sync_all()
}

pub(super) struct Input<'a> {
    pub name: &'static str,
    pub value: &'a str,
    pub required: bool,
}

/// Called under BEGIN IMMEDIATE. Count even unpublished generations when
/// choosing a fresh number. Collect only exact channel file names, never
/// other files in the shared secrets directory. Keep the last committed set.
pub(super) fn prepare(
    pool: &SqlitePool,
    previous: u64,
    values: &[Input<'_>],
) -> io::Result<(u64, Vec<PathBuf>)> {
    fs::create_dir_all(dir(pool))?;
    let mut highest = previous;
    let mut obsolete = Vec::new();
    for entry in fs::read_dir(dir(pool))? {
        let entry = entry?;
        let file = entry.file_name();
        let Some(file) = file.to_str() else { continue };
        for name in CHANNELS.iter().map(|c| c.secret).filter(|n| !n.is_empty()) {
            let revision = if file == name {
                0
            } else if let Some(n) = file
                .strip_prefix(name)
                .and_then(|s| s.strip_prefix(".r"))
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|n| *n != 0 && file == format!("{name}.r{n}"))
            {
                n
            } else {
                continue;
            };
            highest = highest.max(revision);
            if revision != previous {
                if revision == 0 {
                    // A plain file after the first rotation was placed by
                    // hand: never read, so say so before it goes.
                    tracing::warn!(
                        credential = name,
                        "a plain credential file was not in use since the first rotation and is retired; enter credentials in the dashboard"
                    );
                }
                obsolete.push(entry.path());
            }
        }
    }
    let next = highest
        .checked_add(1)
        .ok_or_else(|| io::Error::other("no secret revision left"))?;
    for &Input {
        name,
        value,
        required,
    } in values
    {
        if !value.is_empty() {
            write(pool, name, next, value)?;
            continue;
        }
        // Keep usable credentials even when authentication is off. A broken,
        // unused file must not block rotating another channel's credential.
        match read(pool, name, previous) {
            Ok(Some(old)) => write(pool, name, next, &old)?,
            Ok(None) if required => return Err(io::Error::other("missing channel credential")),
            Err(e) if required => return Err(e),
            _ => {}
        }
    }
    #[cfg(unix)]
    fs::File::open(dir(pool))?.sync_all()?;
    Ok((next, obsolete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{api::testsupport::TestApi, notify::delivery};
    use serde_json::json;

    #[tokio::test]
    async fn settings_distinguish_missing_broken_and_usable_credentials() {
        let a = TestApi::start().await;
        let pool = a.db.pool();
        let _files = test_files(pool);
        let url = "/api/v1/notifications/settings";
        let missing = a.get(url).await.1;
        assert_eq!(missing["unusable_secrets"], json!([]));
        assert_eq!(missing["configured"], false);

        write(pool, delivery::TOKEN, 0, "").unwrap();
        write(pool, delivery::SMTP, 0, "  ").unwrap();
        // Invalid UTF-8 produces a read error even when tests run as root.
        fs::write(path(pool, delivery::WEBHOOK, 0), [0xff]).unwrap();
        let broken = a.get(url).await.1;
        for key in ["configured", "smtp_password", "webhook_secret"] {
            assert_eq!(broken[key], false);
        }
        for field in ["token", "smtp_password", "webhook_secret"] {
            assert!(
                broken["unusable_secrets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == field)
            );
        }
        let mut settings = json!({
            "email":{"enabled":true, "host":"smtp.example.test", "from":"hub@example.test", "to":["owner@example.test"]},
            "webhook":{"enabled":true, "url":"http://192.168.1.5/test", "scope":"local", "auth":"none"}
        });
        let save = |body| a.json("POST", url, body);
        settings["webhook"]["auth"] = json!("hmac");
        assert_eq!(save(json!({"settings":settings})).await.0, 400);
        settings["webhook"]["auth"] = json!("none");
        settings["email"]["username"] = json!("hub");
        assert_eq!(save(json!({"settings":settings})).await.0, 400);
        settings["email"]["username"] = json!("");
        assert_eq!(
            save(json!({"settings":settings,"smtp_password":"  "}))
                .await
                .0,
            400
        );
        assert_eq!(
            save(json!({"settings":settings,"webhook_secret":" ".repeat(20)}))
                .await
                .0,
            400
        );

        // A new Telegram token can be saved despite the two unused files.
        let token = "42:test-token-123456789012345";
        assert_eq!(
            save(json!({"settings":settings,"token":token})).await.0,
            200
        );
        let stored = a.get(url).await.1;
        assert_eq!(stored["configured"], true);
        assert_eq!(stored["unusable_secrets"], json!([]));
        assert!(!stored.to_string().contains(token));
        settings["revision"] = stored["settings"]["revision"].clone();
        settings["email"]["username"] = json!("hub");
        settings["webhook"]["auth"] = json!("bearer");
        assert_eq!(save(json!({"settings":settings, "smtp_password":"test-password", "webhook_secret":"test-webhook-secret"})).await.0, 200);
        let restored = a.get(url).await.1;
        for key in ["configured", "smtp_password", "webhook_secret"] {
            assert_eq!(restored[key], true);
        }
    }
}
