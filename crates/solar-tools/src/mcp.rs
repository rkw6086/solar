use crate::shell::ProcessGroup;
use crate::{
    ToolContext, ToolDefinition, ToolImage, ToolOutput, http_url, managed_environment,
    managed_subdirectory,
};
use base64::Engine;
use futures::{StreamExt, future::BoxFuture};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::time::Duration;
#[cfg(unix)]
use tokio::io::AsyncReadExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

const MODERN_PROTOCOL: &str = "2026-07-28";
const LEGACY_PROTOCOL: &str = "2025-11-25";
const MAX_MESSAGE: usize = 2_097_152;
const SETUP_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
const TOOL_REQUEST_TIMEOUT: Duration = Duration::from_secs(600);

pub type McpAuthorization =
    Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

async fn authorize_http(
    request: reqwest::RequestBuilder,
    authorization: &Option<McpAuthorization>,
    bearer: &mut Option<String>,
) -> Result<reqwest::RequestBuilder, String> {
    let Some(resolve) = authorization else {
        return Ok(request);
    };
    let token = resolve().await?;
    let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "The MCP browser sign-in returned an invalid access token.")?;
    header.set_sensitive(true);
    *bearer = Some(token);
    Ok(request.header(reqwest::header::AUTHORIZATION, header))
}

fn request_timeout(method: &str) -> Duration {
    if method == "tools/call" {
        TOOL_REQUEST_TIMEOUT
    } else {
        SETUP_REQUEST_TIMEOUT
    }
}

fn request_timeout_error(method: &str, timeout: Duration) -> String {
    if method == "tools/call" {
        format!(
            "MCP tool call timed out after {}s. Its outcome is unconfirmed; check the service before retrying an action.",
            timeout.as_secs()
        )
    } else {
        format!(
            "MCP connection or discovery timed out after {}s. Check that the server is running and reachable.",
            timeout.as_secs()
        )
    }
}

/// Desktop integrations launched by Finder need the same PATH, KUBECONFIG
/// and authentication helper environment as command line clients.
#[cfg(target_os = "macos")]
pub async fn account_command_environment() -> Result<BTreeMap<OsString, OsString>, String> {
    let home = std::env::home_dir().ok_or("The account home directory is unavailable")?;
    user_environment(&ToolContext {
        local_access: crate::LocalAccess::UserAccount,
        sprite_id: String::new(),
        data_directory: home.clone(),
        workspace: home,
        allowed_roots: vec![],
        mounts: vec![],
        denied_roots: vec![],
        allow_host_execution: true,
        screen_share_allowed: false,
        cancellation: Default::default(),
        progress: None,
    })
    .await
}

/// Resolve the same exported environment used by an interactive login shell.
/// Captured values stay in memory and never enter log messages or launch files.
#[cfg(unix)]
async fn user_environment(context: &ToolContext) -> Result<BTreeMap<OsString, OsString>, String> {
    let session = crate::shell_session::ShellSession::resolve_for_context(None, context)?;
    user_environment_with_session(context, &session).await
}

#[cfg(not(unix))]
async fn user_environment(_context: &ToolContext) -> Result<BTreeMap<OsString, OsString>, String> {
    Ok(std::env::vars_os().collect())
}

#[cfg(unix)]
async fn user_environment_with_session(
    context: &ToolContext,
    session: &crate::shell_session::ShellSession,
) -> Result<BTreeMap<OsString, OsString>, String> {
    const MAX_ENVIRONMENT: usize = 4 * 1024 * 1024;
    let id = uuid::Uuid::new_v4();
    let marker = format!("\0SOLAR_MCP_ENV_{id}\0");
    let end_marker = format!("\0SOLAR_MCP_ENV_END_{id}\0");
    // awk's ENVIRON is available on both macOS and Linux. NUL separators
    // preserve newlines and equals signs in exported values. Shell startup
    // banners are discarded before the unique marker.
    let script = format!(
        "command /usr/bin/printf '\\000%s\\000' '{}'\ncommand /usr/bin/awk 'BEGIN {{ for (key in ENVIRON) printf \"%s=%s%c\", key, ENVIRON[key], 0 }}'\ncommand /usr/bin/printf '\\000%s\\000' '{}'",
        marker.trim_matches('\0'),
        end_marker.trim_matches('\0'),
    );
    let descriptors = session.capture_descriptors();
    let arguments = session.captured_arguments(&script, &context.workspace, descriptors)?;
    let mut command = crate::shell_scope::captured_shell_command(
        session.executable(),
        &arguments,
        context,
        descriptors,
    )?;
    session.apply_environment(&mut command);
    command
        .current_dir(&context.workspace)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .process_group(0);
    let mut child = command
        .spawn()
        .map_err(|_| "Could not load the account shell environment".to_string())?;
    let mut group = ProcessGroup(child.id());
    let mut stdout = child
        .stdout
        .take()
        .ok_or("Account shell output unavailable")?;
    let result = tokio::select! {
        biased;
        _ = context.cancellation.cancelled() => Err("MCP startup cancelled".to_string()),
        result = tokio::time::timeout(Duration::from_secs(15), async {
            let mut bytes = Vec::new();
            let mut buffer = [0; 8192];
            loop {
                let count = stdout.read(&mut buffer).await
                    .map_err(|_| "Could not read the account shell environment".to_string())?;
                if count == 0 {
                    return Err("The account shell did not provide its environment".into());
                }
                bytes.extend_from_slice(&buffer[..count]);
                if bytes.len() > MAX_ENVIRONMENT {
                    return Err("Account shell environment exceeds the 4 MiB limit".into());
                }
                if let Some(end) = bytes.windows(end_marker.len()).position(|part| part == end_marker.as_bytes()) {
                    // Background profile helpers may retain the pipe. A complete
                    // snapshot is sufficient; do not wait for EOF or exit traps.
                    return parse_user_environment(&bytes[..end], marker.as_bytes());
                }
            }
        }) => result.unwrap_or_else(|_| Err("Loading the account shell environment timed out".into())),
    };
    group.terminate();
    let _ = child.wait().await;
    result
}

#[cfg(unix)]
fn parse_user_environment(
    bytes: &[u8],
    marker: &[u8],
) -> Result<BTreeMap<OsString, OsString>, String> {
    use std::os::unix::ffi::OsStringExt;
    let start = bytes
        .windows(marker.len())
        .position(|part| part == marker)
        .ok_or("The account shell did not provide its environment")?
        + marker.len();
    let mut environment = BTreeMap::new();
    for entry in bytes[start..]
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
    {
        let Some(split) = entry.iter().position(|byte| *byte == b'=') else {
            return Err("The account shell returned an invalid environment entry".into());
        };
        if split == 0 {
            return Err("The account shell returned an invalid environment name".into());
        }
        environment.insert(
            OsString::from_vec(entry[..split].to_vec()),
            OsString::from_vec(entry[split + 1..].to_vec()),
        );
    }
    if !environment.contains_key(std::ffi::OsStr::new("HOME"))
        || !environment.contains_key(std::ffi::OsStr::new("PATH"))
    {
        return Err("The account shell did not provide HOME and PATH".into());
    }
    Ok(environment)
}

fn subprocess_path(
    command: &Path,
    configured: Option<&str>,
    inherited: OsString,
) -> Result<OsString, String> {
    let base = configured.map(OsString::from).unwrap_or(inherited);
    if !command.is_absolute() {
        return Ok(base);
    }
    let Some(directory) = command.parent() else {
        return Ok(base);
    };
    let node = directory.join(if cfg!(windows) { "node.exe" } else { "node" });
    if !executable_file(&node) {
        return Ok(base);
    }
    let paths = std::iter::once(directory.to_owned())
        .chain(std::env::split_paths(&base).filter(|path| path != directory));
    std::env::join_paths(paths)
        .map_err(|_| "The configured MCP executable directory cannot be represented in PATH".into())
}

