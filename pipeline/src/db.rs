//! The pipeline's database login, from the environment like every other part
//! (`observe/db`): `DATABASE_PIPELINE_URL` without a password, and
//! `DATABASE_PIPELINE_PASSWORD_FILE` naming the mounted secret file.

use std::path::PathBuf;
use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

pub const URL_VAR: &str = "DATABASE_PIPELINE_URL";
pub const PASSWORD_FILE_VAR: &str = "DATABASE_PIPELINE_PASSWORD_FILE";

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("{URL_VAR} is not set; it is required to connect as the pipeline")]
    MissingUrl,
    #[error("{0} is not valid UTF-8")]
    NotUnicode(&'static str),
    #[error("{URL_VAR} is not a valid Postgres URL: {0}")]
    BadUrl(sqlx::Error),
    #[error("cannot read the password file {path} ({PASSWORD_FILE_VAR}): {source}")]
    PasswordFile { path: PathBuf, source: std::io::Error },
    #[error("cannot connect to the database: {0}")]
    Connect(sqlx::Error),
}

fn var(name: &'static str) -> Result<Option<String>, ConnectError> {
    match std::env::var(name) {
        Ok(value) if value.trim().is_empty() => Ok(None),
        Ok(value) => Ok(Some(value.trim().to_string())),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(ConnectError::NotUnicode(name)),
    }
}

pub async fn connect_from_env(max_connections: u32) -> Result<PgPool, ConnectError> {
    let url = var(URL_VAR)?.ok_or(ConnectError::MissingUrl)?;
    let mut options: PgConnectOptions = url.parse().map_err(ConnectError::BadUrl)?;
    if let Some(path) = var(PASSWORD_FILE_VAR)? {
        let path = PathBuf::from(path);
        let password = std::fs::read_to_string(&path).map_err(|source| ConnectError::PasswordFile {
            path: path.clone(),
            source,
        })?;
        options = options.password(password.trim_end_matches(['\r', '\n']));
    }
    PgPoolOptions::new()
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(options)
        .await
        .map_err(ConnectError::Connect)
}
