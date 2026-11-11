//! What every settings file shares: strict UTF-8, YAML into typed settings (unknown fields
//! are each settings type's business), and the hash of the parsed settings that a stage
//! version carries, so comments and layout never change a version.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum ConfigFileError {
    #[error("{path}: not UTF-8: {source}")]
    NotUtf8 {
        path: PathBuf,
        source: std::string::FromUtf8Error,
    },
    #[error("{path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<serde_saphyr::Error>,
    },
    #[error("{path}: cannot encode the settings for the stage version: {source}")]
    Encode {
        path: PathBuf,
        source: serde_json::Error,
    },
}

/// The file's bytes as YAML settings. `path` only names the file in errors.
pub fn decode_yaml<T: DeserializeOwned>(path: &Path, bytes: Vec<u8>) -> Result<T, ConfigFileError> {
    let text = String::from_utf8(bytes).map_err(|source| ConfigFileError::NotUtf8 {
        path: path.to_path_buf(),
        source,
    })?;
    serde_saphyr::from_str(&text).map_err(|source| ConfigFileError::Parse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })
}

/// A short hash (8 hex digits) of the parsed settings and any extra data they depend on
/// (such as a table file), for a stage version.
pub fn settings_hash<T: Serialize>(
    path: &Path,
    settings: &T,
    extra: &[&[u8]],
) -> Result<String, ConfigFileError> {
    let canonical = serde_json::to_vec(settings).map_err(|source| ConfigFileError::Encode {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Sha256::new();
    hasher.update(&canonical);
    for bytes in extra {
        hasher.update(bytes);
    }
    Ok(hasher
        .finalize()
        .iter()
        .take(4)
        .map(|b| format!("{b:02x}"))
        .collect())
}
