mod worker;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use solar_relay_client::journal;
use solar_relay_client::{
    Relay, Trust, active_device, canonical_url, claim_url, identity, load_identity, next_revision,
    pin_trust, private_dir, read_record, read_trust,
};
use solar_relay_protocol::{Payload, PublicDevice, Role, Roster, TaskAction};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time;

#[derive(Parser)]
#[command(
    version,
    about = "Headless Solar Sprite worker and encrypted Relay client"
)]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "SOLAR_SPRITE_DATA_DIR",
        default_value = "/data"
    )]
    data_dir: PathBuf,
    #[arg(long, global = true, env = "SOLAR_SPRITE_RELAY_URL")]
    relay_url: Option<String>,
    #[arg(long, global = true, env = "SOLAR_SPRITE_TRANSPORT_URL")]
    transport_url: Option<String>,
    #[arg(long, global = true, env = "SOLAR_SPRITE_ALLOW_HTTP")]
    allow_http: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run one Solar Sprite and wait for the owner to enroll it.
    Run {
        #[arg(long, env = "SOLAR_SPRITE_TRUST_FILE")]
        trust_file: Option<PathBuf>,
    },
    /// Initialize a Sprite or client and print its public enrollment record.
    Init {
        #[arg(long, value_enum, default_value = "sprite")]
        role: NewRole,
    },
    /// Claim a Relay using its setup link. Use '-' to read from stdin.
    Claim {
        #[arg(default_value = "-")]
        setup_link: String,
    },
    /// Enroll a device using its public record, then print a pairing record.
    Invite { device: PathBuf },
    /// Save and pin a pairing record received from the Relay owner. Use '-' for stdin.
    Trust { pairing: PathBuf },
    /// Revoke a device previously enrolled on this Relay.
    Revoke { device_id: String },
    /// List the owner and owner-signed membership records.
    Peers,
    /// Check whether a Sprite can receive and answer encrypted requests.
    Ping { sprite: String },
    /// Request Sprite status and a page of a conversation's history.
    Status {
        sprite: String,
        #[arg(long)]
        conversation: Option<String>,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
    },
    /// List Sprite conversations and routine threads, with pagination.
    Threads {
        sprite: String,
        #[arg(long)]
        before: Option<String>,
        #[arg(long)]
        limit: Option<u16>,
    },
    /// Send a chat message and optional attachments.
    Send {
        sprite: String,
        /// Message text. Use '-' to read from stdin.
        #[arg(default_value = "")]
        text: String,
        #[arg(long)]
        conversation: Option<String>,
        #[arg(long = "file")]
        files: Vec<PathBuf>,
    },
    /// Answer a Sprite's tool approval.
    Approve {
        sprite: String,
        approval_id: String,
        #[arg(value_enum)]
        decision: Decision,
        /// Confirm you reviewed the exact risky command and its arguments in status.
        #[arg(long)]
        reviewed_command: bool,
    },
    /// Stop or resume a task running on a Sprite.
    Task {
        sprite: String,
        task_id: String,
        #[arg(value_enum)]
        action: Action,
    },
    /// Download an attachment from the specified conversation to a new file.
    Download {
        sprite: String,
        conversation: String,
        attachment_id: String,
        output: PathBuf,
    },
    /// Watch encrypted activity, chat updates and approvals.
    Watch,
}

#[derive(Clone, Copy, ValueEnum)]
enum NewRole {
    Client,
    Sprite,
}

#[derive(Clone, Copy, ValueEnum)]
enum Decision {
    Allow,
    Deny,
}