fn configure_user_environment(
    builder: &mut tokio::process::Command,
    command: &Path,
    context: &ToolContext,
    configured: &BTreeMap<String, String>,
    environment: BTreeMap<OsString, OsString>,
) -> Result<(), String> {
    let path = subprocess_path(
        command,
        configured.get("PATH").map(String::as_str),
        environment
            .get(std::ffi::OsStr::new("PATH"))
            .cloned()
            .unwrap_or_default(),
    )?;
    builder
        .env_clear()
        .envs(environment)
        .env("SOLAR_WORKSPACE", &context.workspace)
        // Explicit MCP configuration overrides shell startup.
        .envs(configured)
        .env("PATH", path);
    Ok(())
}

fn executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // Test current-account execute permission; do not mutate any file mode.
        unsafe { libc::access(path.as_ptr(), libc::X_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn workspace_arguments(arguments: &[String], workspace: &Path) -> Result<Vec<OsString>, String> {
    let workspace = workspace
        .to_str()
        .ok_or("MCP workspace arguments require a UTF-8 workspace path")?;
    Ok(arguments
        .iter()
        .map(|value| {
            OsString::from(
                value
                    .replace("{workspace}", workspace)
                    .replace("${SOLAR_WORKSPACE}", workspace),
            )
        })
        .collect())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpConfig {
    pub id: String,
    pub name: String,
    pub transport: McpTransport,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(default)]
        headers: BTreeMap<String, String>,
    },
}

impl std::fmt::Debug for McpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConfig")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("transport", &"<configuration redacted>")
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInfo {
    pub id: String,
    pub name: String,
    pub connected: bool,
    pub tools: usize,
}

struct ScopedClient {
    fingerprint: String,
    generation: u64,
    client: Arc<Mutex<McpClient>>,
    connected: Arc<AtomicBool>,
    source: Arc<Mutex<McpClient>>,
}

#[derive(Clone)]
struct DiscoveryClient {
    client: Arc<Mutex<McpClient>>,
    config: Arc<McpConfig>,
    definitions: Arc<Vec<ToolDefinition>>,
    connected: Arc<AtomicBool>,
}

impl DiscoveryClient {
    fn new(client: McpClient) -> Self {
        Self {
            config: Arc::new(client.config.clone()),
            definitions: Arc::new(client.definitions()),
            connected: client.connected.clone(),
            client: Arc::new(Mutex::new(client)),
        }
    }
}

pub struct McpManager {
    http: reqwest::Client,
    directory: PathBuf,
    clients: Mutex<HashMap<String, DiscoveryClient>>,
    scoped: Mutex<HashMap<(String, String), ScopedClient>>,
    generation: Arc<AtomicU64>,
}

impl McpManager {
    pub async fn shutdown(&self) {
        self.close_scoped().await;
        let clients = self.client_list().await;
        self.clients.lock().await.clear();
        for client in clients {
            client.client.lock().await.close().await;
        }
    }

    #[cfg(test)]
    pub fn new(http: reqwest::Client, directory: PathBuf) -> Self {
        Self::with_generation(http, directory, Arc::new(AtomicU64::new(0)))
    }

    pub fn with_generation(
        http: reqwest::Client,
        directory: PathBuf,
        generation: Arc<AtomicU64>,
    ) -> Self {
        Self {
            http,
            directory,
            clients: Mutex::new(HashMap::new()),
            scoped: Mutex::new(HashMap::new()),
            generation,
        }
    }

    pub async fn close_scoped(&self) {
        let stale: Vec<_> = self
            .scoped
            .lock()
            .await
            .drain()
            .map(|(_, value)| value.client)
            .collect();
        for client in stale {
            client.lock().await.close().await;
        }
    }

    pub async fn invalidate_before(&self, generation: u64) {
        let stale = {
            let mut clients = self.scoped.lock().await;
            let keys: Vec<_> = clients
                .iter()
                .filter(|(_, value)| value.generation < generation)
                .map(|(key, _)| key.clone())
                .collect();
            keys.into_iter()
                .filter_map(|key| clients.remove(&key).map(|value| value.client))
                .collect::<Vec<_>>()
        };
        for client in stale {
            client.lock().await.close().await;
        }
    }

    async fn disconnect_scoped(&self, server_id: &str) {
        let stale = {
            let mut clients = self.scoped.lock().await;
            let keys: Vec<_> = clients
                .keys()
                .filter(|(_, id)| id == server_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| clients.remove(&key).map(|value| value.client))
                .collect::<Vec<_>>()
        };
        for client in stale {
            client.lock().await.close().await;
        }
    }

    async fn disconnect_orbit(&self, sprite_id: &str) {
        let stale = {
            let mut clients = self.scoped.lock().await;
            let keys: Vec<_> = clients
                .keys()
                .filter(|(id, _)| id == sprite_id)
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| clients.remove(&key).map(|value| value.client))
                .collect::<Vec<_>>()
        };
        for client in stale {
            client.lock().await.close().await;
        }
    }

    pub async fn connect(
        &self,
        config: McpConfig,
        allow_host_execution: bool,
    ) -> Result<Vec<ToolDefinition>, String> {
        self.connect_with_authorization(
            config,
            allow_host_execution,
            None,
            crate::LocalAccess::UserAccount,
        )
        .await
    }

    pub async fn connect_container(
        &self,
        config: McpConfig,
    ) -> Result<Vec<ToolDefinition>, String> {
        self.connect_with_authorization(config, true, None, crate::LocalAccess::Container)
            .await
    }

    pub async fn connect_authorized(
        &self,
        config: McpConfig,
        authorization: McpAuthorization,
    ) -> Result<Vec<ToolDefinition>, String> {
        if !matches!(&config.transport, McpTransport::Http { .. }) {
            return Err("Browser authorization is only available for HTTP MCP.".into());
        }
        self.connect_with_authorization(
            config,
            false,
            Some(authorization),
            crate::LocalAccess::UserAccount,
        )
        .await
    }

    async fn connect_with_authorization(
        &self,
        config: McpConfig,
        allow_host_execution: bool,
        authorization: Option<McpAuthorization>,
        discovery_access: crate::LocalAccess,
    ) -> Result<Vec<ToolDefinition>, String> {
        if config.id.is_empty()
            || config.id.len() > 48
            || !config
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("MCP id must contain 1–48 letters, digits, underscores or hyphens".into());
        }
        if self
            .clients
            .lock()
            .await
            .keys()
            .any(|id| id != &config.id && id.replace('-', "_") == config.id.replace('-', "_"))
        {
            return Err("This MCP id collides with an existing server's tool namespace".into());
        }
        // Discovery has its own working directory and uses the configured
        // host policy. Its connection is never reused for Sprite tool calls.
        let mut client = McpClient::connect_with_authorization(
            config.clone(),
            self.http.clone(),
            allow_host_execution,
            &self.directory,
            None,
            authorization,
            discovery_access,
        )
        .await?;
        client
            .load_tools()
            .await
            .map_err(|error| client.redact_credentials(error))?;
        let definitions = client.definitions();
        let previous = self
            .clients
            .lock()
            .await
            .insert(config.id.clone(), DiscoveryClient::new(client));
        self.disconnect_scoped(&config.id).await;
        if let Some(previous) = previous {
            previous.client.lock().await.close().await;
        }
        Ok(definitions)
    }

    pub async fn disconnect(&self, id: &str) -> Result<(), String> {
        let client = self.clients.lock().await.remove(id);
        self.disconnect_scoped(id).await;
        if let Some(client) = client {
            client.client.lock().await.close().await;
        }
        Ok(())
    }

    async fn client_list(&self) -> Vec<DiscoveryClient> {
        self.clients.lock().await.values().cloned().collect()
    }

    async fn source_is_current(&self, source: &DiscoveryClient) -> bool {
        self.clients
            .lock()
            .await
            .get(&source.config.id)
            .is_some_and(|current| Arc::ptr_eq(&current.client, &source.client))
    }

    pub async fn definitions(&self) -> Vec<ToolDefinition> {
        let mut result = Vec::new();
        for client in self.client_list().await {
            if client.connected.load(Ordering::SeqCst) {
                result.extend(client.definitions.iter().cloned());
            }
        }
        result
    }

    pub async fn servers(&self) -> Vec<McpServerInfo> {
        let mut result = Vec::new();
        for client in self.client_list().await {
            result.push(McpServerInfo {
                id: client.config.id.clone(),
                name: client.config.name.clone(),
                connected: client.connected.load(Ordering::SeqCst),
                tools: client.definitions.len(),
            });
        }
        result.sort_by(|a, b| a.name.cmp(&b.name));
        result
    }

    async fn scoped_client(
        &self,
        source: &DiscoveryClient,
        context: &ToolContext,
    ) -> Result<Arc<Mutex<McpClient>>, String> {
        let config = source.config.as_ref().clone();
        let fingerprint = match crate::shell_scope::fingerprint(context) {
            Ok(value) => value,
            Err(error) => {
                self.disconnect_orbit(&context.sprite_id).await;
                return Err(error);
            }
        };
        let generation = self.generation.load(Ordering::SeqCst);
        let key = (context.sprite_id.clone(), config.id.clone());
        let mut clients = self.scoped.lock().await;
        if clients.get(&key).is_some_and(|value| {
            value.fingerprint != fingerprint
                || value.generation != generation
                || !Arc::ptr_eq(&value.source, &source.client)
        }) {
            if let Some(old) = clients.remove(&key) {
                old.client.lock().await.close().await;
            }
        }
        if let Some(existing) = clients.get(&key)
            && existing.connected.load(Ordering::SeqCst)
        {
            return Ok(existing.client.clone());
        }
        clients.remove(&key);
        let mut client = tokio::select! {
            _ = context.cancellation.cancelled() => return Err("MCP tool cancelled".into()),
            client = McpClient::connect_with_authorization(config, self.http.clone(), true, &self.directory, Some(context), None, context.local_access) => client?,
        };
        tokio::select! {
            _ = context.cancellation.cancelled() => { client.close().await; return Err("MCP tool cancelled".into()); },
            result = client.load_tools() => result.map_err(|error| client.redact_credentials(error))?,
        }
        if !self.source_is_current(source).await {
            client.close().await;
            return Err(
                "MCP connection changed while this session was starting; retry the tool".into(),
            );
        }
        client.generation = Some(generation);
        let connected = client.connected.clone();
        let client = Arc::new(Mutex::new(client));
        clients.insert(
            key,
            ScopedClient {
                fingerprint,
                generation,
                client: client.clone(),
                connected,
                source: source.client.clone(),
            },
        );
        Ok(client)
    }

    pub async fn call(
        &self,
        alias: &str,
        args: Value,
        context: &ToolContext,
    ) -> Result<ToolOutput, String> {
        for discovery in self.client_list().await {
            if !discovery.definitions.iter().any(|tool| tool.name == alias) {
                continue;
            }
            if !discovery.connected.load(Ordering::SeqCst) {
                return Err("MCP server disconnected; reconnect it in settings".into());
            }
            let local = matches!(discovery.config.transport, McpTransport::Stdio { .. });
            let selected = if local {
                if !context.allow_host_execution {
                    self.disconnect_orbit(&context.sprite_id).await;
                    return Err(
                        "Local MCP executables require an explicit host-execution grant".into(),
                    );
                }
                self.scoped_client(&discovery, context).await?
            } else {
                // HTTP services execute remotely. The local workspace sandbox
                // cannot constrain their filesystem or their account's rights.
                discovery.client.clone()
            };
            let mut client = tokio::select! {
                _ = context.cancellation.cancelled() => return Err("MCP tool cancelled".into()),
                client = selected.lock() => client,
            };
            if !client.connected.load(Ordering::SeqCst) {
                return Err("MCP server disconnected; reconnect it in settings".into());
            }
            if !self.source_is_current(&discovery).await {
                return Err(
                    "MCP connection changed; retry the tool using its current configuration".into(),
                );
            }
            if local && client.generation != Some(self.generation.load(Ordering::SeqCst)) {
                client.close().await;
                return Err(
                    "Workspace access changed while the MCP session was starting; retry the tool"
                        .into(),
                );
            }
            let tool = client
                .tools
                .get(alias)
                .cloned()
                .ok_or("This tool is not available in the Sprite's scoped MCP session")?;
            let call = client.rpc(
                "tools/call",
                json!({"name":tool.name,"arguments":args}),
                Some(&tool.schema),
            );
            let result = tokio::select! {
                result = call => result,
                _ = context.cancellation.cancelled() => {
                    client.close().await;
                    return Err("MCP tool cancelled".into());
                }
            }
            .map_err(|error| client.redact_credentials(error))?;
            let mut result =
                parse_tool_result(result).map_err(|error| client.redact_credentials(error))?;
            result.content = client.redact_credentials(result.content);
            return Ok(result);
        }
        Err("MCP tool is no longer available; reconnect its server".into())
    }
}

