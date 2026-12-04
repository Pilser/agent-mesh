//! Delivery states recorded by the store. Render-independent.

use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::DomainError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DeliveryState {
    Queued,
    Retrying,
    Admitted,
    #[serde(rename = "dead-lettered")]
    DeadLettered,
    Skipped,
}

impl DeliveryState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Retrying => "retrying",
            Self::Admitted => "admitted",
            Self::DeadLettered => "dead-lettered",
            Self::Skipped => "skipped",
        }
    }
}

impl FromStr for DeliveryState {
    type Err = DomainError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "queued" => Ok(Self::Queued),
            "retrying" => Ok(Self::Retrying),
            "admitted" => Ok(Self::Admitted),
            "dead-lettered" => Ok(Self::DeadLettered),
            "skipped" => Ok(Self::Skipped),
            other => Err(DomainError::Decode(format!(
                "unknown delivery state: {other}"
            ))),
        }
    }
}
