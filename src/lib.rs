pub mod adapters;
pub mod cli;
pub mod compiler;
pub mod error;
pub mod schema;
pub mod search;
pub mod store;
pub mod web;

pub use error::{AppError, ErrorCode, ErrorDetail, JsonEnvelope, Result};
