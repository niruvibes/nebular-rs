use crate::protocol::{Op, Status};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Serial(#[from] serialport::Error),
    #[error(transparent)]
    Image(#[from] ::image::ImageError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),
    #[error("device rejected {op:?}: {status}")]
    Device { op: Op, status: Status },
    #[error("no CH343 adapter found; specify --port")]
    PortNotFound,
    #[error("multiple CH343 adapters found ({0}); specify --port")]
    AmbiguousPort(String),
    #[error("embedded {0} firmware is unavailable; build the firmware or provide a binary")]
    FirmwareUnavailable(&'static str),
    #[error("flash verification failed: expected SHA-256 {expected}, read {actual}")]
    Verification { expected: String, actual: String },
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

pub(crate) fn protocol(message: impl Into<String>) -> Error {
    Error::Protocol(message.into())
}
