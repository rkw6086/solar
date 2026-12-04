//! Human-reviewed MCP configuration import. Discovery never reads configuration
//! contents, and previews never serialize environment values or HTTP headers.
use crate::{
    engine::{Engine, McpServerDraft},
    model::McpServer,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

const MAX_CONFIG: usize = 256 * 1024;
const MAX_SERVERS: usize = 50;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportSource {
    id: String,
    label: String,
    path: String,
    format: String,
}

#[derive(Default)]
pub(crate) struct ImportRegistry(Mutex<HashMap<String, PathBuf>>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportPreview {
    source_id: String,
    fingerprint: String,
    servers: Vec<ServerPreview>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServerPreview {
    key: String,
    name: String,
    transport: String,
    command: Option<String>,
    url: Option<String>,
    args: Vec<String>,
    arg_count: usize,
    has_credentials: bool,
    inputs: Vec<CredentialInput>,
    enabled: bool,
    warnings: Vec<String>,
    error: Option<String>,
    already_added: bool,
}

#[derive(Serialize)]
pub(crate) struct ImportIssue {
    key: String,
    message: String,
}

#[derive(Default, Serialize)]
pub(crate) struct ImportResult {
    saved: Vec<McpServer>,
    skipped: Vec<ImportIssue>,
    errors: Vec<ImportIssue>,
}

struct ParsedEntry {
    key: String,
    result: Result<ParsedServer, String>,
}

#[derive(Clone, Serialize)]
pub(crate) struct CredentialInput {
    key: String,
    label: String,
    variable: String,
}

struct Requirement {
    input: CredentialInput,
    destination: Destination,
    prefix: String,
}

enum Destination {
    Env(String),
    Header(String),
}

struct ParsedServer {
    name: String,
    transport: String,
    command: Option<String>,
    args: Vec<String>,
    url: Option<String>,
    enabled: bool,
    enabled_explicit: bool,
    env: Option<BTreeMap<String, String>>,
    headers: Option<BTreeMap<String, String>>,
    warnings: Vec<String>,
    requirements: Vec<Requirement>,
}

impl ParsedServer {
    fn draft(self, id: String, clear_credentials: bool) -> McpServerDraft {
        McpServerDraft {
            server: McpServer {
                id,
                name: self.name,
                transport: self.transport,
                command: self.command,
                args: self.args,
                url: self.url,
                enabled: self.enabled,
                connected: false,
                has_credentials: false,
                oauth_connected: false,
                revision: 0,
            },
            env: self.env,
            headers: self.headers,
            clear_credentials,
        }
    }
}

/// Called before any disconnect, task cancellation, or credential mutation.
pub(crate) fn validate_draft(draft: &McpServerDraft) -> Result<(), String> {
    let server = &draft.server;
    if server.id.len() > 48 {
        return Err("MCP server identifiers must be at most 48 characters.".into());
    }
    if server.name.trim().is_empty()
        || server.name.len() > 100
        || server.name.chars().any(char::is_control)
    {
        return Err("Use a server name between 1 and 100 characters.".into());
    }
    if server.args.len() > 256
        || server
            .args
            .iter()
            .any(|arg| arg.len() > 8192 || arg.contains('\0'))
    {
        return Err("The server arguments are too large or contain an invalid character.".into());
    }
    if server.args.iter().any(|arg| sensitive_argument(arg)) {
        return Err("Move credentials from command arguments into environment variables before saving this server.".into());
    }
    match server.transport.as_str() {
        "stdio" => {
            if server.command.as_deref().is_none_or(|command| {
                command.trim().is_empty()
                    || command.len() > 4096
                    || command.chars().any(char::is_control)
            }) {
                return Err("A local server needs an executable command.".into());
            }
            if server.url.is_some() || draft.headers.is_some() {
                return Err(
                    "Local servers use command, args and env, without a URL or HTTP headers."
                        .into(),
                );
            }
        }
        "http" => {
            if server.command.is_some() || !server.args.is_empty() || draft.env.is_some() {
                return Err("Remote servers use a URL and HTTP headers, without a command or environment variables.".into());
            }
            let value = server
                .url
                .as_deref()
                .ok_or("A remote server needs its HTTP URL.")?;
            if value.len() > 8192 || value.chars().any(char::is_control) {
                return Err("The server URL is too long.".into());
            }
            let parsed =
                url::Url::parse(value).map_err(|_| "Use a complete HTTP or HTTPS server URL.")?;
            if !["http", "https"].contains(&parsed.scheme())
                || parsed.host_str().is_none()
                || parsed.fragment().is_some()
            {
                return Err("Use a complete HTTP or HTTPS server URL without a fragment.".into());
            }
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query_pairs().any(|(key, _)| {
                    [
                        "token",
                        "access_token",
                        "api_key",
                        "apikey",
                        "password",
                        "secret",
                        "authorization",
                    ]
                    .contains(&key.to_ascii_lowercase().as_str())
                })
            {
                return Err("Put server credentials in HTTP headers instead of the URL.".into());
            }
        }
        _ => return Err("Use a local stdio server or a Streamable HTTP server.".into()),
    }
    for (kind, values) in [
        ("Environment variables", &draft.env),
        ("HTTP headers", &draft.headers),
    ] {
        if let Some(values) = values {
            if values.len() > 128
                || values.iter().any(|(key, value)| {
                    key.is_empty()
                        || key.len() > 256
                        || value.len() > 16384
                        || key.chars().any(char::is_control)
                        || value.contains('\0')
                })
            {
                return Err(format!(
                    "{kind} are too large or contain invalid keys or values."
                ));
            }
            if kind == "Environment variables"
                && values.keys().any(|key| {
                    let mut chars = key.bytes();
                    !chars
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                        || !chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
                })
            {
                return Err(
                    "Environment variable names must use letters, digits and underscores.".into(),
                );
            }
            if kind == "HTTP headers"
                && values
                    .keys()
                    .map(|key| key.to_ascii_lowercase())
                    .collect::<HashSet<_>>()
                    .len()
                    != values.len()
            {
                return Err(
                    "HTTP header names must not be repeated with different capitalization.".into(),
                );
            }
            if kind == "HTTP headers"
                && values.iter().any(|(key, value)| {
                    !key.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
                        || value
                            .bytes()
                            .any(|byte| (byte < 32 && byte != b'\t') || byte == 127)
                })
            {
                return Err("HTTP headers contain an invalid name or line break.".into());
            }
        }
    }
    Ok(())
}

// JSON's usual last-value-wins rule is unsafe for configuration review.
struct StrictValue(Value);
impl<'de> Deserialize<'de> for StrictValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = StrictValue;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON configuration")
            }
            fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Bool(v)))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Self::Value, E> {
                Ok(StrictValue(
                    serde_json::Number::from_f64(v)
                        .ok_or_else(|| E::custom("Invalid number"))?
                        .into(),
                ))
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(StrictValue(v.into()))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(StrictValue(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while let Some(StrictValue(v)) = a.next_element()? {
                    values.push(v);
                }
                Ok(StrictValue(Value::Array(values)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<Self::Value, A::Error> {
                let mut values = Map::new();
                while let Some((key, StrictValue(v))) = a.next_entry::<String, StrictValue>()? {
                    if values.insert(key, v).is_some() {
                        return Err(serde::de::Error::custom("Duplicate JSON field"));
                    }
                }
                Ok(StrictValue(Value::Object(values)))
            }
        }
        d.deserialize_any(Visitor)
    }
}

fn parse_document(text: &str, format: &str) -> Result<Value, String> {
    if text.len() > MAX_CONFIG {
        return Err("MCP configuration must be smaller than 256 KiB.".into());
    }
    if format == "toml" {
        let value: toml::Value = toml::from_str(text)
            .map_err(|_| "This TOML configuration could not be read. Check its syntax.")?;
        serde_json::to_value(value)
            .map_err(|_| "This TOML configuration contains unsupported values.".into())
    } else {
        serde_json::from_str::<StrictValue>(text).map(|value| value.0)
            .map_err(|error| format!("Check the JSON syntax near line {}, column {}. Duplicate fields are not allowed.", error.line(), error.column()))
    }
}

fn has_definition(map: &Map<String, Value>) -> bool {
    ["command", "url", "serverUrl"]
        .iter()
        .any(|key| map.contains_key(*key))
}

fn collection(
    text: &str,
    format: &str,
    pasted: bool,
    default_name: &str,
) -> Result<Vec<ParsedEntry>, String> {
    let value = parse_document(text, format)?;
    let root = value
        .as_object()
        .ok_or("MCP configuration must be a JSON object.")?;
    let mut top_warnings = Vec::new();
    if root.get("projects").is_some() {
        top_warnings.push(
            "Project-specific servers are not imported. Only this app’s global servers are shown."
                .to_owned(),
        );
    }
    let wrappers: Vec<_> = ["mcpServers", "mcp_servers", "servers"]
        .into_iter()
        .filter_map(|key| root.get(key))
        .chain(root.get("mcp").and_then(|v| v.get("servers")))
        .collect();
    if wrappers.len() > 1 {
        return Err("Keep only one MCP server collection in this configuration.".into());
    }
    let mut entries = if let Some(wrapper) = wrappers.first() {
        wrapper
            .as_object()
            .ok_or("The MCP server collection must be an object.")?
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<Vec<_>>()
    } else if pasted && has_definition(root) {
        let name = root
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(default_name);
        vec![(name.to_owned(), value.clone())]
    } else if pasted {
        root.iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    } else {
        return Err("No global MCP server collection was found in this file.".into());
    };
    if entries.len() > MAX_SERVERS {
        return Err("Import at most 50 MCP servers at a time.".into());
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries
        .into_iter()
        .map(|(key, value)| {
            let result = parse_server(&key, &value, !pasted).map(|mut server| {
                server.warnings.extend(top_warnings.clone());
                server
            });
            ParsedEntry { key, result }
        })
        .collect())
}

fn optional_string(map: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    map.get(key)
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} must be text."))
        })
        .transpose()
}
fn string_map(
    map: &Map<String, Value>,
    key: &str,
) -> Result<Option<BTreeMap<String, String>>, String> {
    map.get(key)
        .map(|v| {
            let object = v
                .as_object()
                .ok_or_else(|| format!("{key} must be an object of text values."))?;
            object
                .iter()
                .map(|(key, v)| {
                    v.as_str()
                        .map(|v| (key.clone(), v.to_owned()))
                        .ok_or_else(|| {
                            "Environment variables and HTTP headers must contain text values."
                                .to_owned()
                        })
                })
                .collect()
        })
        .transpose()
}
fn parse_server(name: &str, value: &Value, allow_inputs: bool) -> Result<ParsedServer, String> {
    let map = value
        .as_object()
        .ok_or("Each MCP server must be an object.")?;
    for key in ["envFile", "env_file", "inputs"] {
        if map.get(key).is_some_and(|v| match v {
            Value::Array(v) => !v.is_empty(),
            Value::Object(v) => !v.is_empty(),
            Value::Null => false,
            _ => true,
        }) {
            return Err("This server references credentials or variables from another app. Add their values in Solar’s JSON editor; they are not read from your shell or other files.".into());
        }
    }
    for key in ["cwd", "working_directory", "workingDirectory"] {
        if map.contains_key(key) {
            return Err("This server requests a custom working folder. Remove that setting and use folders shared through Solar.".into());
        }
    }
    if map.contains_key("headers") && map.contains_key("http_headers") {
        return Err("Use either headers or http_headers, not both.".into());
    }
    if map.contains_key("url") && map.contains_key("serverUrl") {
        return Err("Use either url or serverUrl, not both.".into());
    }
    let mut warnings = Vec::new();
    for key in [
        "startup_timeout_sec",
        "startup_timeout_ms",
        "tool_timeout_sec",
        "timeout",
    ] {
        if map.contains_key(key) {
            warnings.push(
                "Custom timeouts are not imported; Solar uses its own connection timeout."
                    .to_owned(),
            );
        }
    }
    let known = [
        "name",
        "type",
        "transport",
        "command",
        "args",
        "url",
        "serverUrl",
        "env",
        "headers",
        "http_headers",
        "enabled",
        "disabled",
        "env_vars",
        "env_http_headers",
        "bearer_token_env_var",
        "envFile",
        "env_file",
        "inputs",
        "startup_timeout_sec",
        "startup_timeout_ms",
        "tool_timeout_sec",
        "timeout",
        "description",
    ];
    for key in map.keys() {
        if !known.contains(&key.as_str()) {
            return Err("This server uses configuration options Solar cannot import. Use the JSON editor to keep only command, args, env, URL, headers and enabled settings.".into());
        }
    }
    let command = optional_string(map, "command")?;
    let url = optional_string(map, "url")?.or(optional_string(map, "serverUrl")?);
    if map.contains_key("transport") && map.contains_key("type") {
        return Err("Use either transport or type, not both.".into());
    }
    let transport = optional_string(map, "transport")?.or(optional_string(map, "type")?);
    let inferred = if command.is_some() { "stdio" } else { "http" };
    let transport = match transport.as_deref().unwrap_or(inferred) {
        "stdio" => "stdio",
        "http" | "streamable-http" | "streamable_http" => "http",
        _ => {
            return Err(
                "This transport is not supported. Use a local stdio or Streamable HTTP server."
                    .into(),
            );
        }
    };
    let args = map
        .get("args")
        .map(|value| {
            value
                .as_array()
                .ok_or("args must be an array of text values.")?
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .ok_or("args must contain only text values.")
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_default();
    let enabled = map
        .get("enabled")
        .map(|value| value.as_bool().ok_or("enabled must be true or false."))
        .transpose()?;
    let disabled = map
        .get("disabled")
        .map(|value| value.as_bool().ok_or("disabled must be true or false."))
        .transpose()?;
    if enabled.is_some() && disabled.is_some() {
        return Err("Use either enabled or disabled, not both.".into());
    }
    let mut parsed = ParsedServer {
        name: name.trim().to_owned(),
        transport: transport.into(),
        command,
        args,
        url,
        enabled: enabled.unwrap_or(!disabled.unwrap_or(false)),
        enabled_explicit: enabled.is_some() || disabled.is_some(),
        env: string_map(map, "env")?,
        headers: string_map(
            map,
            if map.contains_key("headers") {
                "headers"
            } else {
                "http_headers"
            },
        )?,
        warnings,
        requirements: Vec::new(),
    };
    add_requirements(&mut parsed, map)?;
    if !allow_inputs && !parsed.requirements.is_empty() {
        return Err("This server contains credential variables. Replace them with values in the JSON editor, or import the configuration to fill them in securely.".into());
    }
    if parsed
        .env
        .as_ref()
        .into_iter()
        .chain(parsed.headers.as_ref())
        .flat_map(|map| map.values())
        .chain(parsed.command.iter())
        .chain(parsed.url.iter())
        .any(|value| value.contains("${") || value.contains("{{"))
        || parsed.args.iter().any(|value| {
            let unresolved = value.replace("${SOLAR_WORKSPACE}", "");
            unresolved.contains("${") || unresolved.contains("{{")
        })
    {
        return Err("This server contains unresolved variables. Enter the values in Solar’s JSON editor before adding it.".into());
    }
    let validation = McpServerDraft {
        server: McpServer {
            id: "validation".into(),
            name: parsed.name.clone(),
            transport: parsed.transport.clone(),
            command: parsed.command.clone(),
            args: parsed.args.clone(),
            url: parsed.url.clone(),
            enabled: parsed.enabled,
            connected: false,
            has_credentials: false,
            oauth_connected: false,
            revision: 0,
        },
        env: parsed.env.clone(),
        headers: parsed.headers.clone(),
        clear_credentials: false,
    };
    validate_draft(&validation)?;
    Ok(parsed)
}

fn valid_variable(value: &str) -> bool {
    let mut chars = value.bytes();
    value.len() <= 256
        && chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

fn requirement(
    destination: Destination,
    variable: &str,
    prefix: &str,
) -> Result<Requirement, String> {
    if !valid_variable(variable) {
        return Err(
            "Credential references must contain a simple environment variable name.".into(),
        );
    }
    let (key, label) = match &destination {
        Destination::Env(name) => {
            if !valid_variable(name) {
                return Err(
                    "Environment variable names must use letters, digits and underscores.".into(),
                );
            }
            (
                format!("env:{name}"),
                format!("Environment variable {name}"),
            )
        }
        Destination::Header(name) => {
            if name.is_empty()
                || name.len() > 256
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
            {
                return Err("A referenced HTTP header name is invalid.".into());
            }
            (
                format!("header:{}", name.to_ascii_lowercase()),
                format!("HTTP header {name}"),
            )
        }
    };
    Ok(Requirement {
        input: CredentialInput {
            key,
            label,
            variable: variable.into(),
        },
        destination,
        prefix: prefix.into(),
    })
}

fn literal_reference(value: &str) -> Option<(&str, &str)> {
    if let Some(variable) = value.strip_prefix("${").and_then(|v| v.strip_suffix('}')) {
        return Some(("", variable.strip_prefix("env:").unwrap_or(variable)));
    }
    if value
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Bearer "))
    {
        if let Some(variable) = value[7..]
            .strip_prefix("${")
            .and_then(|v| v.strip_suffix('}'))
        {
            return Some((
                &value[..7],
                variable.strip_prefix("env:").unwrap_or(variable),
            ));
        }
    }
    None
}

fn add_requirements(server: &mut ParsedServer, map: &Map<String, Value>) -> Result<(), String> {
    let mut requirements = BTreeMap::new();
    if let Some(variable) = optional_string(map, "bearer_token_env_var")? {
        let input = requirement(
            Destination::Header("Authorization".into()),
            &variable,
            "Bearer ",
        )?;
        requirements.insert(input.input.key.clone(), input);
        server.headers.get_or_insert_default();
    }
    if let Some(headers) = string_map(map, "env_http_headers")? {
        for (name, variable) in headers {
            let input = requirement(Destination::Header(name), &variable, "")?;
            requirements.insert(input.input.key.clone(), input);
        }
        server.headers.get_or_insert_default();
    }
    if let Some(value) = map.get("env_vars") {
        let variables = value
            .as_array()
            .ok_or("env_vars must be a list of variable names.")?;
        for variable in variables {
            let variable = variable
                .as_str()
                .ok_or("env_vars must contain variable names as text.")?;
            if variable == "SOLAR_WORKSPACE" {
                server
                    .warnings
                    .push("Solar sets SOLAR_WORKSPACE to each Sprite’s own workspace.".into());
                continue;
            }
            let input = requirement(Destination::Env(variable.into()), variable, "")?;
            requirements.insert(input.input.key.clone(), input);
        }
        server.env.get_or_insert_default();
    }
    for (headers, values) in [(false, &mut server.env), (true, &mut server.headers)] {
        if let Some(values) = values {
            for (name, value) in values.clone() {
                if !headers && name == "SOLAR_WORKSPACE" {
                    values.remove(&name);
                    server
                        .warnings
                        .push("Solar sets SOLAR_WORKSPACE to each Sprite’s own workspace.".into());
                    continue;
                }
                let key = if headers {
                    format!("header:{}", name.to_ascii_lowercase())
                } else {
                    format!("env:{name}")
                };
                if let Some((prefix, variable)) = literal_reference(&value) {
                    let destination = if headers {
                        Destination::Header(name.clone())
                    } else {
                        Destination::Env(name.clone())
                    };
                    let input = requirement(destination, variable, prefix)?;
                    requirements.insert(key, input);
                    values.remove(&name);
                } else {
                    // Explicit literal values win over environment references.
                    requirements.remove(&key);
                }
            }
        }
    }
    server.requirements = requirements.into_values().collect();
    if server.requirements.len() > 128 {
        return Err("Too many credential references in one server.".into());
    }
    Ok(())
}

impl ParsedServer {
    fn fill_inputs(&mut self, values: &BTreeMap<String, String>) -> Result<(), String> {
        if values.keys().any(|key| {
            !self
                .requirements
                .iter()
                .any(|requirement| &requirement.input.key == key)
        }) {
            return Err(
                "The credential fields changed. Review this server again before importing.".into(),
            );
        }
        for input in &self.requirements {
            let value = values
                .get(&input.input.key)
                .filter(|v| !v.trim().is_empty())
                .ok_or("Enter each requested credential value before importing this server.")?;
            if value.len() > 16384 || value.contains('\0') {
                return Err(
                    "A credential value is too large or contains an invalid character.".into(),
                );
            }
        }
        for input in self.requirements.drain(..) {
            let value = format!("{}{}", input.prefix, values[&input.input.key]);
            match input.destination {
                Destination::Env(name) => {
                    self.env.get_or_insert_default().insert(name, value);
                }
                Destination::Header(name) => {
                    self.headers.get_or_insert_default().insert(name, value);
                }
            }
        }
        Ok(())
    }
}

fn sensitive_argument(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    let flag = lower.split('=').next().unwrap_or("");
    if [
        "--token",
        "--access-token",
        "--api-key",
        "--apikey",
        "--password",
        "--secret",
        "--client-secret",
        "--authorization",
    ]
    .contains(&flag)
        || lower.starts_with("authorization:")
    {
        return true;
    }
    let possible_url = arg.strip_prefix("--url=").unwrap_or(arg);
    url::Url::parse(possible_url).is_ok_and(|url| {
        !url.username().is_empty()
            || url.password().is_some()
            || url.query_pairs().any(|(key, _)| {
                [
                    "token",
                    "access_token",
                    "api_key",
                    "apikey",
                    "password",
                    "secret",
                    "authorization",
                ]
                .contains(&key.to_ascii_lowercase().as_str())
            })
    })
}

fn redact_url(value: &str) -> String {
    match url::Url::parse(value) {
        Ok(mut url) => {
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => String::new(),
    }
}

fn read_reviewed_config(path: &Path, expected: &str) -> Result<String, String> {
    let (text, current) = read_config(path)?;
    if current != expected {
        return Err(
            "This configuration changed after you reviewed it. Preview it again before importing."
                .into(),
        );
    }
    Ok(text)
}

fn known_sources(home: &Path) -> Vec<(String, String, PathBuf)> {
    let mut sources = vec![
        (
            "claude-code".into(),
            "Claude Code".into(),
            home.join(".claude.json"),
        ),
        (
            "codex".into(),
            "Codex".into(),
            home.join(".codex/config.toml"),
        ),
        (
            "cursor".into(),
            "Cursor".into(),
            home.join(".cursor/mcp.json"),
        ),
    ];
    #[cfg(target_os = "macos")]
    {
        sources.push((
            "claude-desktop".into(),
            "Claude Desktop".into(),
            home.join("Library/Application Support/Claude/claude_desktop_config.json"),
        ));
        sources.push((
            "vscode".into(),
            "Visual Studio Code".into(),
            home.join("Library/Application Support/Code/User/mcp.json"),
        ));
    }
    #[cfg(target_os = "windows")]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        sources.push((
            "claude-desktop".into(),
            "Claude Desktop".into(),
            PathBuf::from(&appdata).join("Claude/claude_desktop_config.json"),
        ));
        sources.push((
            "vscode".into(),
            "Visual Studio Code".into(),
            PathBuf::from(appdata).join("Code/User/mcp.json"),
        ));
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        sources.push((
            "claude-desktop".into(),
            "Claude Desktop".into(),
            home.join(".config/Claude/claude_desktop_config.json"),
        ));
        sources.push((
            "vscode".into(),
            "Visual Studio Code".into(),
            home.join(".config/Code/User/mcp.json"),
        ));
    }
    sources
}

fn regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
}
fn source_info(id: String, label: String, path: &Path) -> Option<ImportSource> {
    regular_file(path).then(|| ImportSource {
        id,
        label,
        path: path.to_string_lossy().into_owned(),
        format: if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
        {
            "toml"
        } else {
            "json"
        }
        .into(),
    })
}
fn sources(home: &Path) -> Vec<ImportSource> {
    known_sources(home)
        .into_iter()
        .filter_map(|(id, label, path)| source_info(id, label, &path))
        .collect()
}
fn source_path(home: &Path, registry: &ImportRegistry, id: &str) -> Result<PathBuf, String> {
    if let Some((_, _, path)) = known_sources(home)
        .into_iter()
        .find(|(key, _, _)| key == id)
    {
        return Ok(path);
    }
    registry
        .0
        .lock()
        .map_err(|_| "The import picker is busy.")?
        .get(id)
        .cloned()
        .ok_or_else(|| "Choose a configuration file or app before importing.".into())
}
fn read_config(path: &Path) -> Result<(String, String), String> {
    if !regular_file(path) {
        return Err("Choose a regular configuration file, not a folder or symbolic link.".into());
    }
    let file =
        std::fs::File::open(path).map_err(|_| "Solar could not open that configuration file.")?;
    let mut bytes = Vec::new();
    file.take((MAX_CONFIG + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Solar could not read that configuration file.")?;
    if bytes.len() > MAX_CONFIG {
        return Err("MCP configuration must be smaller than 256 KiB.".into());
    }
    let fingerprint = format!("{:x}", Sha256::digest(&bytes));
    let text =
        String::from_utf8(bytes).map_err(|_| "The configuration file must use UTF-8 text.")?;
    Ok((text, fingerprint))
}
fn format_for(path: &Path) -> &'static str {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    {
        "toml"
    } else {
        "json"
    }
}
fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}
fn imported_id(source: &str, fingerprint: &str, key: &str) -> String {
    let digest = format!(
        "{:x}",
        Sha256::digest(format!("{source}\0{fingerprint}\0{key}").as_bytes())
    );
    format!("mcp-{}", &digest[..32])
}
fn preview(
    source_id: String,
    fingerprint: String,
    parsed: Vec<ParsedEntry>,
    existing: &[McpServer],
) -> ImportPreview {
    let names: HashSet<_> = existing
        .iter()
        .map(|server| name_key(&server.name))
        .collect();
    ImportPreview {
        source_id,
        fingerprint,
        servers: parsed
            .into_iter()
            .map(|entry| match entry.result {
                Ok(server) => ServerPreview {
                    key: entry.key,
                    name: server.name.clone(),
                    transport: server.transport,
                    command: server.command,
                    url: server.url.map(|value| redact_url(&value)),
                    arg_count: server.args.len(),
                    args: vec![],
                    has_credentials: server.env.as_ref().is_some_and(|v| !v.is_empty())
                        || server.headers.as_ref().is_some_and(|v| !v.is_empty()),
                    inputs: server
                        .requirements
                        .into_iter()
                        .map(|requirement| requirement.input)
                        .collect(),
                    enabled: server.enabled,
                    warnings: server.warnings,
                    error: None,
                    already_added: names.contains(&name_key(&server.name)),
                },
                Err(error) => ServerPreview {
                    key: entry.key.clone(),
                    name: entry.key,
                    transport: "http".into(),
                    command: None,
                    url: None,
                    args: vec![],
                    arg_count: 0,
                    has_credentials: false,
                    inputs: vec![],
                    enabled: false,
                    warnings: vec![],
                    error: Some(error),
                    already_added: false,
                },
            })
            .collect(),
    }
}

