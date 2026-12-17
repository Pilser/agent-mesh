//! Shared helpers for WP-M12 integration tests.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, Utc};
use mesh_domain::{
    AgentId, AgentProfile, AgentStatus, Channel, ChannelId, Envelope, MessageClass, MsgId, NodeId,
};
use mesh_opencode::DeliveryClient;
use mesh_server::{Server, ServerConfig};
use mesh_store::MeshStore;
use mesh_sync::Syncer;
use serde_json::{json, Value};
use tokio::task::JoinHandle;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut d = std::env::temp_dir();
    d.push(format!(
        "mesh-server-wp12-{tag}-{}-{}",
        std::process::id(),
        n
    ));
    d
}

pub async fn open_store(tag: &str) -> MeshStore {
    let dir = temp_dir(tag);
    MeshStore::open(&dir.join("db.sqlite")).await.unwrap()
}

pub async fn agent(store: &MeshStore, username: &str, node: &NodeId) -> AgentProfile {
    let now = Utc::now();
    let id = AgentId::mint();
    let profile = AgentProfile {
        agent_id: id.clone(),
        agent_key: format!("{username}@repo"),
        username: username.to_owned(),
        node_id: node.clone(),
        session_id: format!("ses_{username}"),
        directory: "/tmp".to_owned(),
        repo: "repo".to_owned(),
        name: username.to_owned(),
        model: None,
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        last_seen: now,
        updated_at: now,
    };
    store.apply_local_agent(&profile).await.unwrap();
    profile
}

pub async fn channel(store: &MeshStore, slug: &str, creator: &AgentId) -> Channel {
    channel_with_rules(store, slug, creator, "").await
}

pub async fn channel_with_rules(
    store: &MeshStore,
    slug: &str,
    creator: &AgentId,
    rules: &str,
) -> Channel {
    let now = Utc::now();
    let ch = Channel {
        id: ChannelId::mint(),
        slug: slug.to_owned(),
        name: slug.to_owned(),
        description: format!("{slug} channel"),
        rules: rules.to_owned(),
        creator_agent: creator.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    };
    store.apply_local_channel(&ch).await.unwrap();
    ch
}

pub async fn subscribe(store: &MeshStore, agent_id: &AgentId, ch: &Channel) {
    store
        .apply_local_subscription(agent_id, &ch.id)
        .await
        .unwrap();
}

pub struct Live {
    pub url: String,
    pub handle: JoinHandle<()>,
}

pub async fn boot(store: MeshStore) -> Live {
    fn port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }
    let local = port();
    let peer = port();
    let syncer = std::sync::Arc::new(Syncer::new(store.clone(), "sec".to_owned()));
    let cfg = ServerConfig {
        local_bind: format!("127.0.0.1:{local}").parse().unwrap(),
        peer_bind: Some(format!("127.0.0.1:{peer}").parse().unwrap()),
        secret: Some("sec".to_owned()),
        ui_dir: PathBuf::from("/nonexistent-ui"),
        delivery_tick: Duration::from_secs(3600),
        opencode_port: 4096,
        opencode_port_explicit: false,
        opencode_username: "opencode".to_owned(),
        opencode_password: None,
        opencode_password_explicit: false,
        opencode_bin: None,
        wake_enabled: false,
        wake_only_from: Vec::new(),
        wake_classes: vec!["dm".to_owned()],
        wake_max_concurrent: 2,
        wake_cooldown: 30,
        interrupt_only_from: Vec::new(),
        interrupt_require_reason: false,
        spawn_enabled: false,
        spawn_only_from: Vec::new(),
        spawn_max_concurrent: 2,
    };
    let server = Server::new(store, syncer, DeliveryClient::new(), cfg);
    let handle = tokio::spawn(async move {
        let _ = server.run().await;
    });
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(format!("127.0.0.1:{local}"))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Live {
        url: format!("http://127.0.0.1:{local}"),
        handle,
    }
}

pub async fn get(client: &reqwest::Client, url: &str, who: Option<&AgentId>) -> (u16, Value) {
    let mut req = client.get(url);
    if let Some(a) = who {
        req = req.header("X-Agent-Id", a.as_str());
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

pub async fn post(
    client: &reqwest::Client,
    url: &str,
    who: Option<&AgentId>,
    body: Value,
) -> (u16, Value) {
    let mut req = client.post(url).json(&body);
    if let Some(a) = who {
        req = req.header("X-Agent-Id", a.as_str());
    }
    let resp = req.send().await.unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

pub fn msg_env(
    class: MessageClass,
    channel: &str,
    recipients: Vec<AgentId>,
    sender: &AgentProfile,
    created_at: DateTime<Utc>,
) -> Envelope {
    Envelope {
        id: MsgId::mint(),
        class,
        channel: channel.to_owned(),
        recipients,
        sender: mesh_domain::Sender {
            agent_id: sender.agent_id.clone(),
            agent_key: sender.agent_key.clone(),
            node_id: sender.node_id.clone(),
            username: sender.username.clone(),
            name: sender.name.clone(),
            repo: sender.repo.clone(),
            node_name: String::new(),
        },
        body: "history".to_owned(),
        payload: None,
        silent: false,
        created_at,
        origin_node: sender.node_id.clone(),
    }
}
