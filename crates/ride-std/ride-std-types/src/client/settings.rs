//! The settings surface: the config a daemon serves, the models it knows, and
//! the import/export an operator moves between machines.
//!
//! A settings call and an agent export both go through the same typed
//! `settings` / `agents` slices; what is here is the hand-off and the error
//! shape each answer is read as.

use super::{KernelClient, ModelView, ReloadOutcome};
use crate::std_bindings::{
    AgentsAction, AgentsContext, AgentsOutput, BundleExportRequest, SettingsAction,
    SettingsContext, SettingsOutput,
};
use ride_kernel::BusError;

impl KernelClient {
    pub(crate) async fn settings(
        &self,
        action: SettingsAction,
    ) -> Result<SettingsContext, BusError> {
        self.inner
            .bus
            .slice_call(
                ride_std_core::channels::CLIENT_SETTINGS,
                &SettingsContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )
            .await
    }

    pub async fn get_config(&self) -> Result<String, BusError> {
        match self.settings(SettingsAction::GetConfig).await?.output {
            Some(SettingsOutput::Text(text)) => Ok(text),
            _ => Err(BusError::internal("client.get_config returned no config")),
        }
    }

    pub async fn save_config(&self, patch_json: &str) -> Result<Vec<ModelView>, BusError> {
        match self
            .settings(SettingsAction::SaveConfig(patch_json.to_string()))
            .await?
            .output
        {
            Some(SettingsOutput::Models(models)) => Ok(models),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn export_settings(&self) -> Result<String, BusError> {
        match self.settings(SettingsAction::ExportAll).await?.output {
            Some(SettingsOutput::Text(text)) => Ok(text),
            _ => Err(BusError::internal(
                "client.export_settings returned no settings",
            )),
        }
    }

    pub async fn import_settings(&self, raw_json: &str) -> Result<Vec<ModelView>, BusError> {
        match self
            .settings(SettingsAction::ImportAll(raw_json.to_string()))
            .await?
            .output
        {
            Some(SettingsOutput::Models(models)) => Ok(models),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn reload_config(&self) -> Result<ReloadOutcome, BusError> {
        match self.settings(SettingsAction::ReloadConfig).await?.output {
            Some(SettingsOutput::Reloaded(outcome)) => Ok(ReloadOutcome {
                models: outcome.models,
                summary: outcome.summary,
            }),
            _ => Err(BusError::internal(
                "client.reload_config returned no outcome",
            )),
        }
    }

    /// Exports agent `id`'s bundle: the slice writes it to a host path this
    /// client chose, and the bytes are read back here after the slice returns.
    pub async fn export_agent(&self, id: &str) -> Result<Vec<u8>, BusError> {
        let request = AgentsContext {
            state: Vec::new(),
            action: AgentsAction::ExportBundle(BundleExportRequest {
                agent_id: id.to_string(),
                dest_path: "in-memory".into(),
            }),
            output: None,
        };
        let (context, bytes) = self
            .inner
            .bus
            .slice_call_with_bytes::<_, AgentsContext>(
                ride_std_core::channels::CLIENT_AGENTS,
                &request,
                None,
            )
            .await?;
        match context.output {
            Some(AgentsOutput::Exported(_)) => {
                bytes.ok_or_else(|| BusError::internal("client.export_agent returned no bytes"))
            }
            _ => Err(BusError::internal("client.export_agent returned no bundle")),
        }
    }

    /// Imports a bundle: the bytes ride the chain's `bytes` value and the typed
    /// summary comes back over the wire. No host temp file is involved.
    pub async fn import_bundle(&self, bytes: Vec<u8>) -> Result<String, BusError> {
        let request = AgentsContext {
            state: Vec::new(),
            action: AgentsAction::ImportBundle("in-memory".into()),
            output: None,
        };
        let (context, _) = self
            .inner
            .bus
            .slice_call_with_bytes::<_, AgentsContext>(
                ride_std_core::channels::CLIENT_AGENTS,
                &request,
                Some(bytes),
            )
            .await?;
        match context.output {
            Some(AgentsOutput::Imported(summary)) => {
                serde_json::to_string(&summary).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal(
                "client.import_bundle returned no summary",
            )),
        }
    }
}
