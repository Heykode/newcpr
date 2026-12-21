//! Pure body and header compatibility; identity and transport stay with their owners.

mod chat;
mod compatibility;
mod headers;
mod request;
mod search_history;
mod search_tools;

pub(crate) use chat::{normalize_translated_tool_names, shorten_translated_call_ids};
pub(crate) use compatibility::*;
pub(crate) use headers::provider_managed_header;
pub(crate) use request::{
    OutboundInputEdits, normalize_codex_oauth_options, normalize_codex_outbound_input,
    normalize_codex_request_body, normalize_none_effort, normalize_reasoning_replay,
    normalize_responses_options,
};
pub(crate) use search_history::normalize_search_history;
pub(crate) use search_tools::declares_hosted_search;
