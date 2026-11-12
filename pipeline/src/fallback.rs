//! The fallback chain after the rules for the optional LLM tasks (`pick_candidate`,
//! `same_story`; pipeline spec, "Decision engine"): the LLM when llm.yaml has the task and
//! the day's budget allows, else a person. One per stage: it holds the stage's view of
//! llm.yaml and the pause after an outage.

use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::llm::{Asked, LlmConfig, LlmState, Reply};
use crate::stage::{Item, StageError};

/// How long the calls pause after an outage.
const PAUSE: chrono::Duration = chrono::Duration::minutes(1);

/// What the chain made of a question.
#[derive(Debug)]
pub enum Fell<T> {
    /// The LLM's answer at or above the task's threshold, and who gave it.
    Sure { answer: T, confidence: f64, by: String },
    /// For a person: why (no_llm, budget, unsure, refused, invalid, llm_unavailable,
    /// llm_error), with the LLM's answer as a suggestion when it was unsure.
    Ask {
        reason: &'static str,
        suggestion: Option<serde_json::Value>,
    },
}

pub struct Fallback {
    task: &'static str,
    llm: LlmConfig,
    claude: crate::llm::ClaudeClient,
    paused_until: Mutex<Option<DateTime<Utc>>>,
}

impl Fallback {
    /// `llm_yaml` may be missing: every question then goes to a person.
    pub fn new(task: &'static str, llm_yaml: &std::path::Path) -> Result<Fallback, reqwest::Error> {
        Ok(Fallback {
            task,
            llm: LlmConfig::new(llm_yaml),
            claude: crate::llm::ClaudeClient::new()?,
            paused_until: Mutex::new(None),
        })
    }

    /// Asks the LLM `user` (the data block, already masked and escaped) with the task's
    /// prompt and `schema`, reading the answer with `parse`. Every call is recorded. An
    /// outage pauses the task's calls and fails the item as transient (tried again later).
    pub async fn decide<T: Serialize>(
        &self,
        item: &Item,
        schema: serde_json::Value,
        user: &str,
        parse: impl Fn(&serde_json::Value) -> Reply<T>,
    ) -> Result<Fell<T>, StageError> {
        let ask = |reason| {
            Ok(Fell::Ask {
                reason,
                suggestion: None,
            })
        };
        let Some(state) = self.llm.get(item.now) else {
            return ask("no_rule");
        };
        let settings = match state.as_ref() {
            LlmState::On(settings) => settings,
            LlmState::Off(_) => return ask("no_llm"),
        };
        let Some((task, prompt, version)) = settings.optional_task(self.task) else {
            return ask("no_llm");
        };
        {
            let paused = self
                .paused_until
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(until) = *paused
                && item.now < until
            {
                return Err(StageError::transient(format!(
                    "Claude API: paused after an outage until {until}"
                )));
            }
        }
        if crate::llm::spent_today(&item.pool, item.now).await? >= settings.daily_spend_cap_usd {
            return ask("budget");
        }
        let question = crate::llm::Question {
            record_task: self.task,
            raw_item_id: Some(item.raw_item_id),
            task,
            prompt,
            prompt_version: &version,
            schema,
            user,
            now: item.now,
        };
        match crate::llm::ask(&item.pool, &self.claude, settings, &question, parse).await? {
            Asked::Sure {
                answer,
                confidence,
                by,
            } => Ok(Fell::Sure {
                answer,
                confidence,
                by,
            }),
            Asked::Unsure { answer, confidence } => {
                let mut suggestion =
                    serde_json::to_value(&answer).map_err(|e| StageError::new(format!("suggestion: {e}")))?;
                suggestion["confidence"] = serde_json::json!(confidence);
                Ok(Fell::Ask {
                    reason: "unsure",
                    suggestion: Some(suggestion),
                })
            }
            Asked::Refused => ask("refused"),
            Asked::Invalid(_) => ask("invalid"),
            Asked::Failed(crate::llm::CallError::Transient(err)) => {
                let until = item.now + PAUSE;
                *self
                    .paused_until
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(until);
                tracing::warn!(task = self.task, error = %err, %until, "Claude API not answering; calls paused");
                Err(StageError::transient(format!("Claude API: {err}")))
            }
            Asked::Failed(err) => {
                tracing::error!(task = self.task, %err, "Claude API call failed; the question goes to a person");
                ask(match err {
                    crate::llm::CallError::Unavailable(_) => "llm_unavailable",
                    _ => "llm_error",
                })
            }
        }
    }
}