#[derive(Clone)]
struct RemoteTool {
    name: String,
    description: String,
    schema: Value,
}

struct McpClient {
    config: McpConfig,
    transport: Transport,
    protocol: String,
    modern: bool,
    next_id: u64,
    tools: BTreeMap<String, RemoteTool>,
    connected: Arc<AtomicBool>,
    generation: Option<u64>,
}

enum Transport {
    Stdio {
        child: tokio::process::Child,
        input: tokio::process::ChildStdin,
        output: BufReader<tokio::process::ChildStdout>,
        line: Vec<u8>,
        _group: ProcessGroup,
    },
    Http {
        client: reqwest::Client,
        url: url::Url,
        headers: reqwest::header::HeaderMap,
        session: Option<String>,
        authorization: Option<McpAuthorization>,
        bearer: Option<String>,
    },
}

impl McpClient {
    fn redact_credentials(&self, mut message: String) -> String {
        let secrets = match &self.config.transport {
            McpTransport::Stdio { env, .. } => env,
            McpTransport::Http { headers, .. } => headers,
        };
        for value in secrets.values().filter(|value| value.len() >= 6) {
            message = message.replace(value, "<redacted>");
        }
        if let Transport::Http {
            bearer: Some(token),
            ..
        } = &self.transport
            && !token.is_empty()
        {
            message = message.replace(token, "<redacted>");
        }
        message
    }