async fn save_json(
    engine: &Engine,
    json: &str,
    existing_id: Option<&str>,
    default_name: Option<&str>,
    enabled: Option<bool>,
    clear_credentials: bool,
) -> Result<McpServer, String> {
    let existing = existing_id
        .map(|id| {
            engine
                .store
                .get::<McpServer>("mcp", id)?
                .ok_or_else(|| "This MCP server no longer exists.".to_owned())
        })
        .transpose()?;
    let name = default_name
        .or(existing.as_ref().map(|server| server.name.as_str()))
        .unwrap_or("MCP server");
    let mut parsed = collection(json, "json", true, name)?;
    if parsed.len() != 1 {
        return Err("Save one MCP server at a time. Use Import to add a collection.".into());
    }
    let mut server = parsed.remove(0).result?;
    if let Some(enabled) = enabled {
        server.enabled = enabled;
    } else if !server.enabled_explicit {
        if let Some(existing) = &existing {
            server.enabled = existing.enabled;
        }
    }
    if clear_credentials {
        // This UI action means remove saved credentials, not rotate them. Do
        // not re-add values still present in the editor after clearing storage.
        server.env = None;
        server.headers = None;
    }
    engine
        .save_mcp_server(
            server.draft(
                existing_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                clear_credentials,
            ),
        )
        .await
}

