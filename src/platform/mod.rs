//! Cross-platform OS abstraction layer (system info, process/user execution, and Windows WSL bridge).
//!
//! - `platform::linux` — Linux `/proc`, `statvfs`, `/etc/passwd`, `loginctl`/`who`, and `setsid` backends.
//! - `platform::windows` — Windows Win32 API, Registry PATH, WTS token, and `wsl-bridge` backends.

pub(crate) mod sysinfo;
pub mod proc;
pub mod wsl;

#[cfg(not(windows))]
pub mod linux;
#[cfg(windows)]
pub mod windows;

// Compatibility alias for internal callers migrating from `platform::win_runas`.
pub use proc as win_runas;
