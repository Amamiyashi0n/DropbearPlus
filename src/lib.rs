//! DropbearWin library for SSH, MCP and embedded CUA.

#![recursion_limit = "256"] // Expanded dropbear_cua JSON schema.

pub mod agent;
pub mod copyparty;
pub mod cua;
pub mod platform;
pub mod qjs;
pub mod service;
pub mod ssh;

// Preserve existing public imports for the CLI and library consumers.
pub use agent::mcp;
pub use cua::{entry as cua_entry, overlay as cua_overlay, rdp, screenshot};
pub use platform::{win_runas, wsl};
pub use qjs::io as qjs_io;
pub use service::hot_upgrade;
pub use ssh::{account, exec, server};