    async fn connect_with_authorization(
        config: McpConfig,
        http: reqwest::Client,
        allow_host: bool,
        directory: &Path,
        context: Option<&ToolContext>,
        authorization: Option<McpAuthorization>,
        discovery_access: crate::LocalAccess,
    ) -> Result<Self, String> {
        let transport = match &config.transport {
            McpTransport::Stdio { command, args, env } => {
                if !allow_host {
                    return Err(
                        "Starting a local MCP executable requires explicit host-execution approval"
                            .into(),
                    );
                }
                let home = if let Some(context) = context {
                    let root = managed_subdirectory(&context.data_directory, "mcp")?;
                    managed_subdirectory(&root, &config.id)?
                } else {
                    managed_subdirectory(directory, &config.id)?
                };
                let discovery_context = ToolContext {
                    local_access: discovery_access,
                    sprite_id: format!("mcp-discovery-{}", config.id),
                    data_directory: home.clone(),
                    workspace: home.clone(),
                    allowed_roots: vec![],
                    mounts: vec![],
                    denied_roots: vec![],
                    allow_host_execution: true,
                    screen_share_allowed: false,
                    cancellation: Default::default(),
                    progress: None,
                };
                let process_context = context.unwrap_or(&discovery_context);
                let arguments = workspace_arguments(args, &process_context.workspace)?;
                for argument in arguments
                    .iter()
                    .filter(|_| !process_context.local_access.has_user_file_access())
                {
                    let argument = argument.to_string_lossy();
                    let value = argument
                        .split_once('=')
                        .map(|(_, value)| value)
                        .unwrap_or(&argument);
                    let path = Path::new(value);
                    if path.is_absolute()
                        && !crate::shell_scope::process_argument_path_allowed(
                            Path::new(command),
                            path,
                            process_context,
                            std::slice::from_ref(&home),
                        )?
                    {
                        return Err("A local MCP path argument is outside its workspace or approved links. Use {workspace} for the server root, or share the required folder with the Sprite.".into());
                    }
                }
                let mut command_builder = crate::shell_scope::command(
                    Path::new(command),
                    &arguments,
                    process_context,
                    std::slice::from_ref(&home),
                )?;
                if process_context.local_access.uses_user_environment() {
                    configure_user_environment(
                        &mut command_builder,
                        Path::new(command),
                        process_context,
                        env,
                        user_environment(process_context).await?,
                    )?;
                } else {
                    let environment = managed_environment(&home)?;
                    let path = subprocess_path(
                        Path::new(command),
                        env.get("PATH").map(String::as_str),
                        std::env::var_os("PATH").unwrap_or_default(),
                    )?;
                    command_builder
                        .env_clear()
                        .envs(env)
                        .env("PATH", path)
                        .envs(environment)
                        .env("HOME", &process_context.workspace)
                        .env("USERPROFILE", &process_context.workspace)
                        .env("SOLAR_WORKSPACE", &process_context.workspace);
                }
                command_builder
                    .current_dir(&process_context.workspace)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                #[cfg(unix)]
                command_builder.process_group(0);
                let mut child = command_builder
                    .spawn()
                    .map_err(|e| format!("Could not start MCP process: {e}"))?;
                let group = ProcessGroup(child.id());
                let input = child.stdin.take().ok_or("MCP stdin unavailable")?;
                let output = BufReader::new(child.stdout.take().ok_or("MCP stdout unavailable")?);
                Transport::Stdio {
                    child,
                    input,
                    output,
                    line: Vec::new(),
                    _group: group,
                }
            }
            McpTransport::Http { url, headers } => {
                let url = http_url(url)?;
                let mut parsed = reqwest::header::HeaderMap::new();
                for (name, value) in headers {
                    let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| "Invalid MCP HTTP header name")?;
                    if authorization.is_some() && name == reqwest::header::AUTHORIZATION {
                        continue;
                    }
                    let mut value = reqwest::header::HeaderValue::from_str(value)
                        .map_err(|_| "Invalid MCP HTTP header value")?;
                    value.set_sensitive(true);
                    parsed.insert(name, value);
                }
                let client = if authorization.is_some() {
                    if url.scheme() != "https"
                        && !(cfg!(test) && url.host_str() == Some("127.0.0.1"))
                    {
                        return Err("Browser authorization requires an HTTPS MCP server.".into());
                    }
                    reqwest::Client::builder()
                        .redirect(reqwest::redirect::Policy::none())
                        .build()
                        .map_err(|_| "Could not configure the authorized MCP connection.")?
                } else {
                    http
                };
                Transport::Http {
                    client,
                    url,
                    headers: parsed,
                    session: None,
                    authorization,
                    bearer: None,
                }
            }
        };
        let modern = matches!(transport, Transport::Http { .. });
        let mut client = Self {
            config,
            transport,
            protocol: if modern {
                MODERN_PROTOCOL
            } else {
                LEGACY_PROTOCOL
            }
            .into(),
            modern,
            next_id: 0,
            tools: BTreeMap::new(),
            connected: Arc::new(AtomicBool::new(true)),
            generation: None,
        };
        if !modern {
            client.initialize().await?;
        }
        Ok(client)
    }

    async fn initialize(&mut self) -> Result<(), String> {
        let result = self.rpc("initialize", json!({"protocolVersion":LEGACY_PROTOCOL,"capabilities":{},"clientInfo":{"name":"Solar","version":env!("CARGO_PKG_VERSION")}}), None).await?;
        let protocol = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(LEGACY_PROTOCOL);
        if !["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"].contains(&protocol) {
            return Err(format!("Unsupported MCP protocol {protocol}"));
        }
        self.protocol = protocol.into();
        self.notify("notifications/initialized", json!({})).await
    }

    async fn load_tools(&mut self) -> Result<(), String> {
        let mut cursor = None;
        let mut aliases = BTreeMap::new();
        for page in 0..100 {
            let params = cursor
                .as_ref()
                .map(|c| json!({"cursor":c}))
                .unwrap_or(json!({}));
            let result = match self.rpc("tools/list", params, None).await {
                Ok(result) => result,
                Err(error)
                    if self.modern
                        && page == 0
                        && (error.contains("400")
                            || error.contains("initialize")
                            || error.contains("protocol")
                            || error.contains("-32600")) =>
                {
                    self.modern = false;
                    self.protocol = LEGACY_PROTOCOL.into();
                    self.initialize().await?;
                    self.rpc("tools/list", json!({}), None).await?
                }
                Err(error) => return Err(error),
            };
            let tools = result
                .get("tools")
                .and_then(Value::as_array)
                .ok_or("MCP tools/list returned no tools array")?;
            for tool in tools {
                let name = tool
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or("MCP tool is missing its name")?;
                let schema = tool
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or(json!({"type":"object"}));
                if self.modern && parameter_headers(&schema, &json!({})).is_err() {
                    continue;
                }
                let alias = format!(
                    "mcp__{}__{}",
                    self.config.id.replace('-', "_"),
                    safe_name(name)
                );
                if aliases.contains_key(&alias) {
                    return Err("MCP tool names collide after normalization".into());
                }
                aliases.insert(
                    alias,
                    RemoteTool {
                        name: name.into(),
                        description: tool
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .chars()
                            .take(2_000)
                            .collect(),
                        schema,
                    },
                );
                if aliases.len() > 1_000 {
                    return Err("MCP server advertises too many tools".into());
                }
            }
            cursor = result
                .get("nextCursor")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if cursor.is_none() {
                self.tools = aliases;
                return Ok(());
            }
        }
        Err("MCP tool pagination did not terminate".into())
    }

    fn definitions(&self) -> Vec<ToolDefinition> {
        if !self.connected.load(Ordering::SeqCst) {
            return Vec::new();
        }
        self.tools
            .iter()
            .map(|(alias, tool)| ToolDefinition {
                name: alias.clone(),
                description: format!("{} / {}. {}", self.config.name, tool.name, tool.description),
                input_schema: tool.schema.clone(),
            })
            .collect()
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), String> {
        let message = json!({"jsonrpc":"2.0","method":method,"params":params});
        let request = async {
            match &mut self.transport {
                Transport::Stdio { input, .. } => {
                    input
                        .write_all(format!("{message}\n").as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    input.flush().await.map_err(|e| e.to_string())
                }
                Transport::Http {
                    client,
                    url,
                    headers,
                    session,
                    authorization,
                    bearer,
                } => {
                    let request = client
                        .post(url.clone())
                        .timeout(SETUP_REQUEST_TIMEOUT + Duration::from_secs(1))
                        .headers(headers.clone())
                        .header("Accept", "application/json, text/event-stream")
                        .header("MCP-Protocol-Version", &self.protocol)
                        .json(&message);
                    let mut request = authorize_http(request, authorization, bearer).await?;
                    if let Some(session) = session {
                        request = request.header("Mcp-Session-Id", session.as_str());
                    }
                    let response = request.send().await.map_err(|e| e.to_string())?;
                    if !response.status().is_success() {
                        return Err(format!("MCP HTTP {}", response.status()));
                    }
                    Ok(())
                }
            }
        };
        tokio::time::timeout(SETUP_REQUEST_TIMEOUT, request)
            .await
            .map_err(|_| request_timeout_error(method, SETUP_REQUEST_TIMEOUT))?
    }

    async fn rpc(
        &mut self,
        method: &str,
        params: Value,
        schema: Option<&Value>,
    ) -> Result<Value, String> {
        self.rpc_with_timeout(method, params, schema, request_timeout(method))
            .await
    }

    async fn rpc_with_timeout(
        &mut self,
        method: &str,
        mut params: Value,
        schema: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, String> {
        self.next_id += 1;
        let id = self.next_id;
        if self.modern {
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":self.protocol,"io.modelcontextprotocol/clientInfo":{"name":"Solar","version":env!("CARGO_PKG_VERSION")},"io.modelcontextprotocol/clientCapabilities":{}});
        }
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let request = async {
            match &mut self.transport {
                Transport::Stdio {
                    input,
                    output,
                    line,
                    ..
                } => {
                    input
                        .write_all(format!("{message}\n").as_bytes())
                        .await
                        .map_err(|e| e.to_string())?;
                    input.flush().await.map_err(|e| e.to_string())?;
                    loop {
                        read_bounded_line(output, line).await?;
                        let value: Value =
                            serde_json::from_slice(line).map_err(|_| "MCP emitted invalid JSON")?;
                        line.clear();
                        if value.get("id").and_then(Value::as_u64) == Some(id)
                            && value.get("method").is_none()
                        {
                            return response_result(value);
                        }
                        if let Some(server_id) =
                            value.get("id").filter(|_| value.get("method").is_some())
                        {
                            let reply = json!({"jsonrpc":"2.0","id":server_id,"error":{"code":-32601,"message":"Solar has not enabled this server-requested client capability"}});
                            input
                                .write_all(format!("{reply}\n").as_bytes())
                                .await
                                .map_err(|e| e.to_string())?;
                            input.flush().await.map_err(|e| e.to_string())?;
                        }
                    }
                }
                Transport::Http {
                    client,
                    url,
                    headers,
                    session,
                    authorization,
                    bearer,
                } => {
                    let request = client
                        .post(url.clone())
                        // The RPC deadline covers headers and the entire body.
                        // Override the web-fetch client's shorter default.
                        .timeout(timeout + Duration::from_secs(1))
                        .headers(headers.clone())
                        .header("Accept", "application/json, text/event-stream")
                        .header("MCP-Protocol-Version", &self.protocol)
                        .json(&message);
                    let mut request = authorize_http(request, authorization, bearer).await?;
                    if self.modern {
                        request = request.header("Mcp-Method", method);
                        if let Some(name) = params.get("name").and_then(Value::as_str) {
                            request = request.header("Mcp-Name", encode_header(name));
                        }
                        if let Some(schema) = schema {
                            for (name, value) in parameter_headers(schema, &params["arguments"])? {
                                request = request.header(name, value);
                            }
                        }
                    }
                    if let Some(session) = session.as_ref() {
                        request = request.header("Mcp-Session-Id", session);
                    }
                    let response = request.send().await.map_err(|e| e.to_string())?;
                    let status = response.status();
                    if let Some(value) = response
                        .headers()
                        .get("Mcp-Session-Id")
                        .and_then(|v| v.to_str().ok())
                    {
                        *session = Some(value.into());
                    }
                    if !status.is_success() {
                        let (body, _) = crate::bounded_response(response, 8192).await?;
                        let message = serde_json::from_slice::<Value>(&body)
                            .ok()
                            .and_then(|v| {
                                v.get("error")?.get("message")?.as_str().map(str::to_owned)
                            })
                            .unwrap_or_else(|| "Request rejected".into());
                        return Err(format!("MCP HTTP {status}: {message}"));
                    }
                    read_http_reply(response, id).await
                }
            }
        };
        tokio::time::timeout(timeout, request)
            .await
            .map_err(|_| request_timeout_error(method, timeout))?
    }

    async fn close(&mut self) {
        self.connected.store(false, Ordering::SeqCst);
        match &mut self.transport {
            Transport::Stdio { child, _group, .. } => {
                _group.terminate();
                let _ = child.kill().await;
            }
            Transport::Http {
                client,
                url,
                headers,
                session: Some(session),
                bearer,
                ..
            } => {
                let mut request = client
                    .delete(url.clone())
                    .headers(headers.clone())
                    .header("Mcp-Session-Id", session.as_str())
                    .timeout(Duration::from_secs(2));
                if let Some(bearer) = bearer {
                    request = request.bearer_auth(bearer);
                }
                let _ = request.send().await;
            }
            Transport::Http { .. } => {}
        }
    }
}

async fn read_bounded_line(
    reader: &mut BufReader<tokio::process::ChildStdout>,
    line: &mut Vec<u8>,
) -> Result<(), String> {
    loop {
        let available = reader.fill_buf().await.map_err(|e| e.to_string())?;
        if available.is_empty() {
            return Err("MCP process closed its output".into());
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let count = newline.map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(count) > MAX_MESSAGE {
            return Err("MCP response exceeds size limit".into());
        }
        line.extend_from_slice(&available[..count]);
        reader.consume(count);
        if newline.is_some() {
            return Ok(());
        }
    }
}

fn response_result(value: Value) -> Result<Value, String> {
    if let Some(error) = value.get("error") {
        return Err(format!(
            "MCP {}: {}",
            error["code"],
            error["message"].as_str().unwrap_or("request failed")
        ));
    }
    value
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response has no result".into())
}

async fn read_http_reply(response: reqwest::Response, id: u64) -> Result<Value, String> {
    let event_stream = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/event-stream"));
    if !event_stream {
        let (body, truncated) = crate::bounded_response(response, MAX_MESSAGE).await?;
        if truncated {
            return Err("MCP response exceeds size limit".into());
        }
        let value: Value =
            serde_json::from_slice(&body).map_err(|_| "MCP returned invalid JSON")?;
        if value.get("id").and_then(Value::as_u64) != Some(id) {
            return Err("MCP response id does not match request".into());
        }
        return response_result(value);
    }
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut data = String::new();
    let mut total = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        total += chunk.len();
        if total > MAX_MESSAGE {
            return Err("MCP response exceeds size limit".into());
        }
        buffer.extend_from_slice(&chunk);
        while let Some(index) = buffer.iter().position(|byte| *byte == b'\n') {
            let line = std::str::from_utf8(&buffer[..index])
                .map_err(|_| "MCP SSE contains invalid UTF-8")?
                .trim_end_matches('\r')
                .to_owned();
            buffer.drain(..=index);
            if let Some(value) = line.strip_prefix("data:") {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value.strip_prefix(' ').unwrap_or(value));
            } else if line.is_empty() && !data.is_empty() {
                let value: Value =
                    serde_json::from_str(&data).map_err(|_| "MCP SSE returned invalid JSON")?;
                data.clear();
                if value.get("id").and_then(Value::as_u64) == Some(id) {
                    return response_result(value);
                }
            }
        }
    }
    Err("MCP response stream closed without a matching result".into())
}

