//! Entry for the installed CUA hard link to DropbearPlus (Windows desktop control).
//! Cross-session helper calls re-enter the same binary without starting SSH.
use crate::{agent, cua, cua_overlay, mcp, rdp, screenshot};

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        Some("--cua") => cua::run_cua_cli(&args[1..]),
        Some("--session-screenshot") => screenshot::run_screenshot_cli(&args[1..]),
        Some("--rdp-session-daemon") => rdp::run_rdp_daemon_cli(),
        Some("--cua-overlay-daemon") => cua_overlay::run_overlay_daemon_cli(),
        Some("--version" | "-V") => {
            println!("cua-mcp {}", agent::SERVER_VERSION);
            0
        }
        Some("--help" | "-h") => {
            println!("cua-mcp [--user NAME | --session ID]\nServe the CUA JavaScript tools over MCP stdio.");
            0
        }
        Some("--cua-mcp") => mcp::run_cua_mcp_cli(&args[1..]),
        _ => mcp::run_cua_mcp_cli(args),
    }
}
