//! WP-M09 host detection + local node-profile construction (mesh-app).
//!
//! Detection is unprivileged and best-effort: every failure yields `""` and
//! never blocks init/serve (WP-M09 decision 3). The pure construction logic
//! (`local_profile_with` / `local_profile`) lives here so it can be unit-tested
//! without touching the host.

use chrono::{DateTime, Utc};
use mesh_domain::{NodeId, NodeProfile};
use mesh_store::{MeshStore, StoreError};

/// Detected hostname: env `HOSTNAME` (non-empty) → `hostname` crate →
/// `/etc/hostname` → `""`.
pub fn hostname() -> String {
    if let Ok(v) = std::env::var("HOSTNAME") {
        let v = v.trim().to_owned();
        if !v.is_empty() {
            return v;
        }
    }
    if let Ok(os) = ::hostname::get() {
        let v = os.to_string_lossy().trim().to_owned();
        if !v.is_empty() {
            return v;
        }
    }
    if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
        if let Some(first) = text.lines().next() {
            let v = first.trim().to_owned();
            if !v.is_empty() {
                return v;
            }
        }
    }
    String::new()
}

/// Detected OS user: env `USER` → env `LOGNAME` → `whoami` crate → `""`.
pub fn os_user() -> String {
    for key in ["USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(key) {
            let v = v.trim().to_owned();
            if !v.is_empty() {
                return v;
            }
        }
    }
    ::whoami::username().trim().to_owned()
}

/// Build the local node's profile from the existing row (if any) and freshly
/// detected host fields. Pure apart from detection (see `local_profile_with`).
pub fn local_profile(
    node_id: NodeId,
    existing: Option<&NodeProfile>,
    now: DateTime<Utc>,
) -> NodeProfile {
    let detected_hostname = hostname();
    let detected_os_user = os_user();
    local_profile_with(node_id, existing, now, &detected_hostname, &detected_os_user)
}

/// Pure core of [`local_profile`] with detection injected for tests.
///
/// invariant: N-2 — `name` preserves a human-set (non-empty) existing name and
/// only pre-fills from the detected hostname while blank; `description` is
/// preserved verbatim (blank allowed); `hostname`/`os_user` are always the
/// freshly detected values.
pub fn local_profile_with(
    node_id: NodeId,
    existing: Option<&NodeProfile>,
    now: DateTime<Utc>,
    detected_hostname: &str,
    detected_os_user: &str,
) -> NodeProfile {
    let (name, description) = match existing {
        Some(e) => {
            let name = if e.name.is_empty() {
                detected_hostname.to_owned()
            } else {
                e.name.clone()
            };
            (name, e.description.clone())
        }
        None => (detected_hostname.to_owned(), String::new()),
    };
    NodeProfile {
        node_id,
        name,
        description,
        hostname: detected_hostname.to_owned(),
        os_user: detected_os_user.to_owned(),
        updated_at: now,
    }
}

/// Ensure the local node's profile row exists and reflects this host.
///
/// Reads the current profile, computes the candidate via [`local_profile`],
/// and applies it via `apply_local_node` only when `name`/`description`/
/// `hostname`/`os_user` actually changed — so a routine reboot writes no op
/// churn (invariant N-2: detection never overwrites a human name/description).
/// Returns the computed profile either way (callers may mirror it to disk).
pub async fn ensure_node_profile(store: &MeshStore) -> Result<NodeProfile, StoreError> {
    let local = store.node_id();
    let existing = store.get_node(&local).await?;
    let profile = local_profile(local.clone(), existing.as_ref(), Utc::now());
    let changed = match &existing {
        None => true,
        Some(e) => {
            e.name != profile.name
                || e.description != profile.description
                || e.hostname != profile.hostname
                || e.os_user != profile.os_user
        }
    };
    if changed {
        store.apply_local_node(&profile).await?;
        tracing::info!(
            node = %local.as_str(),
            name = %profile.name,
            hostname = %profile.hostname,
            os_user = %profile.os_user,
            "node profile ensured"
        );
    } else {
        tracing::debug!(node = %local.as_str(), "node profile unchanged");
    }
    Ok(profile)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn existing(name: &str, description: &str) -> NodeProfile {
        NodeProfile {
            node_id: NodeId::new("node-1"),
            name: name.to_owned(),
            description: description.to_owned(),
            hostname: "old-host".to_owned(),
            os_user: "old-user".to_owned(),
            updated_at: Utc::now(),
        }
    }

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    // invariant: N-2 — blank name pre-fills from the detected hostname.
    #[test]
    fn blank_name_prefills_from_hostname() {
        let e = existing("", "keep me");
        let p = local_profile_with(
            NodeId::new("node-1"),
            Some(&e),
            now(),
            "detected-host",
            "detected-user",
        );
        assert_eq!(p.name, "detected-host");
        assert_eq!(p.description, "keep me");
        assert_eq!(p.hostname, "detected-host");
        assert_eq!(p.os_user, "detected-user");
    }

    // invariant: N-2 — a human-set name is never overwritten by detection,
    // while hostname/os_user still refresh.
    #[test]
    fn human_name_preserved() {
        let e = existing("my box", "desc");
        let p = local_profile_with(
            NodeId::new("node-1"),
            Some(&e),
            now(),
            "detected-host",
            "detected-user",
        );
        assert_eq!(p.name, "my box");
        assert_eq!(p.description, "desc");
        assert_eq!(p.hostname, "detected-host");
        assert_eq!(p.os_user, "detected-user");
    }

    // invariant: N-2 — description is preserved (including blank), and a
    // first-boot profile (no existing row) starts blank apart from detection.
    #[test]
    fn description_preserved_and_first_boot() {
        let e = existing("named", "");
        let p = local_profile_with(
            NodeId::new("node-1"),
            Some(&e),
            now(),
            "h",
            "u",
        );
        assert_eq!(p.description, "");

        let first = local_profile_with(NodeId::new("node-1"), None, now(), "h", "u");
        assert_eq!(first.name, "h");
        assert_eq!(first.description, "");
        assert_eq!(first.hostname, "h");
        assert_eq!(first.os_user, "u");
    }

    // invariant: N-2 — when detection finds no hostname, the name stays blank
    // (blank is always allowed; display falls back to the short node id).
    #[test]
    fn blank_hostname_yields_blank_name() {
        let first = local_profile_with(NodeId::new("node-1"), None, now(), "", "");
        assert_eq!(first.name, "");
        assert_eq!(first.hostname, "");
        assert_eq!(first.os_user, "");

        let e = existing("", "");
        let p = local_profile_with(NodeId::new("node-1"), Some(&e), now(), "", "");
        assert_eq!(p.name, "");
    }
}
