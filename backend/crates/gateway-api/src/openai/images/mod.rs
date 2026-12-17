//! OpenAI/Codex Images JSON / SSE 透明 adapter。

mod http;
mod multipart;
mod stream;

pub(crate) use http::{image_edits, image_generations};
