//! llm-worker library: guards + cleanup driver (pure Rust, unit-tested with a mock model), the
//! llama.cpp chat backend and the OpenRouter one. The binary (`main.rs`) is the process the app starts.

mod backend;
mod support;
mod tasks;

// The folders only organise the files; every module is still reached as `llm_worker::<module>`.
pub use backend::{llama, remote, turns};
pub use support::{batch, checkpoint, guards};
pub use tasks::{chapters, compare, refine, translate};