fn parse_tool_result(value: Value) -> Result<ToolOutput, String> {
    if value.get("inputRequests").is_some() {
        return Err("This MCP tool requests client input; configure a tool that does not require sampling or elicitation".into());
    }
    let mut text = Vec::new();
    let mut images = Vec::new();
    if let Some(content) = value.get("content").and_then(Value::as_array) {
        for block in content {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(content) = block.get("text").and_then(Value::as_str) {
                        text.push(content.to_owned());
                    }
                }
                Some("image") => {
                    let encoded = block
                        .get("data")
                        .and_then(Value::as_str)
                        .ok_or("MCP image has no data")?;
                    if encoded.len() > MAX_MESSAGE {
                        return Err("MCP image exceeds size limit".into());
                    }
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(encoded)
                        .map_err(|_| "MCP image is invalid base64")?;
                    images.push(ToolImage {
                        data,
                        mime_type: block
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("image/png")
                            .into(),
                    });
                }
                Some("resource") => text.push(
                    block
                        .get("resource")
                        .map(Value::to_string)
                        .unwrap_or_default(),
                ),
                _ => {}
            }
        }
    }
    if let Some(structured) = value.get("structuredContent") {
        text.push(structured.to_string());
    }
    let content = text.join("\n").chars().take(64_000).collect::<String>();
    if value
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(content);
    }
    Ok(ToolOutput {
        content,
        images,
        ..Default::default()
    })
}

fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn encode_header(value: &str) -> String {
    if value.trim() != value
        || value.bytes().any(|b| !(b == 9 || (32..=126).contains(&b)))
        || (value.starts_with("=?base64?") && value.ends_with("?="))
    {
        format!(
            "=?base64?{}?=",
            base64::engine::general_purpose::STANDARD.encode(value)
        )
    } else {
        value.into()
    }
}