#[derive(Clone, Copy, ValueEnum)]
enum Action {
    Stop,
    Resume,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let data = private_dir(&cli.data_dir)?;
    let transport = cli.transport_url.as_deref();
    let http = cli.allow_http;
    let url = cli.relay_url.as_deref();
    let command = cli.command.unwrap_or_else(|| Command::Run {
        trust_file: std::env::var_os("SOLAR_SPRITE_TRUST_FILE").map(PathBuf::from),
    });
    match command {
        Command::Run { trust_file } => {
            worker::run(&data, url, transport, trust_file.as_deref(), http).await
        }
        Command::Init { role } => {
            let role = match role {
                NewRole::Client => Role::Client,
                NewRole::Sprite => Role::Sprite,
            };
            emit(identity(&data, role)?.public())
        }
        Command::Claim { setup_link } => {
            let input = if setup_link == "-" {
                read_stdin(4096)?
            } else {
                setup_link
            };
            let (audience, token) = claim_url(input.trim(), http)?;
            ensure!(
                url.map(|url| canonical_url(url, http))
                    .transpose()?
                    .is_none_or(|url| url == audience),
                "Setup link uses a different Relay URL"
            );
            if data.join("relay.json").exists() {
                ensure!(
                    read_trust(&data)?.audience == audience,
                    "This device is already paired to another Relay"
                );
            }
            let identity = identity(&data, Role::Owner)?;
            let trust = Trust {
                audience: audience.clone(),
                owner: identity.public().clone(),
            };
            let relay = Relay::new(identity, audience, transport, http)?;
            if relay.roster(&data, &trust).await.is_err() {
                relay.claim(token).await?;
            }
            relay.roster(&data, &trust).await?;
            pin_trust(&data, &trust, http)?;
            emit(&trust)
        }
        Command::Trust { pairing } => {
            let trust: Trust = read_record(&pairing)?;
            let identity = load_identity(&data)?;
            ensure!(
                identity.public().role != Role::Owner,
                "Use claim to set up a Relay owner"
            );
            ensure!(
                url.map(|url| canonical_url(url, http))
                    .transpose()?
                    .is_none_or(|url| url == trust.audience),
                "Pairing record uses a different Relay URL"
            );
            let relay = Relay::new(identity, trust.audience.clone(), transport, http)?;
            relay.roster(&data, &trust).await?;
            pin_trust(&data, &trust, http)?;
            emit(relay.identity.public())
        }
        command => {
            let trust = read_trust(&data).context("Pair this device first with claim or trust")?;
            ensure!(
                url.map(|url| canonical_url(url, http))
                    .transpose()?
                    .is_none_or(|url| url == trust.audience),
                "Configured Relay URL differs from the pinned owner record"
            );
            let relay = Relay::new(
                load_identity(&data)?,
                trust.audience.clone(),
                transport,
                http,
            )?;
            let roster = relay.roster(&data, &trust).await?;
            perform(command, &relay, &trust, &roster, &data).await
        }
    }
}

