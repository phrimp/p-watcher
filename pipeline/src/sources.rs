//! What the pipeline reads of `config/sources.yaml` (owned and validated by the Python
//! ingestion registry): each source's `scope`, platform and `trust` (docs/specs/
//! pipeline-rust.md, "Shared data with the Python side"). Other fields are ingestion's
//! business and are ignored. A source with no `scope` is national, as in the registry; a
//! source missing from the file is treated as national too (its items then need a hint of
//! the city), and as of trust `unknown`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::config::{ConfigFileError, decode_yaml};
use crate::quality::Scope;

#[derive(Debug, Deserialize)]
struct File {
    sources: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct Entry {
    id: String,
    platform: Option<String>,
    scope: Option<String>,
    trust: Option<String>,
}

/// How far a source's word goes in corroboration (pipeline spec, "Source trust and scope").
pub const TRUSTS: [&str; 4] = ["official", "outlet", "community", "unknown"];

#[derive(Debug, thiserror::Error)]
pub enum SourcesError {
    #[error(transparent)]
    File(#[from] ConfigFileError),
    #[error("{path}: source {id:?}: scope {scope:?} is not city or national")]
    Scope {
        path: PathBuf,
        id: String,
        scope: String,
    },
    #[error("{path}: source {id:?}: trust {trust:?} is not one of official, outlet, community, unknown")]
    Trust {
        path: PathBuf,
        id: String,
        trust: String,
    },
}

/// One source as the pipeline sees it.
#[derive(Debug, Clone)]
struct Source {
    scope: Scope,
    platform: String,
    trust: &'static str,
}

#[derive(Debug, Clone, Default)]
pub struct Registry(HashMap<String, Source>);

impl Registry {
    /// `path` only names the file in errors.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Registry, SourcesError> {
        let file: File = decode_yaml(path, bytes)?;
        let mut sources = HashMap::new();
        for entry in file.sources {
            let scope = match entry.scope.as_deref() {
                None | Some("national") => Scope::National,
                Some("city") => Scope::City,
                Some(other) => {
                    return Err(SourcesError::Scope {
                        path: path.to_path_buf(),
                        id: entry.id,
                        scope: other.to_string(),
                    });
                }
            };
            let trust = match entry.trust.as_deref() {
                None => "unknown",
                Some(trust) => {
                    TRUSTS
                        .iter()
                        .find(|t| **t == trust)
                        .copied()
                        .ok_or_else(|| SourcesError::Trust {
                            path: path.to_path_buf(),
                            id: entry.id.clone(),
                            trust: trust.to_string(),
                        })?
                }
            };
            sources.insert(
                entry.id,
                Source {
                    scope,
                    platform: entry.platform.unwrap_or_default(),
                    trust,
                },
            );
        }
        Ok(Registry(sources))
    }

    pub fn of(&self, source_id: &str) -> Scope {
        self.0
            .get(source_id)
            .map(|source| source.scope)
            .unwrap_or(Scope::National)
    }

    /// The source's platform, or "" when the file doesn't list it.
    pub fn platform(&self, source_id: &str) -> &str {
        self.0
            .get(source_id)
            .map(|source| source.platform.as_str())
            .unwrap_or("")
    }

    /// The source's trust: official, outlet, community or unknown (also for a source the
    /// file doesn't list).
    pub fn trust(&self, source_id: &str) -> &'static str {
        self.0.get(source_id).map_or("unknown", |source| source.trust)
    }
}
