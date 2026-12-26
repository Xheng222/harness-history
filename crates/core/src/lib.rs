//! The model every harness is translated into, and the trait that does the
//! translation.

pub mod adapter;
pub mod blob;
pub mod disk;
pub mod jsonl;
pub mod model;
pub mod process;
pub mod text;

pub use adapter::Adapter;
pub use adapter::Eraser;
pub use adapter::HarnessInfo;
pub use adapter::LoadOptions;
pub use adapter::Traces;
pub use anyhow::Context;
pub use anyhow::Error;
pub use anyhow::Result;
pub use model::*;
