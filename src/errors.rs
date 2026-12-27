//! Error taxonomy shared by every StreamScribe port.
//!
//! Two shapes mirror the .NET split: [`ScribeError::Format`] for malformed or
//! unsupported content (the .NET `ScribeSerializationException` analogue) and
//! [`ScribeError::TruncatedInput`] for inputs that end earlier than the stream
//! requires (the .NET `EndOfStreamException` analogue). Tests and callers can
//! match on the variant; the message strings mirror the .NET texts.

use std::fmt;

/// Default cap (1,000,000) for a single prefixed read, as in .NET.
pub const DEFAULT_MAX_ARRAY_LENGTH: usize = 1_000_000;
/// Default cap (64) for nested-model depth, as in .NET.
pub const DEFAULT_MAX_DEPTH: usize = 64;

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, ScribeError>;

/// The single error type returned by fallible operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScribeError {
    /// Malformed content, schema problems, cap violations, unsupported values.
    Format(String),
    /// Input ended before a required value was complete.
    TruncatedInput(String),
    /// A cursor move landed outside the buffer (interactive pointer).
    PointerOverflow(String),
    /// A stream slot was used twice (`StreamBuilder` consume-once rule).
    ContextNull(String),
    /// Handshake/layout incompatibility (see `layout::ensure_compatible`).
    Handshake(String),
}

impl ScribeError {
    /// Builds a format error with the given message.
    pub fn format(message: impl Into<String>) -> Self {
        ScribeError::Format(message.into())
    }

    /// Builds a truncated-input error with the given message.
    pub fn truncated(message: impl Into<String>) -> Self {
        ScribeError::TruncatedInput(message.into())
    }

    /// The message carried by this error, regardless of variant.
    pub fn message(&self) -> &str {
        match self {
            ScribeError::Format(m)
            | ScribeError::TruncatedInput(m)
            | ScribeError::PointerOverflow(m)
            | ScribeError::ContextNull(m)
            | ScribeError::Handshake(m) => m,
        }
    }
}

impl fmt::Display for ScribeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message())
    }
}

impl std::error::Error for ScribeError {}

