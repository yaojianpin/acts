//! Storage-layer errors.
//!
//! This crate owns the storage-layer failure vocabulary its contracts produce
//! (`StoreError`); the workflow kernel keeps its own `ActError` and converts
//! `StoreError` at the boundary.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Deserialize, Serialize, Error, Debug, Clone, PartialEq)]
pub enum StoreError {
    #[error("{0}")]
    Store(String),

    #[error("{0}")]
    Config(String),

    #[error("{0}")]
    Convert(String),

    #[error("database lease is held by another instance: {0}")]
    LeaseHeld(String),

    #[error("database lease lost: this instance no longer owns the database")]
    LeaseLost,
}

impl From<StoreError> for String {
    fn from(value: StoreError) -> Self {
        value.to_string()
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        StoreError::Store(error.to_string())
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        StoreError::Convert(error.to_string())
    }
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_error_variants_display() {
        assert_eq!(StoreError::Store("boom".into()).to_string(), "boom");
        assert_eq!(
            StoreError::LeaseLost.to_string(),
            "database lease lost: this instance no longer owns the database"
        );
        let json_err = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        let err: StoreError = json_err.into();
        assert!(matches!(err, StoreError::Convert(_)));
    }
}
