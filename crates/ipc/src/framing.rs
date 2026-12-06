//! Length-prefixed JSON framing for FileOps IPC messages.
//!
//! Wire format: `[u32 little-endian payload_len][UTF-8 JSON payload]`.
//! Frames exceeding `MAX_FRAME_SIZE` are rejected before allocation.

use std::io::{self, Read, Write};

use serde::{de::DeserializeOwned, Serialize};
use thiserror::Error;

use crate::protocol::MAX_FRAME_SIZE;

/// Errors produced during IPC framing or validation.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying I/O failure on pipe or stream.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// JSON serialization or deserialization error.
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    /// Frame length exceeds `MAX_FRAME_SIZE` or is zero.
    #[error("invalid frame size: {0} bytes (max {MAX_FRAME_SIZE})")]
    InvalidFrameSize(usize),

    /// Input validation failed.
    #[error("validation error ({code}): {message}")]
    Validation {
        /// Machine-readable error code.
        code: &'static str,
        /// Human-readable error detail.
        message: String,
    },

    /// Windows security / ACL construction failed.
    #[error("Windows security error: {0}")]
    Security(String),
}

/// Serializes a message into a length-prefixed frame buffer.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, IpcError> {
    let payload = serde_json::to_vec(msg)?;
    if payload.is_empty() || payload.len() > MAX_FRAME_SIZE {
        return Err(IpcError::InvalidFrameSize(payload.len()));
    }
    let len_u32 = u32::try_from(payload.len())
        .map_err(|_| IpcError::InvalidFrameSize(payload.len()))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len_u32.to_le_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Writes a length-prefixed message frame to a synchronous writer.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), IpcError> {
    let frame = encode_frame(msg)?;
    writer.write_all(&frame)?;
    writer.flush()?;
    Ok(())
}

/// Reads and deserializes a length-prefixed message frame from a synchronous reader.
pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, IpcError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_SIZE {
        return Err(IpcError::InvalidFrameSize(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let msg = serde_json::from_slice(&payload)?;
    Ok(msg)
}

/// Decodes a payload slice (without the 4-byte length header) into a typed message.
pub fn decode_payload<T: DeserializeOwned>(payload: &[u8]) -> Result<T, IpcError> {
    if payload.is_empty() || payload.len() > MAX_FRAME_SIZE {
        return Err(IpcError::InvalidFrameSize(payload.len()));
    }
    Ok(serde_json::from_slice(payload)?)
}
