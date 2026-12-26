//! The model every harness is translated into, and the trait that does the translation.

pub mod adapter;
pub mod blob;
pub mod disk;
pub mod jsonl;
pub mod model;
pub mod process;
pub mod text;

pub use adapter::{Adapter, HarnessInfo, LoadOptions};
pub use anyhow::{Context, Error, Result};
pub use model::*;
