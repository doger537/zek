//! Provider-neutral model results and integer USD estimates.
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Answer {
    pub text: String,
    pub model: Option<String>,
    pub usage: Option<Usage>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Usage {
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    pub total_tokens: Option<u32>,
}

/// Amounts are integer micro-USD; rates are micro-USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub limit: u64,
    pub input_rate: u64,
    pub output_rate: u64,
    pub input_ceiling: u32,
}

impl Budget {
    pub fn valid(self) -> bool {
        self.limit > 0
            && self.limit <= 1_000_000_000
            && self.input_rate <= 1_000_000_000
            && self.output_rate <= 1_000_000_000
            && (1..=2_000_000).contains(&self.input_ceiling)
    }
    pub fn cost(self, input: u32, output: u32) -> u64 {
        (self.input_rate * u64::from(input)).div_ceil(1_000_000)
            + (self.output_rate * u64::from(output)).div_ceil(1_000_000)
    }
    pub fn reserve(self, limit: u32) -> u64 {
        self.cost(self.input_ceiling, limit)
    }
    pub fn reported_cost(self, usage: &Usage) -> Option<u64> {
        Some(self.cost(usage.prompt_tokens?, usage.completion_tokens?))
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct Meter {
    pub charged: u64,
    pub exact_estimates: u64,
    pub held: u64,
    pub requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    pub profile_id: Uuid,
    pub model: String,
    pub destination: String,
    pub budget: Budget,
    pub max_output_tokens: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub participants: Vec<Uuid>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Grant {
    pub id: Uuid,
    pub owner: Uuid,
    pub offer: Offer,
    pub charged: u64,
}
impl Grant {
    pub fn permits(&self, member: Uuid) -> bool {
        member == self.owner
            || self.offer.participants.is_empty()
            || self.offer.participants.contains(&member)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Job {
    pub id: Uuid,
    pub grant: Grant,
    pub requester: Uuid,
    pub prompt: String,
    pub output_limit: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum PoolAction {
    List,
    Publish {
        offer: Offer,
    },
    Revoke {
        grant_id: Uuid,
    },
    Submit {
        id: Uuid,
        grant_id: Uuid,
        prompt: String,
        output_limit: u32,
    },
    Inbox,
    Claim {
        id: Uuid,
        offer: Offer,
    },
    Cancel {
        id: Uuid,
    },
    Finish {
        id: Uuid,
        answer: Option<Answer>,
    },
    Poll {
        id: Uuid,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PoolReply {
    Listed {
        member: Uuid,
        grants: Vec<Grant>,
        participants: Vec<Participant>,
    },
    Published {
        grant: Grant,
    },
    Inbox {
        jobs: Vec<Job>,
    },
    Claimed {
        job: Job,
    },
    Pending,
    Finished {
        answer: Answer,
    },
    Failed,
    Accepted,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Participant {
    pub id: Uuid,
    pub name: String,
}
