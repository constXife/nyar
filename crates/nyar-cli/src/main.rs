use clap::{Parser, Subcommand};
use nyar_client::NyarClient;
use nyar_core::{
    ActorRef, CardAction, CardMetric, CardPhase, CardStatus, ChannelKind, EntityId, MessageContent,
    PhaseState,
};
use nyar_protocol::{
    CreateChannelRequest, ExecuteCardActionRequest, SendMessageRequest, UpsertCardRequest,
};

#[derive(Debug, Parser)]
#[command(name = "nyar", about = "Ops, CI/CD & admin CLI for nyar")]
struct Cli {
    /// Base URL of nyar-server.
    #[arg(long, default_value = "http://127.0.0.1:8080", global = true)]
    server: String,

    /// Workspace slug (defaults to the first workspace on the server).
    #[arg(long, global = true)]
    workspace: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Create a channel (text, forum, or voice).
    ChannelCreate {
        name: String,
        #[arg(long, default_value = "text")]
        kind: String,
    },
    /// Send a one-shot message from CI/scripts/bots.
    Send {
        #[arg(long, default_value = "general")]
        channel: String,
        #[arg(long, default_value = "ci-bot")]
        author: String,
        body: String,
    },
    /// Idempotently upsert a LiveCard (deploys, ICM, alerts).
    CardUpsert {
        #[arg(long, default_value = "deploy:payments:v1.42")]
        key: String,
        #[arg(long, default_value = "Payments v1.42 Canary")]
        title: String,
        #[arg(long, default_value = "running")]
        status: String,
        #[arg(long, default_value = "general")]
        channel: String,
    },
    /// Print a sample LiveCard JSON payload.
    CardSample {
        #[arg(long, default_value = "deploy:payments:v1.42")]
        key: String,
        #[arg(long, default_value = "Payments v1.42 Canary")]
        title: String,
    },
    /// Search plaintext messages in a workspace.
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Execute a LiveCard action button with CAS version check.
    CardAction {
        #[arg(long)]
        key: String,
        #[arg(long)]
        action: String,
        #[arg(long)]
        expected_version: u64,
    },
    /// Push a smart-home / homelab device event (e.g. from Home Assistant or MQTT script).
    HomeEvent {
        #[arg(long)]
        device: String,
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "running")]
        status: String,
        #[arg(long, default_value = "general")]
        channel: String,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let client = NyarClient::new(cli.server);

    match cli.command {
        Commands::ChannelCreate { name, kind } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let kind = match kind.as_str() {
                "text" => ChannelKind::Text,
                "forum" => ChannelKind::Forum,
                "voice" => ChannelKind::Voice,
                other => return Err(format!("unknown channel kind: {other}").into()),
            };
            let ch = client
                .create_channel(
                    ws_id,
                    CreateChannelRequest {
                        name,
                        kind,
                        encrypted: false,
                    },
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&ch)?);
        }
        Commands::Send {
            channel,
            author,
            body,
        } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let ch = resolve_channel(&client, ws_id, &channel).await?;
            let msg = client
                .send_message(
                    ws_id,
                    ch.id,
                    SendMessageRequest {
                        author: ActorRef::ephemeral_user(author),
                        content: MessageContent::plaintext(body),
                        thread_id: None,
                        client_nonce: None,
                    },
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&msg)?);
        }
        Commands::CardUpsert {
            key,
            title,
            status,
            channel,
        } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let ch = resolve_channel(&client, ws_id, &channel).await?;
            let status = parse_status(&status)?;
            let req = sample_card(ch.id, key, title, status);
            let resp = client.upsert_card(ws_id, req).await?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
        }
        Commands::CardSample { key, title } => {
            let req = sample_card(EntityId::now(), key, title, CardStatus::Running);
            println!("{}", serde_json::to_string_pretty(&req)?);
        }
        Commands::Search { query, limit } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let page = client
                .search(ws_id, &query, nyar_core::SearchSort::Newest, limit, 0)
                .await?;
            println!("{}", serde_json::to_string_pretty(&page)?);
        }
        Commands::CardAction {
            key,
            action,
            expected_version,
        } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let cb = client
                .execute_card_action(
                    ws_id,
                    &key,
                    ExecuteCardActionRequest {
                        action_id: action,
                        expected_version,
                        execution_id: None,
                    },
                )
                .await?;
            println!("{}", serde_json::to_string_pretty(&cb)?);
        }
        Commands::HomeEvent {
            device,
            title,
            status,
            channel,
        } => {
            let ws_id = resolve_workspace(&client, cli.workspace.as_deref()).await?;
            let ch = resolve_channel(&client, ws_id, &channel).await?;
            let status = parse_status(&status)?;
            let req = UpsertCardRequest {
                entity_key: format!("home:{device}"),
                channel_id: ch.id,
                title,
                status,
                phases: vec![],
                metrics: vec![],
                actions: vec![CardAction {
                    id: "ack".into(),
                    label: "Acknowledge".into(),
                    require_confirm: false,
                    required_role: None,
                }],
                pinned: matches!(status, CardStatus::Failed | CardStatus::Degraded),
            };
            let resp = client.upsert_card(ws_id, req).await?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
        }
    }

    Ok(())
}

