//! Opaque id newtypes.
//!
//! No other module formats a `msg_`, `op_`, `chan_`, `ses_`, uuid id, or agent key.

use std::fmt;
use std::str::FromStr;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use ulid::{Generator, Ulid};

use crate::DomainError;

macro_rules! opaque_id {
    ($name:ident) => {
        #[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// Wrap an existing id string verbatim (no normalization).
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            /// Parse an id from a string. Ids are opaque, so parsing never
            /// rewrites or rejects the input; structural checks live elsewhere.
            pub fn from_str(value: &str) -> Result<Self, DomainError> {
                Ok(Self(value.to_owned()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl FromStr for $name {
            type Err = DomainError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Ok(Self(value.to_owned()))
            }
        }
    };
}

opaque_id!(NodeId);
opaque_id!(AgentId);
opaque_id!(MsgId);
opaque_id!(OpId);
opaque_id!(ChannelId);
opaque_id!(SessionId);

/// Process-wide generator: monotonic even inside a single millisecond.
static ULID_GEN: Mutex<Generator> = Mutex::new(Generator::new());

fn mint_ulid() -> Ulid {
    match ULID_GEN.lock() {
        Ok(mut gen) => match gen.generate() {
            Ok(id) => id,
            // Only possible on 80-bit entropy overflow; fall back to a fresh id.
            Err(_) => Ulid::new(),
        },
        // A poisoned lock cannot leave a partially written id; fall back.
        Err(_) => Ulid::new(),
    }
}

impl NodeId {
    /// UUIDv4, generated once at `mesh node init`.
    pub fn mint() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl AgentId {
    /// UUIDv4, assigned at first registration on the hosting node.
    pub fn mint() -> Self {
        Self(uuid::Uuid::new_v4().to_string())
    }
}

impl MsgId {
    /// Time-sortable `"msg_" + ULID`.
    pub fn mint() -> Self {
        Self(format!("msg_{}", mint_ulid()))
    }
}

impl OpId {
    /// Time-sortable `"op_" + ULID`.
    pub fn mint() -> Self {
        Self(format!("op_{}", mint_ulid()))
    }
}

impl ChannelId {
    /// Time-sortable `"chan_" + ULID`.
    pub fn mint() -> Self {
        Self(format!("chan_{}", mint_ulid()))
    }
}

impl SessionId {
    /// Time-sortable `"ses_" + ULID`, for mesh-minted OpenCode session ids (SP-1).
    pub fn mint() -> Self {
        Self(format!("ses_{}", mint_ulid()))
    }
}
