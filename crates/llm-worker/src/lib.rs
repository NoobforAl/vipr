//! llm-worker library: guards + cleanup driver (pure Rust, unit-tested with a mock model), the
//! llama.cpp chat backend and the OpenRouter one. The binary (`main.rs`) is the process the app starts.

pub mod batch;
pub mod chapters;
pub mod checkpoint;
pub mod compare;
pub mod guards;
pub mod llama;
pub mod refine;
pub mod remote;
pub mod translate;
