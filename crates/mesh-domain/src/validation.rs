//! The one place each validation rule lives. Other crates call these; none
//! re-implements them. Numbers are frozen by `protocol.md` §5.

use serde_json::Value;

use crate::{AgentId, DomainError, MessageClass};

const MAX_SLUG_LEN: usize = 48;
const MAX_AGENT_KEY_LEN: usize = 120;
const MAX_BODY_BYTES: usize = 262_144;
const MAX_PAYLOAD_BYTES: usize = 65_536;

/// Derive an agent key from human-provided names. This is the only place that
/// formats an `agent_key`.
pub fn agent_key(name: &str, repo: &str) -> String {
    format!("{}@{}", slug(name), slug(repo))
}

/// Lowercase, map anything outside `[a-z0-9-]` to `-`, collapse repeats, trim
/// leading and trailing `-`. This is a derivation for display names, not a
/// validator: use `validate_slug` on values that must already be canonical.
pub fn slug(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars().flat_map(char::to_lowercase) {
        let mapped = if matches!(ch, 'a'..='z' | '0'..='9' | '-') {
            ch
        } else {
            '-'
        };
        if mapped == '-' {
            // Suppress leading and repeated separators here; trailing ones are
            // trimmed once at the end.
            if !out.is_empty() && !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(mapped);
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    out
}

/// `[a-z0-9-]{1,48}` — reject; never rewrite the input.
pub fn validate_slug(slug: &str) -> Result<(), DomainError> {
    if slug.is_empty() || slug.len() > MAX_SLUG_LEN {
        return Err(DomainError::InvalidSlug(slug.to_owned()));
    }
    if !slug
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(DomainError::InvalidSlug(slug.to_owned()));
    }
    Ok(())
}

const MIN_USERNAME_LEN: usize = 3;
const MAX_USERNAME_LEN: usize = 48;

/// `[a-z0-9-]{3,48}` — reject; never rewrite the input. This is the current
/// handle grammar for `usernames.username` (CR-001).
pub fn validate_username(u: &str) -> Result<(), DomainError> {
    if u.len() < MIN_USERNAME_LEN || u.len() > MAX_USERNAME_LEN {
        return Err(DomainError::InvalidKey(u.to_owned()));
    }
    if !u
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(DomainError::InvalidKey(u.to_owned()));
    }
    Ok(())
}

/// Derive the default username at registration: `slug(name)` + `-` + the
/// **last 4 alphanumeric characters of the session id**, lowercased.
/// Example (last 4 alnum of `ses_01M91NBD…48M4` => `48m4`):
/// `derive_username("Planner Bot", "ses_01M91NBD…48M4")` ends in `-48m4`.
/// The result is validated against `[a-z0-9-]{3,48}`. A session id with fewer
/// than 4 alphanumeric characters is rejected.
pub fn derive_username(name: &str, session_id: &str) -> Result<String, DomainError> {
    let alnum: Vec<char> = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if alnum.len() < 4 {
        return Err(DomainError::InvalidKey(
            "session id too short".to_owned(),
        ));
    }
    let tail: String = alnum[alnum.len() - 4..]
        .iter()
        .collect::<String>()
        .to_lowercase();
    let derived = format!("{}-{}", slug(name), tail);
    validate_username(&derived)?;
    Ok(derived)
}

/// `slug(name)@slug(repo)` must stay within 120 bytes.
pub fn validate_agent_key(key: &str) -> Result<(), DomainError> {
    if key.is_empty() || key.len() > MAX_AGENT_KEY_LEN {
        return Err(DomainError::InvalidKey(key.to_owned()));
    }
    Ok(())
}

/// UTF-8 bytes after JSON decode, before storage: at most 256 KiB.
pub fn validate_body_size(body: &str) -> Result<(), DomainError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(DomainError::TooLarge {
            what: "body".to_owned(),
            limit: MAX_BODY_BYTES,
        });
    }
    Ok(())
}

/// UTF-8 bytes after JSON decode, before storage: at most 64 KiB.
pub fn validate_payload_size(value: &Value) -> Result<(), DomainError> {
    let bytes = serde_json::to_vec(value)
        .map_err(|err| DomainError::Decode(format!("cannot encode payload: {err}")))?;
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(DomainError::TooLarge {
            what: "payload".to_owned(),
            limit: MAX_PAYLOAD_BYTES,
        });
    }
    Ok(())
}

/// The class↔target table in `protocol.md` §2 (WP-M12).
///
/// - Every message requires a valid `channel` slug.
/// - `dm` requires a non-empty, duplicate-free `recipients` list.
/// - `broadcast` forbids `recipients`; payload is optional.
/// - `notification` forbids `recipients` and requires a payload.
pub fn validate_class_target(
    class: MessageClass,
    channel: &str,
    recipients: &[AgentId],
    payload: Option<&Value>,
) -> Result<(), DomainError> {
    validate_slug(channel)?;
    match class {
        MessageClass::Dm => {
            if recipients.is_empty() {
                return Err(DomainError::InvalidTarget(
                    "dm requires at least one recipient".to_owned(),
                ));
            }
            for (i, recipient) in recipients.iter().enumerate() {
                if recipients[..i].contains(recipient) {
                    return Err(DomainError::InvalidTarget(
                        "dm recipients must be unique".to_owned(),
                    ));
                }
            }
        }
        MessageClass::Broadcast => {
            if !recipients.is_empty() {
                return Err(DomainError::InvalidTarget(
                    "broadcast forbids recipients".to_owned(),
                ));
            }
        }
        MessageClass::Notification => {
            if !recipients.is_empty() {
                return Err(DomainError::InvalidTarget(
                    "notification forbids recipients".to_owned(),
                ));
            }
            if payload.is_none() {
                return Err(DomainError::InvalidTarget(
                    "notification requires payload".to_owned(),
                ));
            }
        }
    }
    Ok(())
}
