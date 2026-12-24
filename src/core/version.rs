//! Build version and platform identity constants shared across SSH, MCP, and CLI.

pub const APP_NAME: &str = "DropbearPlus";
pub const BIN_NAME: &str = "dropbear-plus";
pub const LEGACY_APP_NAME: &str = "DropbearWin";
pub const LEGACY_BIN_NAME: &str = "dropbear-win";

pub const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GIT_COMMIT: &str = env!("DROPBEAR_GIT_COMMIT");
pub const BUILD_META: &str = env!("DROPBEAR_BUILD_META");

/// SemVer 2.0.0 version string with Git commit build metadata (e.g. `0.0.1+git.437cfb6d`).
pub const SEMVER: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "+git.",
    env!("DROPBEAR_BUILD_META")
);

/// Filesystem/URL/GitHub-Release-safe version string (replaces `+` with `-` so GitHub does not rewrite `+` to `.`).
pub const FILE_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    "-git.",
    env!("DROPBEAR_BUILD_META")
);

/// Server banner / `--version` / MCP version string (RFC 4253 permits `+` in SSH-2.0 softwareversion).
pub const SERVER_VERSION: &str = concat!(
    "DropbearPlus-",
    env!("CARGO_PKG_VERSION"),
    "+git.",
    env!("DROPBEAR_BUILD_META")
);

pub const PLATFORM_OS: &str = std::env::consts::OS;
pub const PLATFORM_ARCH: &str = std::env::consts::ARCH;

pub const CUA_SUPPORTED: bool = cfg!(windows);
pub const WSL_BRIDGE_SUPPORTED: bool = cfg!(windows);

pub fn service_manager_name() -> &'static str {
    if cfg!(windows) {
        "windows-scm"
    } else if cfg!(target_os = "linux") {
        "systemd"
    } else {
        "posix"
    }
}
