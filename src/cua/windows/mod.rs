//! Windows-only CUA desktop automation, UIAutomation, CDP, overlay, RDP, and screenshot engines.
//!
//! Pure-Rust parsers and unit tests in these submodules remain compilable across OSes so
//! cross-platform protocol contracts stay verified; live Win32/COM/RDP backends are gated with
//! `#[cfg(windows)]`.

pub(crate) mod ax;
pub(crate) mod cdp;
pub mod overlay;
pub mod rdp;
pub mod screenshot;
