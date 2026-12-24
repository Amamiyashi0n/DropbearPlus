//! Cross-platform OS abstraction layer (system info, process/user execution, and Windows WSL bridge).

pub(crate) mod sysinfo;
#[cfg(not(windows))]
mod sysinfo_linux;
#[cfg(windows)]
mod sysinfo_windows;

pub mod proc;
#[cfg(not(windows))]
mod proc_linux;
#[cfg(windows)]
mod proc_windows;

pub mod wsl;

// Compatibility alias for internal callers migrating from `platform::win_runas`.
pub use proc as win_runas;
