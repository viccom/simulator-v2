use std::sync::mpsc::{self, Receiver, Sender};

use crate::quality::Quality;
use crate::value::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteSource {
    Protocol,
    Rest,
    Script,
}

#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error("unknown device {0}")]
    UnknownDevice(String),
    #[error("unknown variable {0}")]
    UnknownVariable(String),
    #[error("device {0} is disabled")]
    DeviceDisabled(String),
    #[error("variable {0} is not writable by {1:?}")]
    NotWritable(String, WriteSource),
    #[error("write rejected: {0}")]
    Rejected(String),
    #[error("type mismatch: {0}")]
    TypeMismatch(String),
    #[error("write queue disconnected")]
    Disconnected,
}

pub struct WriteRequest {
    pub device: String,
    pub variable: String,
    pub value: Value,
    pub source: WriteSource,
    pub ack: Option<Sender<std::result::Result<(), WriteError>>>,
}

pub struct ScriptWrite {
    /// Index into the device's `variables`/`values` arrays.
    pub index: usize,
    /// Variable id, kept for diagnostics and for callers that only have the
    /// write set (not the model) in hand.
    pub variable: String,
    pub value: Value,
    pub quality: Option<Quality>,
    pub reason: Option<String>,
}

pub struct WriteQueue {
    tx: Sender<WriteRequest>,
    rx: Receiver<WriteRequest>,
}

impl Default for WriteQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl WriteQueue {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }

    pub fn sender(&self) -> Sender<WriteRequest> {
        self.tx.clone()
    }

    pub fn submit(&self, request: WriteRequest) -> std::result::Result<(), WriteError> {
        self.tx.send(request).map_err(|_| WriteError::Disconnected)
    }

    pub fn try_recv(&self) -> Option<WriteRequest> {
        self.rx.try_recv().ok()
    }
}
