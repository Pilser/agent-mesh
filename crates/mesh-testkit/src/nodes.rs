//! WP-M08 — shared builders for stores, envelopes, agents, channels, and the
//! real `mesh-server` `Server` used by the HTTP and delivery scenarios.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use mesh_domain::{
    AgentId, AgentProfile, AgentStatus, Channel, ChannelId, Envelope, MessageClass, NodeId, Sender,
};
use mesh_opencode::DeliveryClient;
use mesh_server::{Server, ServerConfig};
use mesh_store::MeshStore;
use mesh_sync::Syncer;
use tokio::task::JoinHandle;

use crate::tempdir::TempDir;

/// Open a `MeshStore` at `<dir>/<name>` (one connection, real Turso replica).
pub async fn open_store(dir: &TempDir, name: &str) -> MeshStore {
    MeshStore::open(&dir.child(name)).await.expect("open store")
}

/// A minimal agent profile. `session_id` is non-empty so delivery would be
/// possible if the node_id matched (the D-1 checks rely on that distinction).
pub fn agent(id: &AgentId, node: &NodeId, key: &str) -> AgentProfile {
    let now = Utc::now();
    AgentProfile {
        agent_id: id.clone(),
        agent_key: key.to_owned(),
        username: format!("agent-{}", &id.as_str()[..4.min(id.as_str().len())]),
        node_id: node.clone(),
        session_id: "ses_1".to_owned(),
        directory: "/tmp".to_owned(),
        repo: "repo".to_owned(),
        name: id.as_str().to_owned(),
        model: None,
        description: String::new(),
        capabilities: Vec::new(),
        status: AgentStatus::Active,
        last_seen: now,
        updated_at: now,
    }
}

/// A channel whose creator is `creator`; the creator subscription is written by
/// `apply_local_channel`.
pub fn channel(slug: &str, creator: &AgentId, _node: &NodeId) -> Channel {
    let now = Utc::now();
    Channel {
        id: ChannelId::mint(),
        slug: slug.to_owned(),
        name: slug.to_owned(),
        description: "d".to_owned(),
        rules: String::new(),
        creator_agent: creator.clone(),
        created_at: now,
        archived: false,
        deleted: false,
        updated_at: now,
    }
}

/// A message envelope minted by `node` on behalf of `sender`.
pub fn envelope_msg(
    node: &NodeId,
    sender: &AgentId,
    class: MessageClass,
    channel: &str,
    recipients: Vec<AgentId>,
) -> Envelope {
    Envelope {
        id: mesh_domain::MsgId::mint(),
        class,
        channel: channel.to_owned(),
        recipients,
        sender: Sender {
            agent_id: sender.clone(),
            agent_key: "k@r".to_owned(),
            node_id: node.clone(),
            username: "agent".to_owned(),
            name: "Agent".to_owned(),
            repo: "r".to_owned(),
            node_name: "node".to_owned(),
        },
        body: "hello".to_owned(),
        payload: None,
        silent: false,
        created_at: Utc::now(),
        origin_node: node.clone(),
    }
}

/// A running real `mesh-server` `Server` on ephemeral loopback ports.
pub struct LiveServer {
    pub local_port: u16,
    pub peer_port: u16,
    handle: JoinHandle<()>,
}

impl LiveServer {
    pub fn local_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.local_port)
    }
    pub fn peer_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.peer_port)
    }
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

/// Grab an ephemeral loopback port by binding and releasing a listener.
pub async fn reserve_port() -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("reserve port");
    let p = l.local_addr().expect("port").port();
    drop(l);
    p
}

/// Block until a loopback listener accepts TCP (startup race guard).
pub async fn wait_tcp(addr: std::net::SocketAddr) {
    for _ in 0..100 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Boot a real `Server` on two ephemeral loopback ports with `secret` as the
/// peer bearer. The delivery worker tick is made very long so it does not fire
/// during an assertion.
pub async fn boot_server(store: MeshStore, secret: &str) -> LiveServer {
    let local = reserve_port().await;
    let peer = reserve_port().await;
    let syncer: Arc<Syncer> = Arc::new(Syncer::new(store.clone(), secret.to_owned()));
    let cfg = ServerConfig {
        local_bind: format!("127.0.0.1:{local}").parse().expect("local bind"),
        peer_bind: Some(format!("127.0.0.1:{peer}").parse().expect("peer bind")),
        secret: Some(secret.to_owned()),
        ui_dir: std::path::PathBuf::from("/nonexistent-ui"),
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
    let laddr = format!("127.0.0.1:{local}").parse().expect("local addr");
    wait_tcp(laddr).await;
    LiveServer {
        local_port: local,
        peer_port: peer,
        handle,
    }
}

/// POST JSON, return `(status, body)`.
pub async fn post_json(
    client: &reqwest::Client,
    url: &str,
    body: serde_json::Value,
) -> (u16, serde_json::Value) {
    let resp = client
        .post(url)
        .json(&body)
        .send()
        .await
        .expect("http post");
    let status = resp.status().as_u16();
    let val = resp
        .json::<serde_json::Value>()
        .await
        .unwrap_or(serde_json::Value::Null);
    (status, val)
}

/// GET, optionally with a bearer header. Returns `(status, body)`.
pub async fn get_with_auth(
    client: &reqwest::Client,
    url: &str,
    auth: Option<&str>,
) -> (u16, serde_json::Value) {
    let mut r = client.get(url);
    if let Some(a) = auth {
        r = r.header("Authorization", a);
    }
    let resp = r.send().await.expect("http get");
    let status = resp.status().as_u16();
    let val = resp
        .json::<serde_json::Value>()
        .await
        .unwrap_or(serde_json::Value::Null);
    (status, val)
}
