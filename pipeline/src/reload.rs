//! Settings files that reload while the pipeline runs (pipeline-rust spec, story 8–9):
//! re-read at most every [`CHECK_EVERY`], parsed again only when the content changed. An
//! edit that doesn't parse is logged and the last valid settings stay in force. Time comes
//! from the caller (the stage's clock), so tests control when a check happens.

use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};

pub const CHECK_EVERY: Duration = Duration::minutes(1);

type Parse<T, E> = fn(&Path, Vec<u8>) -> Result<T, E>;

struct Loaded<T> {
    current: Arc<T>,
    hash: [u8; 32],
    checked_at: DateTime<Utc>,
}

pub struct Reloading<T, E> {
    path: PathBuf,
    parse: Parse<T, E>,
    loaded: Mutex<Loaded<T>>,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError<E: std::error::Error + 'static> {
    #[error("cannot read {path}: {source}")]
    Read { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    Parse(E),
}

impl<T, E: std::error::Error + Display + 'static> Reloading<T, E> {
    /// The first load must succeed: there is nothing to fall back on. The first `get`
    /// checks the file again (cheap when unchanged): the stage's clock may be any time.
    pub fn load(path: &Path, parse: Parse<T, E>) -> Result<Self, LoadError<E>> {
        let bytes = std::fs::read(path).map_err(|source| LoadError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let hash = Sha256::digest(&bytes).into();
        let current = Arc::new(parse(path, bytes).map_err(LoadError::Parse)?);
        Ok(Reloading {
            path: path.to_path_buf(),
            parse,
            loaded: Mutex::new(Loaded {
                current,
                hash,
                checked_at: DateTime::<Utc>::MIN_UTC,
            }),
        })
    }

    /// The settings in force, after checking the file if a check is due. The file is read
    /// and parsed outside the lock, so other workers never wait on the disk.
    pub fn get(&self, now: DateTime<Utc>) -> Arc<T> {
        let (current, known) = {
            let mut loaded = self.lock();
            if now - loaded.checked_at < CHECK_EVERY {
                return loaded.current.clone();
            }
            loaded.checked_at = now;
            (loaded.current.clone(), loaded.hash)
        };
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) => {
                tracing::error!(path = %self.path.display(), %err, "cannot read the settings; keeping the last valid ones");
                return current;
            }
        };
        let hash: [u8; 32] = Sha256::digest(&bytes).into();
        if hash == known {
            return current;
        }
        match (self.parse)(&self.path, bytes) {
            Ok(fresh) => {
                let fresh = Arc::new(fresh);
                let mut loaded = self.lock();
                // Another worker may have loaded a newer copy meanwhile: keep the latest.
                if loaded.hash == known {
                    loaded.current = fresh;
                    loaded.hash = hash;
                    tracing::info!(path = %self.path.display(), "settings reloaded");
                }
                loaded.current.clone()
            }
            // The bad file's hash isn't stored, so the next check reports it again until
            // it is fixed.
            Err(err) => {
                tracing::error!(path = %self.path.display(), %err, "invalid settings; keeping the last valid ones");
                current
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Loaded<T>> {
        // The lock guards plain data that every write leaves whole, so a panic elsewhere
        // while it was held leaves nothing half-done: carry on with it.
        self.loaded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings in force, without checking the file.
    pub fn current(&self) -> Arc<T> {
        self.lock().current.clone()
    }
}