async fn perform(
    command: Command,
    relay: &Relay,
    trust: &Trust,
    roster: &Roster,
    data: &Path,
) -> Result<()> {
    match command {
        Command::Invite { device } => {
            ensure!(
                relay.identity.public().role == Role::Owner,
                "Only the owner can enroll devices"
            );
            let device: PublicDevice = read_record(&device)?;
            let revision = next_revision(roster, &device)?;
            if active_device(roster, &device.id) != Some(&device) {
                let membership =
                    relay
                        .identity
                        .membership(device, true, revision, &relay.audience)?;
                relay.post("/v1/members", &membership).await?;
            }
            emit(trust)?;
        }
        Command::Revoke { device_id } => {
            ensure!(
                relay.identity.public().role == Role::Owner,
                "Only the owner can revoke devices"
            );
            let device = roster
                .members
                .iter()
                .find(|entry| entry.device.id == device_id)
                .context("Unknown enrolled device")?;
            if device.active {
                let revision = next_revision(roster, &device.device)?;
                let membership = relay.identity.membership(
                    device.device.clone(),
                    false,
                    revision,
                    &relay.audience,
                )?;
                relay.post("/v1/members", &membership).await?;
            }
        }
        Command::Peers => emit(roster)?,
        Command::Watch => {
            ensure!(
                worker::is_client(relay.identity.public().role),
                "Use a paired client or the Relay owner"
            );
            let lock = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(data.join("client.lock"))?;
            lock.try_lock()
                .context("Another client command is already receiving from this data directory")?;
            loop {
                let roster = relay.roster(data, trust).await?;
                receive(relay, &roster, None).await?;
                time::sleep(Duration::from_secs(2)).await;
            }
        }
        command => {
            ensure!(
                worker::is_client(relay.identity.public().role),
                "Use a paired client or the Relay owner"
            );
            let lock = File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(data.join("client.lock"))?;
            lock.try_lock()
                .context("Another client command is already receiving from this data directory")?;
            let (target, payload, download) = match command {
                Command::Ping { sprite } => (sprite, Payload::Ping, None),
                Command::Status {
                    sprite,
                    conversation,
                    before,
                    limit,
                } => (
                    sprite,
                    Payload::Status {
                        conversation_id: conversation,
                        before,
                        limit,
                    },
                    None,
                ),
                Command::Threads {
                    sprite,
                    before,
                    limit,
                } => (sprite, Payload::Threads { before, limit }, None),
                Command::Send {
                    sprite,
                    text,
                    conversation,
                    files,
                } => {
                    let text = if text == "-" {
                        read_stdin(64_000)?
                    } else {
                        text
                    };
                    ensure!(
                        !text.trim().is_empty() || !files.is_empty(),
                        "Enter a message or attach a file"
                    );
                    ensure!(text.len() <= 64_000, "Message exceeds 64000 bytes");
                    let recipient = sprite_peer(roster, &sprite)?;
                    let attachment_transfers = upload(relay, recipient, files).await?;
                    (
                        sprite,
                        Payload::Chat {
                            text,
                            conversation_id: conversation,
                            recipient_sprite_id: None,
                            attachments: Vec::new(),
                            attachment_transfers,
                        },
                        None,
                    )
                }
                Command::Approve {
                    sprite,
                    approval_id,
                    decision,
                    reviewed_command,
                } => (
                    sprite,
                    Payload::Approval {
                        approval_id,
                        allow: matches!(decision, Decision::Allow),
                        reviewed_command: reviewed_command && matches!(decision, Decision::Allow),
                    },
                    None,
                ),
                Command::Task {
                    sprite,
                    task_id,
                    action,
                } => (
                    sprite,
                    Payload::Action {
                        task_id,
                        action: match action {
                            Action::Stop => TaskAction::Stop,
                            Action::Resume => TaskAction::Resume,
                        },
                    },
                    None,
                ),
                Command::Download {
                    sprite,
                    conversation,
                    attachment_id,
                    output,
                } => (
                    sprite,
                    Payload::AttachmentRequest {
                        conversation_id: conversation,
                        attachment_id,
                    },
                    Some(output),
                ),
                _ => unreachable!("Enrollment and activity commands are handled separately"),
            };
            let remote = sprite_peer(roster, &target)?;
            let envelope = relay.identity.seal(remote, &relay.audience, &payload)?;
            relay.post("/v1/messages", &envelope).await?;
            let result = time::timeout(Duration::from_secs(90), async {
                loop {
                    let roster = relay.roster(data, trust).await?;
                    if let Some(payload) =
                        receive(relay, &roster, Some((&target, &envelope.id))).await?
                    {
                        break Ok::<_, anyhow::Error>(payload);
                    }
                    time::sleep(Duration::from_millis(800)).await;
                }
            })
            .await
            .context(
                "Sprite response timed out. Check the conversation before repeating a command.",
            )??;
            match result {
                Payload::ChatResult {
                    error: Some(error), ..
                } => bail!("{error}"),
                Payload::File { name, data, .. } => {
                    let path =
                        download.context("No output path was selected for this attachment")?;
                    ensure!(
                        data.len() <= journal::FILE_MAX.div_ceil(3) * 4,
                        "Received attachment is too large"
                    );
                    let bytes = BASE64_URL_SAFE_NO_PAD.decode(&data)?;
                    ensure!(
                        bytes.len() <= journal::FILE_MAX,
                        "Received attachment is too large"
                    );
                    let mut options = OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(0o600);
                    }
                    options
                        .open(&path)
                        .context("Create the attachment output file")?
                        .write_all(&bytes)?;
                    emit(&serde_json::json!({"name":name,"bytes":bytes.len(),"output":path}))?;
                }
                payload => emit(&payload)?,
            }
        }
    }
    Ok(())
}

fn sprite_peer<'a>(roster: &'a Roster, id: &str) -> Result<&'a PublicDevice> {
    active_device(roster, id)
        .filter(|peer| peer.role == Role::Sprite)
        .context("Select an active Sprite device ID from peers")
}

