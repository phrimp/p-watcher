//! What the pipeline reads of `config/sources.yaml` (owned and validated by the Python
//! ingestion registry): each source's `scope` (docs/specs/pipeline-rust.md, "Shared data
//! with the Python side"). Other fields are ingestion's business and are ignored. A source
//! with no `scope` is national, as in the registry; a source missing from the file is
//! treated as national too (its items then need a hint of the city).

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
}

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
}

#[derive(Debug, Clone, Default)]
pub struct Scopes(HashMap<String, (Scope, String)>);

impl Scopes {
    /// `path` only names the file in errors.
    pub fn from_bytes(path: &Path, bytes: Vec<u8>) -> Result<Scopes, SourcesError> {
        let file: File = decode_yaml(path, bytes)?;
        let mut scopes = HashMap::new();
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
            scopes.insert(entry.id, (scope, entry.platform.unwrap_or_default()));
        }
        Ok(Scopes(scopes))
    }

    pub fn of(&self, source_id: &str) -> Scope {
        self.0
            .get(source_id)
            .map(|(scope, _)| *scope)
            .unwrap_or(Scope::National)
    }

    /// The source's platform, or "" when the file doesn't list it.
    pub fn platform(&self, source_id: &str) -> &str {
        self.0
            .get(source_id)
            .map(|(_, platform)| platform.as_str())
            .unwrap_or("")
    }
}