async fn resolve_workspace(
    client: &NyarClient,
    slug: Option<&str>,
) -> Result<EntityId, Box<dyn std::error::Error>> {
    let workspaces = client.list_workspaces().await?;
    let ws = match slug {
        Some(target) => workspaces
            .into_iter()
            .find(|w| w.slug == target)
            .ok_or_else(|| format!("workspace '{target}' not found"))?,
        None => workspaces
            .into_iter()
            .next()
            .ok_or("no workspaces found on server")?,
    };
    Ok(ws.id)
}

async fn resolve_channel(
    client: &NyarClient,
    workspace_id: EntityId,
    name: &str,
) -> Result<nyar_core::Channel, Box<dyn std::error::Error>> {
    let channels = client.list_channels(workspace_id).await?;
    channels
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| format!("channel #{name} not found").into())
}

fn parse_status(s: &str) -> Result<CardStatus, Box<dyn std::error::Error>> {
    match s {
        "pending" => Ok(CardStatus::Pending),
        "running" => Ok(CardStatus::Running),
        "degraded" => Ok(CardStatus::Degraded),
        "succeeded" => Ok(CardStatus::Succeeded),
        "failed" => Ok(CardStatus::Failed),
        "cancelled" => Ok(CardStatus::Cancelled),
        other => Err(format!("unknown status: {other}").into()),
    }
}

fn sample_card(
    channel_id: EntityId,
    entity_key: String,
    title: String,
    status: CardStatus,
) -> UpsertCardRequest {
    UpsertCardRequest {
        entity_key,
        channel_id,
        title,
        status,
        phases: vec![
            CardPhase {
                key: "build".into(),
                label: "Build".into(),
                state: PhaseState::Done,
                detail: None,
            },
            CardPhase {
                key: "canary-50".into(),
                label: "Canary 50%".into(),
                state: match status {
                    CardStatus::Failed => PhaseState::Failed,
                    CardStatus::Succeeded => PhaseState::Done,
                    CardStatus::Degraded => PhaseState::Warning,
                    _ => PhaseState::Active,
                },
                detail: Some("err 0.01%".into()),
            },
            CardPhase {
                key: "prod-100".into(),
                label: "Prod 100%".into(),
                state: match status {
                    CardStatus::Succeeded => PhaseState::Done,
                    _ => PhaseState::Pending,
                },
                detail: None,
            },
        ],
        metrics: vec![
            CardMetric {
                label: "p99".into(),
                value: "118".into(),
                unit: Some("ms".into()),
            },
            CardMetric {
                label: "err".into(),
                value: "0.01".into(),
                unit: Some("%".into()),
            },
        ],
        actions: vec![],
        pinned: true,
    }
}
