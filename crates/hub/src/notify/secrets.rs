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

/// Called under BEGIN IMMEDIATE. Count even unpublished generations when
/// choosing a fresh number. Collect only exact channel file names, never
/// other files in the shared secrets directory. Keep the last committed set.
pub(super) fn prepare(
    pool: &SqlitePool,
    previous: u64,
    values: &[(&str, &str)],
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
    for &(name, value) in values {
        if !value.is_empty() {
            write(pool, name, next, value)?;
        } else if let Some(old) = read(pool, name, previous)? {
            write(pool, name, next, &old)?;
        }
    }
    #[cfg(unix)]
    fs::File::open(dir(pool))?.sync_all()?;
    Ok((next, obsolete))
}
