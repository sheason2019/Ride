//! What agents run on, as last pushed: the provider table. It is replaced whole
//! when the workspace says its `config.json` changed; a turn in flight keeps
//! what it started on. System prompts are not assembled here: the loop asks the
//! instructions module for one when it starts a run or a compaction.

use crate::config::{Providers, effort_from_name, effort_name};
use crate::ride::std_provider::types::Effort;
use crate::store::StoreError;
use std::sync::{Arc, RwLock};

pub struct Settings {
    providers: RwLock<Arc<Providers>>,
}

impl Settings {
    pub fn new(providers: Providers) -> Self {
        Self {
            providers: RwLock::new(Arc::new(providers)),
        }
    }

    pub fn reload(&self, providers: Providers) {
        *self.providers.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(providers);
    }

    pub fn providers(&self) -> Arc<Providers> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Refuses a model the table does not have.
    pub fn check_model(&self, model: Option<&str>) -> Result<(), StoreError> {
        match model {
            Some(model) if self.providers().resolve(model).is_none() => {
                Err(StoreError::UnknownModel {
                    model: model.to_string(),
                })
            }
            _ => Ok(()),
        }
    }

    /// The effort `effort` names, if the model `model` declares it. None is
    /// the model's own default and always allowed.
    pub fn check_effort(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<Option<Effort>, StoreError> {
        let Some(effort) = effort else {
            return Ok(None);
        };
        let effort = effort_from_name(effort).ok_or_else(|| StoreError::Usage {
            usage: format!("unknown effort `{effort}`; use low, medium, high, xhigh, or max"),
        })?;
        let providers = self.providers();
        let accepted = model
            .and_then(|name| providers.resolve(name))
            .map(|resolved| resolved.efforts)
            .unwrap_or_default();
        if accepted.is_empty() {
            return Err(StoreError::Usage {
                usage: format!(
                    "model `{}` has no thinking effort to set",
                    model.unwrap_or("none")
                ),
            });
        }
        if !accepted.contains(&effort) {
            let accepted = accepted
                .iter()
                .map(|effort| effort_name(*effort))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(StoreError::Usage {
                usage: format!(
                    "model `{}` accepts effort {accepted}, not `{}`",
                    model.unwrap_or("none"),
                    effort_name(effort)
                ),
            });
        }
        Ok(Some(effort))
    }
}
