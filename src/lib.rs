#[macro_use]
pub mod terminal;

pub mod agent;
pub mod cli;
pub mod client;
pub mod codemode;
pub mod consts;
pub mod cred;
pub mod diag;
pub mod encoding;
pub mod error;
#[cfg(feature = "mcp")]
pub mod jsengine;
pub mod log;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod pipe_auth;
pub mod pipes;
pub mod progress;
pub mod proto;
pub mod scm;
pub mod settings;
pub mod share;
pub mod win;
