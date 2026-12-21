//! Per-device Lua engine, sandbox, and context API.

pub mod ctx;
pub mod device;
pub mod engine;
pub mod hotload;
pub mod io;
pub mod loader;
pub mod manifest;
pub mod runtime;
pub mod script;

pub use error::{Error, Result};

mod error {
    pub type Result<T> = std::result::Result<T, Error>;

    #[derive(Debug, thiserror::Error)]
    pub enum Error {
        #[error("lua error: {0}")]
        Lua(#[from] mlua::Error),
        #[error("core error: {0}")]
        Core(#[from] sim_core::Error),
        #[error("script error: {0}")]
        Script(String),
    }
}