async fn import_parsed(
    engine: &Engine,
    source: &str,
    fingerprint: &str,
    parsed: Vec<ParsedEntry>,
    keys: &[String],
    values: &BTreeMap<String, BTreeMap<String, String>>,
) -> Result<ImportResult, String> {
    if keys.is_empty() || keys.len() > MAX_SERVERS {
        return Err("Choose at least one server to import.".into());
    }
    let selected: HashSet<_> = keys.iter().cloned().collect();
    if selected.len() != keys.len()
        || selected
            .iter()
            .any(|key| !parsed.iter().any(|entry| &entry.key == key))
    {
        return Err(
            "The selected import entries are not valid. Review the configuration again.".into(),
        );
    }
    // Parse the entire file before the first mutation; errors stay entry-specific.
    let mut names: HashSet<_> = engine
        .store
        .list::<McpServer>("mcp")?
        .iter()
        .map(|server| name_key(&server.name))
        .collect();
    let mut result = ImportResult::default();
    for entry in parsed
        .into_iter()
        .filter(|entry| selected.contains(&entry.key))
    {
        let mut server = match entry.result {
            Ok(server) => server,
            Err(message) => {
                result.errors.push(ImportIssue {
                    key: entry.key,
                    message,
                });
                continue;
            }
        };
        let id = imported_id(source, fingerprint, &entry.key);
        if names.contains(&name_key(&server.name))
            || engine.store.get::<McpServer>("mcp", &id)?.is_some()
        {
            result.skipped.push(ImportIssue {
                key: entry.key,
                message: "A server with this name is already in Solar. It was left unchanged."
                    .into(),
            });
            continue;
        }
        let empty_values = BTreeMap::new();
        if let Err(message) = server.fill_inputs(values.get(&entry.key).unwrap_or(&empty_values)) {
            result.errors.push(ImportIssue {
                key: entry.key,
                message,
            });
            continue;
        }
        let draft = server.draft(id, false);
        if let Err(message) = validate_draft(&draft) {
            result.errors.push(ImportIssue {
                key: entry.key,
                message,
            });
            continue;
        }
        match engine.save_mcp_server(draft).await {
            Ok(server)=>{names.insert(name_key(&server.name));result.saved.push(server);}
            Err(_)=>result.errors.push(ImportIssue{key:entry.key,message:"This server could not be saved. Earlier successful imports remain saved; retry the remaining entries.".into()}),
        }
    }
    Ok(result)
}

