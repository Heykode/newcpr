use chrono::{DateTime, Utc};

/// Separates monitor dimensions from retired, incompatible learning records.
pub const MONITOR_LEARNING_PREFIX: &str = "monitor-v3:";

pub const MONITOR_MIN_PERCENT_DELTA: f64 = 20.0;
pub const MONITOR_MAX_BASELINE_PERCENT: f64 = 80.0;

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaLearningObservation {
    pub account_id: String,
    pub provider_kind: String,
    pub plan_type: String,
    pub window_key: String,
    pub window_minutes: i32,
    pub used_percent: f64,
    pub reset_at: DateTime<Utc>,
    pub observed_at: DateTime<Utc>,
    pub observed_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaLearningEstimate {
    pub account_id: String,
    pub window_key: String,
    pub window_minutes: i32,
    pub effective_limit_usd: Option<f64>,
    pub source: QuotaLearningSource,
    pub sample_count: u32,
    /// Eligible progress in this cycle; never borrowed from a Plan donor.
    pub learning_progress_percent: Option<f64>,
    /// Last successful personal learning observation; survives ordinary resets.
    pub learned_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LearnedQuotaWindow {
    pub remaining_usd: Option<f64>,
    pub reset_at: Option<DateTime<Utc>>,
    pub low_sample: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaLearningSource {
    Personal,
    PlanAverage,
    Learning,
}
