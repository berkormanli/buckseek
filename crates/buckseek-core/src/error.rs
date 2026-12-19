use thiserror::Error;

#[derive(Debug, Error, Clone)]
pub enum BuckseekError {
    #[error("vector dimension mismatch: expected {expected}, got {got}")]
    DimensionMismatch { expected: usize, got: usize },

    #[error("manifest CAS conflict after retries: {0}")]
    CasConflict(String),

    #[error("corrupt block: {0}")]
    CorruptBlock(String),

    #[error("index is read-only: {0}")]
    ReadOnly(String),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("invalid format: {0}")]
    InvalidFormat(String),

    #[error("invalid query: {0}")]
    InvalidQuery(String),
}

impl BuckseekError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::DimensionMismatch { .. } => "ERR_DIMENSION_MISMATCH",
            Self::CasConflict(_) => "ERR_CAS_CONFLICT",
            Self::CorruptBlock(_) => "ERR_CORRUPT_BLOCK",
            Self::ReadOnly(_) => "ERR_READ_ONLY",
            Self::Storage(_) => "ERR_STORAGE",
            Self::InvalidFormat(_) => "ERR_INVALID_FORMAT",
            Self::InvalidQuery(_) => "ERR_INVALID_QUERY",
        }
    }
}

pub type Result<T> = std::result::Result<T, BuckseekError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_codes_and_display() {
        let cases = [
            (BuckseekError::DimensionMismatch { expected: 1536, got: 384 }, "ERR_DIMENSION_MISMATCH", "1536"),
            (BuckseekError::CasConflict("retries".into()), "ERR_CAS_CONFLICT", "CAS conflict"),
            (BuckseekError::CorruptBlock("bad crc".into()), "ERR_CORRUPT_BLOCK", "bad crc"),
            (BuckseekError::ReadOnly("http".into()), "ERR_READ_ONLY", "read-only"),
            (BuckseekError::Storage("timeout".into()), "ERR_STORAGE", "timeout"),
            (BuckseekError::InvalidFormat("magic".into()), "ERR_INVALID_FORMAT", "magic"),
            (BuckseekError::InvalidQuery("empty".into()), "ERR_INVALID_QUERY", "empty"),
        ];
        for (err, expected_code, expected_substr) in cases {
            assert_eq!(err.code(), expected_code);
            assert!(
                err.to_string().contains(expected_substr),
                "display '{}' missing '{}'",
                err,
                expected_substr
            );
        }
    }
}
