//! WP-M04 — the peer descriptor.

use mesh_domain::NodeId;

/// A remote node this node syncs against. One entry per mesh peer (full mesh,
/// no hub). The peer table is shared with the `/api/peers` surface.
#[derive(Debug, Clone)]
pub struct Peer {
    /// The peer's stable identity (its `MESH` node id).
    pub node_id: NodeId,
    /// Base URL, e.g. `http://100.x.y.z:4098` (Tailscale peer API).
    pub addr: String,
    /// Whether this peer participates in the sync loop.
    pub enabled: bool,
}

impl Peer {
    /// Base URL with trailing slashes stripped so route concatenation is safe.
    pub(crate) fn base_url(&self) -> String {
        self.addr.trim_end_matches('/').to_string()
    }
}