#[cfg(feature = "desktop")]
fn require_main(window: &tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Open Solar’s main window to configure MCP servers.".into());
    }
    Ok(())
}
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn list_mcp_import_sources(
    window: tauri::WebviewWindow,
) -> Result<Vec<ImportSource>, String> {
    use tauri::Manager;
    require_main(&window)?;
    Ok(sources(
        &window
            .app_handle()
            .path()
            .home_dir()
            .map_err(|_| "Your home folder is unavailable.")?,
    ))
}
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn choose_mcp_import_file(
    window: tauri::WebviewWindow,
    registry: tauri::State<'_, ImportRegistry>,
) -> Result<Option<ImportSource>, String> {
    use tauri_plugin_dialog::DialogExt;
    require_main(&window)?;
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Choose an MCP configuration file")
        .add_filter("MCP configuration", &["json", "toml"])
        .pick_file(move |path| {
            let _ = send.send(path);
        });
    let Some(file) = receive
        .await
        .map_err(|_| "The file picker closed unexpectedly.")?
    else {
        return Ok(None);
    };
    let path = file
        .into_path()
        .map_err(|_| "Choose a local configuration file.")?;
    let path = path
        .canonicalize()
        .map_err(|_| "The selected configuration file is unavailable.")?;
    let id = uuid::Uuid::new_v4().to_string();
    let info = source_info(id.clone(), "Selected file".into(), &path)
        .ok_or("Choose a regular configuration file.")?;
    let mut paths = registry
        .0
        .lock()
        .map_err(|_| "The import picker is busy.")?;
    if paths.len() >= 16 {
        paths.clear();
    }
    paths.insert(id, path);
    Ok(Some(info))
}
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) fn preview_mcp_import(
    window: tauri::WebviewWindow,
    registry: tauri::State<'_, ImportRegistry>,
    engine: tauri::State<'_, Arc<Engine>>,
    source_id: String,
) -> Result<ImportPreview, String> {
    use tauri::Manager;
    require_main(&window)?;
    let home = window
        .app_handle()
        .path()
        .home_dir()
        .map_err(|_| "Your home folder is unavailable.")?;
    let path = source_path(&home, &registry, &source_id)?;
    let (text, fingerprint) = read_config(&path)?;
    let parsed = collection(&text, format_for(&path), false, "")?;
    Ok(preview(
        source_id,
        fingerprint,
        parsed,
        &engine.store.list::<McpServer>("mcp")?,
    ))
}
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn import_mcp_servers(
    window: tauri::WebviewWindow,
    registry: tauri::State<'_, ImportRegistry>,
    engine: tauri::State<'_, Arc<Engine>>,
    source_id: String,
    fingerprint: String,
    keys: Vec<String>,
    values: Option<BTreeMap<String, BTreeMap<String, String>>>,
) -> Result<ImportResult, String> {
    use tauri::Manager;
    require_main(&window)?;
    let home = window
        .app_handle()
        .path()
        .home_dir()
        .map_err(|_| "Your home folder is unavailable.")?;
    let path = source_path(&home, &registry, &source_id)?;
    let text = read_reviewed_config(&path, &fingerprint)?;
    let parsed = collection(&text, format_for(&path), false, "")?;
    import_parsed(
        &engine,
        &source_id,
        &fingerprint,
        parsed,
        &keys,
        &values.unwrap_or_default(),
    )
    .await
}
#[cfg(feature = "desktop")]
#[tauri::command]
pub(crate) async fn save_mcp_json(
    window: tauri::WebviewWindow,
    engine: tauri::State<'_, Arc<Engine>>,
    json: String,
    existing_id: Option<String>,
    default_name: Option<String>,
    enabled: Option<bool>,
    clear_credentials: Option<bool>,
) -> Result<McpServer, String> {
    require_main(&window)?;
    save_json(
        &engine,
        &json,
        existing_id.as_deref(),
        default_name.as_deref(),
        enabled,
        clear_credentials.unwrap_or(false),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(text: &str) -> ParsedServer {
        collection(text, "json", true, "Example")
            .unwrap()
            .remove(0)
            .result
            .unwrap()
    }
    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path().join("solar")).unwrap();
        (temp, engine)
    }

    #[test]
    fn json_forms_normalize_without_losing_credentials_or_arguments() {
        for raw in [
            r#"{"command":"npx","args":["-y","example-mcp"],"env":{"API_KEY":"fixture-private"}}"#,
            r#"{"Example":{"command":"npx","args":["-y","example-mcp"],"env":{"API_KEY":"fixture-private"}}}"#,
            r#"{"mcpServers":{"Example":{"command":"npx","args":["-y","example-mcp"],"env":{"API_KEY":"fixture-private"}}}}"#,
            r#"{"servers":{"Example":{"command":"npx","args":["-y","example-mcp"],"env":{"API_KEY":"fixture-private"}}}}"#,
            r#"{"mcp":{"servers":{"Example":{"command":"npx","args":["-y","example-mcp"],"env":{"API_KEY":"fixture-private"}}}}}"#,
        ] {
            let server = parse(raw);
            assert_eq!(server.name, "Example");
            assert_eq!(server.transport, "stdio");
            assert_eq!(server.args, vec!["-y", "example-mcp"]);
            assert_eq!(server.env.unwrap()["API_KEY"], "fixture-private");
        }
        let server = parse(
            r#"{"type":"streamable-http","serverUrl":"https://example.test/mcp","headers":{"Authorization":"Bearer fixture-private"}}"#,
        );
        assert_eq!(server.transport, "http");
        assert_eq!(
            server.headers.unwrap()["Authorization"],
            "Bearer fixture-private"
        );
    }

    #[test]
    fn codex_toml_imports_supported_fields_and_reports_unresolved_features() {
        let raw = r#"
model = "unrelated-model"
[mcp_servers.docs]
url = "https://example.test/mcp"
http_headers = { Authorization = "Bearer fixture-private" }
enabled = false
startup_timeout_sec = 30
[mcp_servers.needs_credentials]
url = "https://example.test/mcp"
bearer_token_env_var = "PERSONAL_TOKEN"
[mcp_servers.needs_folder]
command = "npx"
cwd = "/another/folder"
"#;
        let entries = collection(raw, "toml", false, "").unwrap();
        let preview = preview("codex".into(), "fingerprint".into(), entries, &[]);
        let docs = preview.servers.iter().find(|v| v.key == "docs").unwrap();
        assert!(docs.has_credentials);
        assert!(!docs.enabled);
        assert!(!docs.warnings.is_empty());
        let credentials = preview
            .servers
            .iter()
            .find(|v| v.key == "needs_credentials")
            .unwrap();
        assert!(credentials.error.is_none());
        assert_eq!(credentials.inputs.len(), 1);
        assert_eq!(credentials.inputs[0].variable, "PERSONAL_TOKEN");
        assert_eq!(credentials.inputs[0].key, "header:authorization");
        assert!(
            preview
                .servers
                .iter()
                .find(|v| v.key == "needs_folder")
                .unwrap()
                .error
                .is_some()
        );
        assert!(
            !serde_json::to_string(&preview)
                .unwrap()
                .contains("fixture-private")
        );
    }

    #[test]
    fn imports_require_known_wrappers_and_never_sweep_project_configuration() {
        let raw = r#"{"mcpServers":{"global":{"url":"https://example.test/mcp"}},"projects":{"/private/project":{"mcpServers":{"private":{"command":"echo"}}}}}"#;
        let entries = collection(raw, "json", false, "").unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].key, "global");
        assert!(!entries[0].result.as_ref().unwrap().warnings.is_empty());
        assert!(collection(r#"{"unrelated":{"command":"echo"}}"#, "json", false, "").is_err());
    }

    #[test]
    fn duplicate_json_and_invalid_types_fail_without_echoing_values() {
        for raw in [
            r#"{"mcpServers":{"x":{"url":"https://example.test/one","url":"https://example.test/two"}}}"#,
            r#"{"mcpServers":{},"mcpServers":{}}"#,
        ] {
            assert!(collection(raw, "json", true, "").is_err());
        }
        for raw in [
            r#"{"command":"echo","args":["fine",42]}"#,
            r#"{"url":"https://example.test/mcp","headers":{"Authorization":42}}"#,
            r#"{"url":"https://example.test/mcp","command":"echo"}"#,
            r#"{"url":"https://example.test/mcp","type":"sse"}"#,
            r#"{"url":"https://example.test/mcp","env":{"TOKEN":"fixture-private"}}"#,
            r#"{"command":"echo","unknown":"fixture-private"}"#,
        ] {
            let message = collection(raw, "json", true, "")
                .unwrap()
                .remove(0)
                .result
                .err()
                .unwrap();
            assert!(!message.contains("fixture-private"));
        }
    }

    #[test]
    fn credential_locations_are_kept_out_of_public_metadata() {
        for raw in [
            r#"{"url":"https://user:fixture-private@example.test/mcp"}"#,
            r#"{"url":"https://example.test/mcp?access_token=fixture-private"}"#,
            r#"{"command":"example","args":["--api-key","fixture-private"]}"#,
            r#"{"command":"example","args":["--token=fixture-private"]}"#,
        ] {
            assert!(
                collection(raw, "json", true, "")
                    .unwrap()
                    .remove(0)
                    .result
                    .is_err()
            );
        }
        let entries=collection(r#"{"mcpServers":{"Example":{"command":"example","args":["--ordinary","value"],"env":{"TOKEN":"fixture-private"}}}}"#,"json",false,"").unwrap();
        let preview = preview("source".into(), "fingerprint".into(), entries, &[]);
        assert!(preview.servers[0].args.is_empty());
        assert_eq!(preview.servers[0].arg_count, 2);
        assert!(
            !serde_json::to_string(&preview)
                .unwrap()
                .contains("fixture-private")
        );
        assert_eq!(
            redact_url("https://example.test/mcp?mode=one#fragment"),
            "https://example.test/mcp"
        );
    }

    #[test]
    fn files_are_bounded_and_rechecked_against_the_reviewed_fingerprint() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("config.json");
        std::fs::write(&path, r#"{"mcpServers":{}}"#).unwrap();
        let (_, hash) = read_config(&path).unwrap();
        assert!(read_reviewed_config(&path, &hash).is_ok());
        std::fs::write(&path, r#"{"mcpServers":{"other":{"command":"echo"}}}"#).unwrap();
        assert!(read_reviewed_config(&path, &hash).is_err());
        std::fs::write(&path, vec![b' '; MAX_CONFIG + 1]).unwrap();
        assert!(read_config(&path).is_err());
        assert!(read_config(temp.path()).is_err());
        #[cfg(unix)]
        {
            let link = temp.path().join("linked.json");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(read_config(&link).is_err());
        }
    }

    #[test]
    fn discovery_lists_known_files_without_parsing_and_ignores_other_files() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join(".codex")).unwrap();
        std::fs::write(
            temp.path().join(".codex/config.toml"),
            "deliberately not valid TOML {{",
        )
        .unwrap();
        std::fs::write(temp.path().join("another.json"), r#"{"mcpServers":{}}"#).unwrap();
        let available = sources(temp.path());
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].id, "codex");
    }

    #[tokio::test]
    async fn edits_keep_omitted_credentials_and_explicit_empty_maps_clear_them() {
        let (_temp, engine) = engine();
        let first=save_json(&engine,r#"{"Example":{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer fixture-private"}}}"#,None,None,None,false).await.unwrap();
        let updated = save_json(
            &engine,
            r#"{"Renamed":{"url":"https://example.test/mcp","enabled":false}}"#,
            Some(&first.id),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(updated.id, first.id);
        assert_eq!(updated.name, "Renamed");
        assert!(!updated.enabled);
        let secret = engine
            .providers
            .integration_secret(&first.id)
            .unwrap()
            .unwrap();
        assert!(secret.contains("fixture-private"));
        assert!(
            !serde_json::to_string(&updated)
                .unwrap()
                .contains("fixture-private")
        );
        assert!(
            !std::fs::read_to_string(engine.data_dir.join("config.toml"))
                .unwrap()
                .contains("fixture-private")
        );
        save_json(
            &engine,
            r#"{"url":"https://example.test/mcp","headers":{}}"#,
            Some(&first.id),
            None,
            None,
            false,
        )
        .await
        .unwrap();
        assert!(
            engine
                .providers
                .integration_secret(&first.id)
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn invalid_json_cannot_change_an_existing_server_or_its_secrets() {
        let (_temp, engine) = engine();
        let first = save_json(
            &engine,
            r#"{"Example":{"command":"echo","env":{"TOKEN":"fixture-private"}}}"#,
            None,
            None,
            None,
            false,
        )
        .await
        .unwrap();
        let before = engine.providers.integration_secret(&first.id).unwrap();
        assert!(
            save_json(
                &engine,
                r#"{"command":"echo","env":{"TOKEN":false}}"#,
                Some(&first.id),
                None,
                None,
                true
            )
            .await
            .is_err()
        );
        assert_eq!(
            before,
            engine.providers.integration_secret(&first.id).unwrap()
        );
        assert_eq!(
            engine
                .store
                .get::<McpServer>("mcp", &first.id)
                .unwrap()
                .unwrap()
                .revision,
            1
        );
        assert!(
            save_json(
                &engine,
                r#"{"one":{"command":"echo"},"two":{"command":"echo"}}"#,
                None,
                None,
                None,
                false
            )
            .await
            .is_err()
        );
        assert_eq!(engine.store.list::<McpServer>("mcp").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn explicit_credential_removal_wins_over_values_left_in_the_editor() {
        let (_temp, engine) = engine();
        for raw in [
            r#"{"Example":{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer private-value"}}}"#,
            r#"{"Example":{"command":"echo","env":{"TOKEN":"private-value"}}}"#,
        ] {
            let first = save_json(&engine, raw, None, None, None, false)
                .await
                .unwrap();
            assert!(first.has_credentials);
            let updated = save_json(&engine, raw, Some(&first.id), None, None, true)
                .await
                .unwrap();
            assert!(!updated.has_credentials);
            assert!(
                engine
                    .providers
                    .integration_secret(&first.id)
                    .unwrap()
                    .is_none()
            );
        }
    }

    #[tokio::test]
    async fn unknown_import_input_keys_never_become_saved_credentials() {
        let (_temp, engine) = engine();
        let raw = r#"{"mcpServers":{"Example":{"command":"echo","env_vars":["TOKEN"]}}}"#;
        let selected = vec!["Example".to_owned()];
        let values = BTreeMap::from([(
            "Example".into(),
            BTreeMap::from([
                ("env:TOKEN".into(), "correct-private".into()),
                ("env:EXTRA".into(), "unreviewed-private".into()),
            ]),
        )]);
        let result = import_parsed(
            &engine,
            "source",
            "fingerprint",
            collection(raw, "json", false, "").unwrap(),
            &selected,
            &values,
        )
        .await
        .unwrap();
        assert!(result.saved.is_empty());
        assert_eq!(result.errors.len(), 1);
        assert!(!result.errors[0].message.contains("private"));
        assert!(engine.store.list::<McpServer>("mcp").unwrap().is_empty());
    }

    #[tokio::test]
    async fn imports_are_selected_skip_existing_names_and_retry_without_duplicates() {
        let (_temp, engine) = engine();
        save_json(
            &engine,
            r#"{"Existing":{"url":"https://existing.test/mcp"}}"#,
            None,
            None,
            None,
            false,
        )
        .await
        .unwrap();
        let raw = r#"{"mcpServers":{"existing":{"url":"https://different.test/mcp"},"new":{"command":"echo","env":{"TOKEN":"fixture-private"}},"broken":{"type":"sse","url":"https://bad.test/mcp"}}}"#;
        let keys = vec!["existing".into(), "new".into(), "broken".into()];
        let first = import_parsed(
            &engine,
            "source",
            "fingerprint",
            collection(raw, "json", false, "").unwrap(),
            &keys,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert_eq!(first.saved.len(), 1);
        assert_eq!(first.skipped.len(), 1);
        assert_eq!(first.errors.len(), 1);
        assert!(!first.saved[0].connected);
        let again = import_parsed(
            &engine,
            "source",
            "fingerprint",
            collection(raw, "json", false, "").unwrap(),
            &keys,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(again.saved.is_empty());
        assert_eq!(again.skipped.len(), 2);
        assert_eq!(engine.store.list::<McpServer>("mcp").unwrap().len(), 2);
        assert!(
            import_parsed(
                &engine,
                "source",
                "fingerprint",
                collection(raw, "json", false, "").unwrap(),
                &["missing".into()],
                &BTreeMap::new(),
            )
            .await
            .is_err()
        );
        assert!(imported_id("source", "fingerprint", "new").len() <= 48);
    }
    #[tokio::test]
    async fn imported_references_use_only_explicit_values_and_stay_private() {
        let (_temp, engine) = engine();
        let raw = r#"{"mcpServers":{"local":{"command":"echo","env_vars":["TOKEN"]},"remote":{"url":"https://example.test/mcp","bearer_token_env_var":"REMOTE_TOKEN","env_http_headers":{"X-Custom":"CUSTOM_TOKEN"}}}}"#;
        let keys = vec!["local".into(), "remote".into()];
        let empty = import_parsed(
            &engine,
            "source",
            "fingerprint",
            collection(raw, "json", false, "").unwrap(),
            &keys,
            &BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(empty.saved.is_empty());
        assert_eq!(empty.errors.len(), 2);
        assert!(engine.store.list::<McpServer>("mcp").unwrap().is_empty());
        let values = BTreeMap::from([
            (
                "local".into(),
                BTreeMap::from([("env:TOKEN".into(), "local-private".into())]),
            ),
            (
                "remote".into(),
                BTreeMap::from([
                    ("header:authorization".into(), "remote-private".into()),
                    ("header:x-custom".into(), "custom-private".into()),
                ]),
            ),
        ]);
        let result = import_parsed(
            &engine,
            "source",
            "fingerprint",
            collection(raw, "json", false, "").unwrap(),
            &keys,
            &values,
        )
        .await
        .unwrap();
        assert_eq!(result.saved.len(), 2);
        assert!(result.errors.is_empty());
        for server in result.saved {
            assert!(server.has_credentials);
            assert!(!server.connected);
            let credentials = engine
                .providers
                .integration_secret(&server.id)
                .unwrap()
                .unwrap();
            assert!(credentials.contains("private"));
            if server.name == "remote" {
                assert!(credentials.contains("Bearer remote-private"));
            }
            assert!(!serde_json::to_string(&server).unwrap().contains("private"));
        }
        assert!(
            !std::fs::read_to_string(engine.data_dir.join("config.toml"))
                .unwrap()
                .contains("private")
        );
        assert!(save_json(&engine,r#"{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}}"#,None,None,None,false).await.is_err());
    }

    #[test]
    fn literal_values_override_references_and_complex_variables_remain_unsupported() {
        let raw = r#"{"mcpServers":{"remote":{"url":"https://example.test/mcp","bearer_token_env_var":"LOW_PRIORITY","env_http_headers":{"Authorization":"MIDDLE_PRIORITY"},"headers":{"Authorization":"Bearer explicit-private"}},"local":{"command":"echo","env_vars":["TOKEN"],"env":{"TOKEN":"explicit-private"}},"simple":{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${TOKEN}"}},"complex":{"command":"echo","args":["${workspaceFolder}/server.js"]}}}"#;
        let entries = collection(raw, "json", false, "").unwrap();
        let preview = preview("source".into(), "fingerprint".into(), entries, &[]);
        assert!(
            preview
                .servers
                .iter()
                .find(|s| s.key == "remote")
                .unwrap()
                .inputs
                .is_empty()
        );
        assert!(
            preview
                .servers
                .iter()
                .find(|s| s.key == "local")
                .unwrap()
                .inputs
                .is_empty()
        );
        assert_eq!(
            preview
                .servers
                .iter()
                .find(|s| s.key == "simple")
                .unwrap()
                .inputs[0]
                .variable,
            "TOKEN"
        );
        assert!(
            preview
                .servers
                .iter()
                .find(|s| s.key == "complex")
                .unwrap()
                .error
                .is_some()
        );
        let serialized = serde_json::to_string(&preview).unwrap();
        assert!(!serialized.contains("explicit-private"));
        assert_eq!(literal_reference("💫💫"), None);
    }

    #[test]
    fn cursor_environment_references_become_explicit_password_inputs() {
        let raw = r#"{"mcpServers":{"local":{"command":"echo","env":{"TOKEN":"${env:LOCAL_TOKEN}"}},"remote":{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${env:REMOTE_TOKEN}"}}}}"#;
        let mut entries = collection(raw, "json", false, "").unwrap();
        let mut local = entries.remove(0).result.unwrap();
        let mut remote = entries.remove(0).result.unwrap();
        assert_eq!(local.requirements[0].input.variable, "LOCAL_TOKEN");
        assert_eq!(local.requirements[0].input.key, "env:TOKEN");
        assert_eq!(remote.requirements[0].input.variable, "REMOTE_TOKEN");
        assert_eq!(remote.requirements[0].input.key, "header:authorization");
        assert!(local.env.as_ref().unwrap().is_empty());
        assert!(remote.headers.as_ref().unwrap().is_empty());
        assert!(local.fill_inputs(&BTreeMap::new()).is_err());
        local
            .fill_inputs(&BTreeMap::from([(
                "env:TOKEN".into(),
                "explicit-local".into(),
            )]))
            .unwrap();
        remote
            .fill_inputs(&BTreeMap::from([(
                "header:authorization".into(),
                "explicit-remote".into(),
            )]))
            .unwrap();
        assert_eq!(local.env.unwrap()["TOKEN"], "explicit-local");
        assert_eq!(
            remote.headers.unwrap()["Authorization"],
            "Bearer explicit-remote"
        );

        for raw in [
            r#"{"url":"https://example.test/mcp","headers":{"Authorization":"Bearer ${config:token}"}}"#,
            r#"{"command":"echo","env":{"TOKEN":"prefix-${env:TOKEN}"}}"#,
            r#"{"command":"echo","env":{"TOKEN":"${env:TOKEN:-fallback}"}}"#,
        ] {
            let wrapped = format!(r#"{{"mcpServers":{{"Example":{raw}}}}}"#);
            assert!(
                collection(&wrapped, "json", false, "")
                    .unwrap()
                    .remove(0)
                    .result
                    .is_err()
            );
        }
    }
    #[test]
    fn solar_workspace_arguments_are_preserved_and_reserved_env_is_not_imported() {
        let server = parse(
            r#"{"command":"echo","args":["--root={workspace}","${SOLAR_WORKSPACE}/src"],"env":{"SOLAR_WORKSPACE":"${SOLAR_WORKSPACE}"},"env_vars":["SOLAR_WORKSPACE"]}"#,
        );
        assert_eq!(
            server.args,
            vec!["--root={workspace}", "${SOLAR_WORKSPACE}/src"]
        );
        assert!(server.env.unwrap().is_empty());
        assert!(server.requirements.is_empty());
        assert!(!server.warnings.is_empty());
        for value in [
            "${SOLAR_WORKSPACE}/${UNKNOWN}",
            "${env:UNKNOWN}",
            "{{workspace}}",
        ] {
            let raw = serde_json::json!({"command":"echo", "args":[value]}).to_string();
            assert!(
                collection(&raw, "json", true, "Example")
                    .unwrap()
                    .remove(0)
                    .result
                    .is_err()
            );
        }
    }
}
