use crate::relay::AgentRelay;
use rmcp::{
    ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::Deserialize;

#[derive(Clone)]
pub struct SolarMcp {
    agent: AgentRelay,
    tool_router: ToolRouter<Self>,
}

impl SolarMcp {
    pub fn new(agent: AgentRelay) -> Self {
        Self {
            agent,
            tool_router: Self::tool_router(),
        }
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SendMessage {
    pub host_id: String,
    pub orbit_id: String,
    pub text: String,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadThread {
    pub host_id: String,
    pub orbit_id: String,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListApprovals {
    pub orbit_id: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResolveApproval {
    pub host_id: String,
    pub orbit_id: String,
    pub approval_id: String,
    pub allow: bool,
    pub reason: String,
}

#[tool_router]
impl SolarMcp {
    #[tool(description = "List Orbits this MCP agent is allowed to use")]
    async fn list_orbits(&self) -> String {
        match self.agent.list_orbits().await {
            Ok(orbits) => serde_json::json!({ "orbits": orbits }).to_string(),
            Err(error) => error.to_string(),
        }
    }

    #[tool(description = "Send a message to an allowed Orbit in this agent's own thread")]
    async fn send_message(&self, Parameters(input): Parameters<SendMessage>) -> String {
        match self
            .agent
            .send_message(
                &input.host_id,
                &input.orbit_id,
                &input.text,
                input.conversation_id,
            )
            .await
        {
            Ok(reply) => reply.to_string(),
            Err(error) => error.to_string(),
        }
    }

    #[tool(description = "Read replies in this agent's own Orbit thread")]
    async fn read_thread(&self, Parameters(input): Parameters<ReadThread>) -> String {
        match self
            .agent
            .read_thread(&input.host_id, &input.orbit_id, input.conversation_id)
            .await
        {
            Ok(reply) => reply.to_string(),
            Err(error) => error.to_string(),
        }
    }

    #[tool(
        description = "List pending approvals, including stand-in eligibility and time remaining"
    )]
    async fn list_pending_approvals(&self, Parameters(input): Parameters<ListApprovals>) -> String {
        match self.agent.list_approvals(input.orbit_id).await {
            Ok(reply) => reply.to_string(),
            Err(error) => error.to_string(),
        }
    }

    #[tool(description = "Approve or deny an eligible stand-in approval. A reason is required.")]
    async fn resolve_approval(&self, Parameters(input): Parameters<ResolveApproval>) -> String {
        match self
            .agent
            .resolve_approval(
                &input.host_id,
                &input.orbit_id,
                &input.approval_id,
                input.allow,
                &input.reason,
            )
            .await
        {
            Ok(reply) => reply.to_string(),
            Err(error) => error.to_string(),
        }
    }
}

#[tool_handler]
impl ServerHandler for SolarMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(
            "Solar Relay MCP agent. Pairing must be approved in Solar. Secrets, pairing, permissions, terminals, and tunnels are blocked.",
        )
    }
}

impl SolarMcp {
    pub fn router(&self) -> &ToolRouter<Self> {
        &self.tool_router
    }
}
