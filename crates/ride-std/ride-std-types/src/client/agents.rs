//! The agents and chat surface: creating, deleting, and listing the agents a
//! daemon holds, and the messages, interrupts, and take-backs that move a
//! conversation.
//!
//! Every call goes to `ride-std::client::{agents,chat}` inside
//! `ride_std.wasm`; what is here is only the typed hand-off.

use std::path::PathBuf;

use super::{KernelClient, MessageDraft};
use crate::std_bindings::{
    AgentsAction, AgentsContext, AgentsOutput, ChatAction, ChatContext, ChatOutput, ChatSend,
    CreateAgentRequest, EffortAssignment, ModelAssignment, SlashAction, SlashContext,
    SlashInvocation, StartAgentRequest,
};
use crate::view::AgentView;
use ride_kernel::BusError;

impl KernelClient {
    pub async fn start_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        text: &str,
        media: &[PathBuf],
    ) -> Result<AgentView, BusError> {
        let mut urls = Vec::with_capacity(media.len());
        for file in media {
            let named = file.to_string_lossy();
            if named.starts_with("asset:")
                || named.starts_with("http://")
                || named.starts_with("https://")
            {
                urls.push(named.into_owned());
            } else {
                // The agent does not exist yet, so there is no id to upload
                // media under: `Start` uploads it as part of the one atomic
                // client-side action.
                urls.push(named.into_owned());
            }
        }
        match self
            .agents(AgentsAction::Start(StartAgentRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
                draft: MessageDraft {
                    text: text.to_string(),
                    media: urls,
                },
            }))
            .await?
            .output
        {
            Some(AgentsOutput::Agent(agent)) => Ok(agent),
            _ => Err(BusError::internal("client.start_agent returned no agent")),
        }
    }

    pub async fn create_agent(
        &self,
        name: &str,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> Result<AgentView, BusError> {
        match self
            .agents(AgentsAction::Create(CreateAgentRequest {
                name: name.to_string(),
                model: model.map(str::to_string),
                effort: effort.map(str::to_string),
            }))
            .await?
            .output
        {
            Some(AgentsOutput::Agent(agent)) => Ok(agent),
            _ => Err(BusError::internal("client.create_agent returned no agent")),
        }
    }

    pub(crate) async fn agents(&self, action: AgentsAction) -> Result<AgentsContext, BusError> {
        self.inner
            .bus
            .slice_call(
                ride_std_core::channels::CLIENT_AGENTS,
                &AgentsContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )
            .await
    }

    pub async fn get_agent(&self, id: &str) -> Result<AgentView, BusError> {
        match self.agents(AgentsAction::Get(id.to_string())).await?.output {
            Some(AgentsOutput::Agent(agent)) => Ok(agent),
            _ => Err(BusError::internal("client.get_agent returned no agent")),
        }
    }

    pub async fn delete_agent(&self, id: &str) -> Result<Vec<String>, BusError> {
        match self
            .agents(AgentsAction::Delete(id.to_string()))
            .await?
            .output
        {
            Some(AgentsOutput::Deleted(ids)) => Ok(ids),
            _ => Ok(Vec::new()),
        }
    }

    pub async fn agent_self(&self, id: &str) -> Result<String, BusError> {
        match self
            .agents(AgentsAction::SelfState(id.to_string()))
            .await?
            .output
        {
            Some(AgentsOutput::SelfState(state)) => {
                serde_json::to_string(&state).map_err(|err| BusError::internal(err.to_string()))
            }
            _ => Err(BusError::internal("client.agent_self returned no state")),
        }
    }

    pub(crate) async fn chat(&self, action: ChatAction) -> Result<ChatContext, BusError> {
        self.inner
            .bus
            .slice_call(
                ride_std_core::channels::CLIENT_CHAT,
                &ChatContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )
            .await
    }

    pub async fn send_chat(
        &self,
        agent_id: &str,
        text: &str,
        media: &[PathBuf],
    ) -> Result<(), BusError> {
        let mut urls = Vec::with_capacity(media.len());
        for file in media {
            let named = file.to_string_lossy();
            if named.starts_with("asset:")
                || named.starts_with("http://")
                || named.starts_with("https://")
            {
                urls.push(named.into_owned());
            } else {
                urls.push(self.upload_media(agent_id, file).await?);
            }
        }
        let draft = MessageDraft {
            text: text.to_string(),
            media: urls,
        };
        self.chat(ChatAction::Send(ChatSend {
            agent_id: agent_id.to_string(),
            draft: draft.clone(),
        }))
        .await?;
        // The send returns once the write rests in this client's copy: the
        // optimistic entry rides the stream back, so wait for it to reach the
        // replica a screen reads rather than returning before it lands.
        let mut history = self.history();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let landed = history.borrow().as_ref().is_some_and(|replica| {
                replica.agent_id() == Some(agent_id)
                    && replica.inbox().iter().any(|entry| entry.text == draft.text)
            });
            if landed || tokio::time::Instant::now() >= deadline {
                break;
            }
            let _ =
                tokio::time::timeout(std::time::Duration::from_millis(50), history.changed()).await;
        }
        Ok(())
    }

    pub async fn run_slash(&self, agent_id: &str, line: &str) -> Result<(), BusError> {
        self.slash(SlashAction::Run(SlashInvocation {
            agent_id: agent_id.to_string(),
            line: line.to_string(),
        }))
        .await
        .map(drop)
    }

    pub(crate) async fn slash(&self, action: SlashAction) -> Result<SlashContext, BusError> {
        self.inner
            .bus
            .slice_call(
                ride_std_core::channels::CLIENT_SLASH,
                &SlashContext {
                    state: Vec::new(),
                    action,
                    output: None,
                },
            )
            .await
    }

    pub async fn interrupt(&self, agent_id: &str) -> Result<(), BusError> {
        self.chat(ChatAction::Interrupt(agent_id.to_string()))
            .await
            .map(drop)
    }

    pub async fn compact(&self, agent_id: &str) -> Result<(), BusError> {
        self.chat(ChatAction::Compact(agent_id.to_string()))
            .await
            .map(drop)
    }

    pub async fn withdraw(&self, agent_id: &str) -> Result<Option<MessageDraft>, BusError> {
        match self
            .chat(ChatAction::Withdraw(agent_id.to_string()))
            .await?
            .output
        {
            Some(ChatOutput::Withdrawn(draft)) => Ok(draft),
            _ => Ok(None),
        }
    }

    pub async fn set_model(&self, agent_id: &str, model: &str) -> Result<(), BusError> {
        self.agents(AgentsAction::SetModel(ModelAssignment {
            agent_id: agent_id.to_string(),
            model: model.to_string(),
        }))
        .await
        .map(drop)
    }

    pub async fn set_effort(&self, agent_id: &str, effort: Option<&str>) -> Result<(), BusError> {
        self.agents(AgentsAction::SetEffort(EffortAssignment {
            agent_id: agent_id.to_string(),
            effort: effort.map(str::to_string),
        }))
        .await
        .map(drop)
    }
}
