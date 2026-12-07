//! The accounting fields observed in Antigravity's conversation databases.
//! The rest of each message, including prompts and tool payloads, is ignored.
use chrono::{DateTime, Utc};
use prost::Message;

#[derive(Clone, PartialEq, Message)]
pub(super) struct Generation {
    #[prost(message, optional, tag = "1")]
    pub chat: Option<ChatModel>,
    #[prost(uint64, repeated, tag = "2")]
    pub steps: Vec<u64>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct ChatModel {
    #[prost(uint64, optional, tag = "3")]
    pub model_id: Option<u64>,
    #[prost(message, optional, tag = "4")]
    pub usage: Option<Counters>,
    #[prost(message, optional, tag = "9")]
    pub info: Option<GenerationInfo>,
    #[prost(message, repeated, tag = "17")]
    pub retries: Vec<Retry>,
    #[prost(string, optional, tag = "19")]
    pub model: Option<String>,
    #[prost(string, optional, tag = "21")]
    pub alternate_model: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct GenerationInfo {
    #[prost(message, optional, tag = "4")]
    pub timestamp: Option<Timestamp>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Step {
    #[prost(message, optional, tag = "1")]
    pub created: Option<Timestamp>,
    #[prost(message, optional, tag = "8")]
    pub completed: Option<Timestamp>,
    #[prost(message, optional, tag = "9")]
    pub usage: Option<Counters>,
    #[prost(uint64, optional, tag = "11")]
    pub model_id: Option<u64>,
    #[prost(message, optional, tag = "24")]
    pub model: Option<StepModel>,
    #[prost(message, repeated, tag = "28")]
    pub retries: Vec<Retry>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct StepModel {
    #[prost(uint64, optional, tag = "1")]
    pub model_id: Option<u64>,
    #[prost(uint64, optional, tag = "7")]
    pub provider: Option<u64>,
    #[prost(string, optional, tag = "8")]
    pub alternate_model: Option<String>,
    #[prost(string, optional, tag = "12")]
    pub model: Option<String>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Retry {
    #[prost(message, optional, tag = "2")]
    pub usage: Option<Counters>,
}

#[derive(Clone, PartialEq, Message)]
pub(super) struct Counters {
    #[prost(uint64, optional, tag = "1")]
    pub model_id: Option<u64>,
    #[prost(uint64, optional, tag = "2")]
    pub fresh: Option<u64>,
    #[prost(uint64, optional, tag = "3")]
    pub output: Option<u64>,
    #[prost(uint64, optional, tag = "4")]
    pub writes: Option<u64>,
    #[prost(uint64, optional, tag = "5")]
    pub cached: Option<u64>,
    #[prost(uint64, optional, tag = "6")]
    pub provider: Option<u64>,
    #[prost(string, optional, tag = "7")]
    pub message: Option<String>,
    #[prost(uint64, optional, tag = "9")]
    pub reasoning: Option<u64>,
    #[prost(uint64, optional, tag = "10")]
    pub visible: Option<u64>,
    #[prost(string, optional, tag = "11")]
    pub response: Option<String>,
    #[prost(string, optional, tag = "12")]
    pub provider_message: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Message)]
pub(super) struct Timestamp {
    #[prost(int64, tag = "1")]
    pub seconds: i64,
    #[prost(int32, tag = "2")]
    pub nanos: i32,
}

impl Timestamp {
    pub fn datetime(self) -> Option<DateTime<Utc>> {
        let nanos = u32::try_from(self.nanos).ok()?;
        if self.seconds <= 0 || nanos >= 1_000_000_000 {
            return None;
        }
        DateTime::from_timestamp(self.seconds, nanos)
    }
}