fn parameter_headers(schema: &Value, args: &Value) -> Result<Vec<(String, String)>, String> {
    fn walk(
        schema: &Value,
        args: &Value,
        headers: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        if let Some(name) = schema.get("x-mcp-header") {
            let name = name.as_str().ok_or("Invalid MCP parameter header")?;
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err("Invalid MCP parameter header".into());
            }
            let key = format!("Mcp-Param-{name}");
            if headers.contains_key(&key.to_ascii_lowercase()) {
                return Err("Duplicate MCP parameter header".into());
            }
            if ![Some("string"), Some("integer"), Some("boolean")]
                .contains(&schema.get("type").and_then(Value::as_str))
            {
                return Err("MCP parameter header requires a primitive type".into());
            }
            let value = match args {
                Value::Null => String::new(),
                Value::String(s) => encode_header(s),
                Value::Bool(_) | Value::Number(_) => encode_header(&args.to_string()),
                _ => return Err("MCP header argument has invalid type".into()),
            };
            headers.insert(key.to_ascii_lowercase(), value);
        }
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (name, child) in properties {
                walk(child, &args[name], headers)?;
            }
        }
        Ok(())
    }
    let mut headers = BTreeMap::new();
    walk(schema, args, &mut headers)?;
    Ok(headers.into_iter().filter(|(_, v)| !v.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn fixture_http_request(stream: &mut tokio::net::TcpStream) -> Value {
        fixture_http_request_with_headers(stream).await.1
    }

    async fn fixture_http_request_with_headers(
        stream: &mut tokio::net::TcpStream,
    ) -> (String, Value) {
        let mut bytes = Vec::new();
        let mut buffer = [0; 4096];
        loop {
            let count = stream.read(&mut buffer).await.unwrap();
            assert!(count > 0);
            bytes.extend_from_slice(&buffer[..count]);
            if let Some(split) = bytes.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&bytes[..split]).to_lowercase();
                let length: usize = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if bytes.len() >= split + 4 + length {
                    return (
                        headers,
                        serde_json::from_slice(&bytes[split + 4..split + 4 + length]).unwrap(),
                    );
                }
            }
        }
    }

    async fn fixture_http_reply(stream: &mut tokio::net::TcpStream, id: &Value, result: Value) {
        let body = json!({"jsonrpc":"2.0","id":id,"result":result}).to_string();
        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    }

    #[tokio::test]
    async fn mcp_oauth_prepares_each_request_and_redacts_the_access_token() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for index in 1..=2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (headers, request) = fixture_http_request_with_headers(&mut stream).await;
                let auth = headers
                    .lines()
                    .filter(|line| line.starts_with("authorization:"))
                    .collect::<Vec<_>>();
                assert_eq!(
                    auth,
                    [format!("authorization: bearer fixture-token-{index}")]
                );
                let result = if index == 1 {
                    assert_eq!(request["method"], "tools/list");
                    json!({"tools":[{"name":"test","inputSchema":{"type":"object"}}]})
                } else {
                    assert_eq!(request["method"], "tools/call");
                    json!({"content":[{"type":"text","text":"do not echo fixture-token-2"}]})
                };
                fixture_http_reply(&mut stream, &request["id"], result).await;
            }
        });
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let config = McpConfig {
            id: "authorized".into(),
            name: "Authorized fixture".into(),
            transport: McpTransport::Http {
                url,
                headers: BTreeMap::from([("aUtHoRiZaTiOn".into(), "Bearer stale\ntoken".into())]),
            },
        };
        let calls = AtomicU64::new(0);
        manager
            .connect_authorized(
                config,
                Arc::new(move || {
                    let index = calls.fetch_add(1, Ordering::SeqCst) + 1;
                    Box::pin(async move { Ok(format!("fixture-token-{index}")) })
                }),
            )
            .await
            .unwrap();
        let context = scoped_context(storage.path(), "caller");
        let result = manager
            .call("mcp__authorized__test", json!({}), &context)
            .await
            .unwrap();
        assert_eq!(result.content, "do not echo <redacted>");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn mcp_oauth_does_not_follow_a_redirect_from_the_configured_server() {
        let original = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", original.local_addr().unwrap());
        let redirect = format!("http://{}", destination.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = original.accept().await.unwrap();
            let (headers, _) = fixture_http_request_with_headers(&mut stream).await;
            assert!(headers.contains("authorization: bearer fixture-token"));
            stream.write_all(format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: {redirect}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        });
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let config = McpConfig {
            id: "redirect".into(),
            name: "Redirect fixture".into(),
            transport: McpTransport::Http {
                url,
                headers: BTreeMap::new(),
            },
        };
        assert!(
            manager
                .connect_authorized(
                    config,
                    Arc::new(|| { Box::pin(async { Ok("fixture-token".into()) }) })
                )
                .await
                .unwrap_err()
                .contains("307")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), destination.accept())
                .await
                .is_err()
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_busy_mcp_server_does_not_block_catalog_or_another_server() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = fixture_http_request(&mut stream).await;
            fixture_http_reply(
                &mut stream,
                &request["id"],
                json!({"content":[{"type":"text","text":"other server ready"}]}),
            )
            .await;
        });
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let mut entries = Vec::new();
        for name in ["busy", "other"] {
            let mut client = http_deadline_client(url.clone(), reqwest::Client::new());
            client.config.id = name.into();
            client.config.name = name.into();
            client.tools.insert(
                format!("mcp__{name}__run"),
                RemoteTool {
                    name: "run".into(),
                    description: String::new(),
                    schema: json!({"type":"object"}),
                },
            );
            entries.push(DiscoveryClient::new(client));
        }
        let busy = entries[0].clone();
        let busy_guard = busy.client.lock().await;
        for entry in entries {
            manager
                .clients
                .lock()
                .await
                .insert(entry.config.id.clone(), entry);
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), manager.definitions())
                .await
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), manager.servers())
                .await
                .unwrap()
                .len(),
            2
        );
        let context = scoped_context(storage.path(), "caller");
        let output = tokio::time::timeout(
            Duration::from_secs(2),
            manager.call("mcp__other__run", json!({}), &context),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(output.content, "other server ready");
        drop(busy_guard);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reconnect_replaces_the_catalog_and_dispatches_the_new_tool() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            for index in 0..3 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = fixture_http_request(&mut stream).await;
                let result = if index < 2 {
                    let name = if index == 0 { "before" } else { "after" };
                    json!({"tools":[{"name":name,"inputSchema":{"type":"object"}}]})
                } else {
                    assert_eq!(request["params"]["name"], "after");
                    json!({"content":[{"type":"text","text":"new tool result"}]})
                };
                fixture_http_reply(&mut stream, &request["id"], result).await;
            }
        });
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let config = McpConfig {
            id: "reload".into(),
            name: "Reload".into(),
            transport: McpTransport::Http {
                url,
                headers: BTreeMap::new(),
            },
        };
        manager.connect(config.clone(), false).await.unwrap();
        assert_eq!(manager.definitions().await[0].name, "mcp__reload__before");
        manager.connect(config, false).await.unwrap();
        assert_eq!(manager.definitions().await[0].name, "mcp__reload__after");
        let context = scoped_context(storage.path(), "caller");
        assert!(
            manager
                .call("mcp__reload__before", json!({}), &context)
                .await
                .is_err()
        );
        assert_eq!(
            manager
                .call("mcp__reload__after", json!({}), &context)
                .await
                .unwrap()
                .content,
            "new tool result"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn queued_call_cannot_use_a_replaced_discovery_connection() {
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let mut old = http_deadline_client("http://127.0.0.1:1".into(), reqwest::Client::new());
        old.tools.insert(
            "mcp__deadline_fixture__run".into(),
            RemoteTool {
                name: "run".into(),
                description: String::new(),
                schema: json!({"type":"object"}),
            },
        );
        let old = DiscoveryClient::new(old);
        manager
            .clients
            .lock()
            .await
            .insert(old.config.id.clone(), old.clone());
        let guard = old.client.lock().await;
        let context = scoped_context(storage.path(), "caller");
        let call = manager.call("mcp__deadline_fixture__run", json!({}), &context);
        tokio::pin!(call);
        tokio::select! {
            result = &mut call => panic!("call should wait for its connection: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(10)) => {},
        }
        let replacement = DiscoveryClient::new(http_deadline_client(
            "http://127.0.0.1:1".into(),
            reqwest::Client::new(),
        ));
        manager
            .clients
            .lock()
            .await
            .insert(replacement.config.id.clone(), replacement);
        drop(guard);
        assert!(call.await.unwrap_err().contains("connection changed"));
    }

    fn http_deadline_client(url: String, client: reqwest::Client) -> McpClient {
        McpClient {
            config: McpConfig {
                id: "deadline-fixture".into(),
                name: "Deadline fixture".into(),
                transport: McpTransport::Http {
                    url: url.clone(),
                    headers: BTreeMap::new(),
                },
            },
            transport: Transport::Http {
                client,
                url: url.parse().unwrap(),
                headers: reqwest::header::HeaderMap::new(),
                session: None,
                authorization: None,
                bearer: None,
            },
            protocol: MODERN_PROTOCOL.into(),
            modern: true,
            next_id: 0,
            tools: BTreeMap::new(),
            connected: Arc::new(AtomicBool::new(true)),
            generation: None,
        }
    }

    #[tokio::test]
    async fn http_rpc_uses_its_deadline_for_the_entire_response_body() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            let body = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"finished"}]}}"#;
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            stream.write_all(body.as_bytes()).await.unwrap();
        });
        let http = reqwest::Client::builder()
            .timeout(Duration::from_millis(20))
            .build()
            .unwrap();
        let mut client = http_deadline_client(url, http);
        let result = client
            .rpc_with_timeout(
                "tools/call",
                json!({"name":"slow"}),
                None,
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "finished");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn rpc_timeout_names_the_stage_and_does_not_suggest_replaying_an_action() {
        assert_eq!(request_timeout("tools/call"), Duration::from_secs(600));
        assert_eq!(request_timeout("initialize"), Duration::from_secs(60));
        assert_eq!(request_timeout("tools/list"), Duration::from_secs(60));
        for method in ["tools/call", "initialize"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (_stream, _) = listener.accept().await.unwrap();
                std::future::pending::<()>().await;
            });
            let mut client = http_deadline_client(url, reqwest::Client::new());
            let error = client
                .rpc_with_timeout(method, json!({}), None, Duration::from_millis(40))
                .await
                .unwrap_err();
            if method == "tools/call" {
                assert!(error.contains("outcome is unconfirmed"), "{error}");
            } else {
                assert!(error.contains("connection or discovery"), "{error}");
            }
            server.abort();
        }
    }

    #[cfg(unix)]
    #[test]
    fn absolute_node_entrypoints_receive_only_the_adjacent_bin_path() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("node version/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let node = bin.join("node");
        std::fs::write(&node, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
        let host = OsString::from("/usr/bin:/bin");
        let original = host.clone();
        let result = subprocess_path(&bin.join("npx"), None, host.clone()).unwrap();
        assert_eq!(
            std::env::split_paths(&result).collect::<Vec<_>>(),
            vec![
                bin.clone(),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin")
            ]
        );
        assert_eq!(host, original);
        assert_eq!(
            subprocess_path(Path::new("npx"), None, host.clone()).unwrap(),
            host
        );
        let explicit =
            subprocess_path(&bin.join("npx"), Some("/custom/bin"), original.clone()).unwrap();
        assert_eq!(
            std::env::split_paths(&explicit).collect::<Vec<_>>(),
            vec![bin.clone(), PathBuf::from("/custom/bin")]
        );
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            subprocess_path(&bin.join("npx"), None, original.clone()).unwrap(),
            original
        );
    }

    #[test]
    fn workspace_placeholders_are_literal_single_arguments() {
        let args = vec![
            "--root={workspace}".into(),
            "${SOLAR_WORKSPACE}/src".into(),
            "$HOME/keep-literal".into(),
            "$(do-not-run)".into(),
        ];
        let expanded =
            workspace_arguments(&args, Path::new("/private/work space;literal")).unwrap();
        assert_eq!(
            expanded,
            vec![
                OsString::from("--root=/private/work space;literal"),
                OsString::from("/private/work space;literal/src"),
                OsString::from("$HOME/keep-literal"),
                OsString::from("$(do-not-run)")
            ]
        );
        assert_eq!(
            workspace_arguments(
                &["{workspace}".into()],
                Path::new("/discovery/private-home")
            )
            .unwrap(),
            vec![OsString::from("/discovery/private-home")]
        );
    }

    fn scoped_context(root: &Path, id: &str) -> ToolContext {
        let data = root.join(id);
        let workspace = data.join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: id.into(),
            data_directory: data,
            workspace,
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn account_environment_parsing_ignores_banners_and_preserves_exported_values() {
        use std::os::unix::ffi::OsStrExt;
        let bytes = b"shell banner\n\0fixture\0HOME=/users/test\0PATH=/usr/bin\0TOKEN=line one\nline=two\0RAW=\xff\0";
        let environment = parse_user_environment(bytes, b"\0fixture\0").unwrap();
        assert_eq!(
            environment[std::ffi::OsStr::new("TOKEN")],
            "line one\nline=two"
        );
        assert_eq!(environment[std::ffi::OsStr::new("RAW")].as_bytes(), b"\xff");
        assert!(parse_user_environment(b"banner only", b"\0fixture\0").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn account_mcp_uses_login_environment_overrides_and_external_files() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("account");
        let bin = home.join("cli tools");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(home.join("cli-config"), "authenticated\n").unwrap();
        let outside = root.path().join("not-in-workspace");
        std::fs::write(&outside, "account file\n").unwrap();
        let profile = home.join(".bash_profile");
        let profile_text = "printf 'profile banner\\n'\n/bin/sleep 30 &\nexport PATH=\"$HOME/cli tools:/usr/bin:/bin\"\nexport CLI_CONFIG=\"$HOME/cli-config\"\nexport PROFILE_VALUE='from profile'\nexport MULTILINE='line one
line=two'\nexec >/dev/null 2>&1\n";
        std::fs::write(&profile, profile_text).unwrap();
        std::fs::write(home.join(".zshrc"), profile_text).unwrap();
        let fixture = bin.join("solar-mcp-fixture");
        std::fs::write(&fixture, "#!/bin/sh\n[ \"$PROFILE_VALUE\" = 'explicit override' ] || exit 10\n[ \"$INHERITED_TOKEN\" = 'fixture token' ] || exit 11\n[ \"$(cat \"$CLI_CONFIG\")\" = authenticated ] || exit 12\n[ \"$(cat \"$1\")\" = 'account file' ] || exit 13\n[ \"$HOME\" != \"$SOLAR_WORKSPACE\" ] || exit 14\nprintf 'account MCP ready\\n'\n").unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut context = scoped_context(root.path(), "sprite");
        context.local_access = crate::LocalAccess::UserAccount;
        context.denied_roots.push(outside.clone());
        let mut shells = vec![PathBuf::from("/bin/bash")];
        if let Some(zsh) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .map(|directory| directory.join("zsh"))
            .find(|path| executable_file(path))
        {
            shells.push(zsh);
        }
        for shell in shells {
            let session = crate::shell_session::ShellSession::user_for_test(
                shell.to_str().unwrap(),
                &home,
                vec![
                    ("PATH".into(), "/usr/bin:/bin".into()),
                    ("INHERITED_TOKEN".into(), "fixture token".into()),
                ],
            )
            .unwrap();
            let environment = user_environment_with_session(&context, &session)
                .await
                .unwrap();
            assert_eq!(environment[std::ffi::OsStr::new("HOME")], home.as_os_str());
            assert_eq!(
                environment[std::ffi::OsStr::new("MULTILINE")],
                "line one\nline=two"
            );
            let mut command = crate::shell_scope::command(
                Path::new("solar-mcp-fixture"),
                &[outside.as_os_str().to_owned()],
                &context,
                &[],
            )
            .unwrap();
            configure_user_environment(
                &mut command,
                Path::new("solar-mcp-fixture"),
                &context,
                &BTreeMap::from([("PROFILE_VALUE".into(), "explicit override".into())]),
                environment,
            )
            .unwrap();
            let output = command.output().await.unwrap();
            assert!(output.status.success(), "fixture status: {}", output.status);
            assert_eq!(output.stdout, b"account MCP ready\n");
        }
        assert_eq!(std::fs::read_to_string(&profile).unwrap(), profile_text);
        assert!(!context.data_directory.join("shell").exists());
    }

    async fn sandbox_available(context: &ToolContext) -> bool {
        let mut probe = crate::shell_scope::command(
            Path::new("/bin/sh"),
            &["-c".into(), "exit 0".into()],
            context,
            &[],
        )
        .unwrap();
        let output = probe.output().await.unwrap();
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr).to_lowercase();
            if error.contains("operation not permitted")
                || error.contains("permission denied")
                || error.contains("no permissions to create")
            {
                eprintln!("Skipping live MCP process test: this host disables sandbox namespaces");
                return false;
            }
            panic!("Sandbox probe failed: {error}");
        }
        true
    }
    #[test]
    fn output_images_and_headers() {
        let output = parse_tool_result(json!({"content":[{"type":"text","text":"done"},{"type":"image","mimeType":"image/png","data":"aGk="}]})).unwrap();
        assert_eq!(output.content, "done");
        assert_eq!(output.images[0].data, b"hi");
        assert!(encode_header("line\nvalue").starts_with("=?base64?"));
        let headers = parameter_headers(
            &json!({"properties":{"region":{"type":"string","x-mcp-header":"Region"}}}),
            &json!({"region":"us-west1"}),
        )
        .unwrap();
        assert_eq!(
            headers,
            vec![("mcp-param-region".into(), "us-west1".into())]
        );
    }

    #[tokio::test]
    async fn stdio_tool_round_trip_requires_host_grant() {
        let storage = tempfile::tempdir().unwrap();
        if !sandbox_available(&scoped_context(storage.path(), "probe")).await {
            return;
        }
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        let script = r#"if [ "$HOME" != /unmanaged-home ]; then
test "$PWD" = "$HOME" || exit 10
test -d "$XDG_CACHE_HOME" && test -d "$TMPDIR" || exit 11
case "$XDG_CACHE_HOME" in "$HOME"/*) ;; *) exit 12 ;; esac
fi
while IFS= read -r line; do
case "$line" in
*'"method":"initialize"'*) printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}}' ;;
*'"method":"tools/list"'*) printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"fixture","inputSchema":{"type":"object"}}]}}' ;;
*'"method":"tools/call"'*) printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"content":[{"type":"text","text":"fixture result"}]}}' ;;
esac
done"#;
        let config = McpConfig {
            id: "fixture".into(),
            name: "Fixture".into(),
            transport: McpTransport::Stdio {
                command: "/bin/sh".into(),
                args: vec!["-c".into(), script.into()],
                env: BTreeMap::from([
                    ("HOME".into(), "/unmanaged-home".into()),
                    ("XDG_CACHE_HOME".into(), "/unmanaged-cache".into()),
                ]),
            },
        };
        assert!(manager.connect(config.clone(), false).await.is_err());
        let definitions = manager.connect(config, true).await.unwrap();
        assert_eq!(definitions[0].name, "mcp__fixture__echo");
        let root = tempfile::tempdir().unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: true,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        let output = manager
            .call("mcp__fixture__echo", json!({}), &context)
            .await
            .unwrap();
        assert_eq!(output.content, "fixture result");
        manager.disconnect("fixture").await.unwrap();
        assert!(manager.definitions().await.is_empty());
    }

    #[tokio::test]
    async fn stdio_calls_use_distinct_sprite_processes_and_revocation_preserves_discovery() {
        let storage = tempfile::tempdir().unwrap();
        let first = scoped_context(storage.path(), "first");
        let second = scoped_context(storage.path(), "second");
        if !sandbox_available(&first).await {
            return;
        }
        let outside = storage.path().join("not-shared.txt");
        std::fs::write(&outside, "unshared private data").unwrap();
        let script = r#"while IFS= read -r line; do
id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
case "$line" in
*'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}}\n' "$id" ;;
*'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"scope","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
*'"method":"tools/call"'*) if cat "$NOT_SHARED" >/dev/null 2>&1; then access=leaked; else access=blocked; fi
printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"%s|%s|%s"}]}}\n' "$id" "$HOME" "$$" "$access" ;;
esac
done"#;
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("services"));
        manager
            .connect(
                McpConfig {
                    id: "fixture".into(),
                    name: "Fixture".into(),
                    transport: McpTransport::Stdio {
                        command: "/bin/sh".into(),
                        args: vec!["-c".into(), script.into()],
                        env: BTreeMap::from([(
                            "NOT_SHARED".into(),
                            outside.to_string_lossy().into_owned(),
                        )]),
                    },
                },
                true,
            )
            .await
            .unwrap();
        let one = manager
            .call("mcp__fixture__scope", json!({}), &first)
            .await
            .unwrap()
            .content;
        let two = manager
            .call("mcp__fixture__scope", json!({}), &second)
            .await
            .unwrap()
            .content;
        assert!(one.starts_with(&first.workspace.to_string_lossy().to_string()));
        assert!(two.starts_with(&second.workspace.to_string_lossy().to_string()));
        assert!(one.ends_with("|blocked") && two.ends_with("|blocked"));
        assert_eq!(manager.scoped.lock().await.len(), 2);
        let original = manager
            .scoped
            .lock()
            .await
            .get(&("first".into(), "fixture".into()))
            .unwrap()
            .client
            .clone();
        let other = manager
            .scoped
            .lock()
            .await
            .get(&("second".into(), "fixture".into()))
            .unwrap()
            .client
            .clone();
        assert!(!Arc::ptr_eq(&original, &other));
        let next = manager.generation.fetch_add(1, Ordering::SeqCst) + 1;
        manager.invalidate_before(next).await;
        assert!(manager.scoped.lock().await.is_empty());
        assert!(!original.lock().await.connected.load(Ordering::SeqCst));
        assert_eq!(manager.definitions().await.len(), 1);
        let fresh = manager
            .call("mcp__fixture__scope", json!({}), &first)
            .await
            .unwrap()
            .content;
        assert!(fresh.starts_with(&first.workspace.to_string_lossy().to_string()));
        let replacement = manager
            .scoped
            .lock()
            .await
            .get(&("first".into(), "fixture".into()))
            .unwrap()
            .client
            .clone();
        assert!(!Arc::ptr_eq(&original, &replacement));
        // A delayed cleanup from an older generation cannot kill this process.
        manager.invalidate_before(next).await;
        assert_eq!(manager.scoped.lock().await.len(), 1);
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn modern_http_uses_metadata_and_parameter_headers() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 4096];
                loop {
                    let count = stream.read(&mut buffer).await.unwrap();
                    assert!(count > 0);
                    bytes.extend_from_slice(&buffer[..count]);
                    if let Some(split) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..split]).to_lowercase();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length: "))
                            .unwrap()
                            .parse()
                            .unwrap();
                        if bytes.len() < split + 4 + length {
                            continue;
                        }
                        assert!(headers.contains("mcp-protocol-version: 2026-07-28"));
                        let message: Value =
                            serde_json::from_slice(&bytes[split + 4..split + 4 + length]).unwrap();
                        assert_eq!(
                            message["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"],
                            "2026-07-28"
                        );
                        let result = if index == 0 {
                            json!({"tools":[{"name":"weather","inputSchema":{"type":"object","properties":{"region":{"type":"string","x-mcp-header":"Region"}}}}]})
                        } else {
                            assert!(headers.contains("mcp-param-region: west"));
                            json!({"content":[{"type":"text","text":"sunny"}]})
                        };
                        let body =
                            json!({"jsonrpc":"2.0","id":message["id"],"result":result}).to_string();
                        stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
                        break;
                    }
                }
            }
        });
        let storage = tempfile::tempdir().unwrap();
        let manager = McpManager::new(reqwest::Client::new(), storage.path().join("mcp"));
        manager
            .connect(
                McpConfig {
                    id: "http".into(),
                    name: "HTTP fixture".into(),
                    transport: McpTransport::Http {
                        url: format!("http://{address}/mcp"),
                        headers: BTreeMap::new(),
                    },
                },
                false,
            )
            .await
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let context = ToolContext {
            local_access: crate::LocalAccess::Workspace,
            sprite_id: "test".into(),
            workspace: root.path().into(),
            data_directory: root.path().into(),
            allowed_roots: vec![],
            mounts: vec![],
            denied_roots: vec![],
            allow_host_execution: false,
            screen_share_allowed: false,
            cancellation: Default::default(),
            progress: None,
        };
        assert_eq!(
            manager
                .call("mcp__http__weather", json!({"region":"west"}), &context)
                .await
                .unwrap()
                .content,
            "sunny"
        );
        server.await.unwrap();
    }
}