async fn upload(
    relay: &Relay,
    recipient: &PublicDevice,
    paths: Vec<PathBuf>,
) -> Result<Vec<String>> {
    ensure!(paths.len() <= 8, "Attach at most eight files per message");
    let mut prepared = Vec::new();
    let mut total = 0usize;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .context("Choose a file with a UTF-8 filename")?
            .to_owned();
        let mut bytes = Vec::new();
        let file = File::open(path).context("Cannot open the attachment")?;
        ensure!(
            file.metadata()?.is_file(),
            "Choose a regular file as an attachment"
        );
        file.take(journal::FILE_MAX as u64 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            !bytes.is_empty() && bytes.len() <= journal::FILE_MAX,
            "Attachments must contain data and be at most 10 MiB each"
        );
        total = total.saturating_add(bytes.len());
        ensure!(
            total <= journal::TOTAL_MAX,
            "Attachments total more than 20 MiB"
        );
        prepared.push((name, bytes));
    }
    let mut transfers = Vec::new();
    for (name, bytes) in prepared {
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let total = bytes.len().div_ceil(journal::CHUNK_MAX) as u16;
        for (index, chunk) in bytes.chunks(journal::CHUNK_MAX).enumerate() {
            let part = Payload::FilePart {
                transfer_id: transfer_id.clone(),
                index: index as u16,
                total,
                name: name.clone(),
                data: BASE64_URL_SAFE_NO_PAD.encode(chunk),
            };
            let envelope = relay.identity.seal(recipient, &relay.audience, &part)?;
            relay.post("/v1/messages", &envelope).await?;
        }
        transfers.push(transfer_id);
    }
    Ok(transfers)
}

async fn receive(
    relay: &Relay,
    roster: &Roster,
    expected: Option<(&str, &str)>,
) -> Result<Option<Payload>> {
    for envelope in relay.inbox().await? {
        let sender = active_device(roster, &envelope.from).filter(|peer| peer.role == Role::Sprite);
        let payload =
            sender.and_then(|peer| relay.identity.open(&envelope, peer, &relay.audience).ok());
        if let Some(payload) = payload {
            if let Some((device, request)) = expected {
                if envelope.from == device && request_id(&payload) == Some(request) {
                    relay.ack(&envelope.id).await?;
                    return Ok(Some(payload));
                }
                // Keep stdout machine-readable for the current request. The
                // user still sees incoming events while waiting.
                emit_line(
                    io::stderr().lock(),
                    &serde_json::json!({"sprite":envelope.from,"payload":payload}),
                )?;
            } else {
                emit(&serde_json::json!({"sprite":envelope.from,"payload":payload}))?;
            }
        }
        relay.ack(&envelope.id).await?;
    }
    Ok(None)
}

fn request_id(payload: &Payload) -> Option<&str> {
    match payload {
        Payload::Pong { request_id } | Payload::ChatResult { request_id, .. } => Some(request_id),
        Payload::State { request_id, .. } | Payload::File { request_id, .. } => {
            request_id.as_deref()
        }
        _ => None,
    }
}

fn read_stdin(limit: usize) -> Result<String> {
    let mut input = String::new();
    io::stdin()
        .lock()
        .take(limit as u64 + 1)
        .read_to_string(&mut input)?;
    ensure!(input.len() <= limit, "Input exceeds its size limit");
    Ok(input)
}

fn emit(value: &impl Serialize) -> Result<()> {
    emit_line(io::stdout().lock(), value)
}

fn emit_line(mut output: impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut output, value)?;
    output.write_all(b"\n")?;
    output.flush()?;
    Ok(())
}

#[test]
fn approving_by_id_alone_does_not_confirm_command_review() {
    let mut args = vec!["solar-sprite", "approve", "sprite", "request", "allow"];
    for expected in [false, true] {
        let Some(Command::Approve {
            reviewed_command, ..
        }) = Cli::try_parse_from(&args).unwrap().command
        else {
            panic!("expected approve");
        };
        assert_eq!(reviewed_command, expected);
        args.push("--reviewed-command");
    }
}
