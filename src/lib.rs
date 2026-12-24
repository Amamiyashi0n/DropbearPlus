//! DropbearPlus library for cross-platform (Windows & Linux) SSH2/SFTP/SCP,
//! embedded QuickJS-NG, copyparty, stdio MCP, zero-downtime hot-upgrade, and Windows CUA.

#![recursion_limit = "256"] // Expanded dropbear_cua JSON schema.

pub mod agent;
pub mod cli;
pub mod copyparty;
pub mod core;
pub mod cua;
pub mod platform;
pub mod qjs;
pub mod service;
pub mod ssh;

// Preserve ergonomic public imports for the CLI and library consumers.
pub use agent::mcp;
pub use cua::{entry as cua_entry, overlay as cua_overlay, rdp, screenshot};
pub use platform::{proc as win_runas, wsl};
pub use qjs::io as qjs_io;
pub use service::hot_upgrade;
pub use ssh::{account, exec, server};
