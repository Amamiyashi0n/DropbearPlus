//! Static, connection-independent documentation shared by SSH and both MCP servers.
use super::{sha256_hex, EMBEDDED_SKILL_MD, EMBEDDED_WSL_SKILL_MD};
use serde_json::json;
use std::sync::OnceLock;

pub struct Topic {
    pub id: &'static str,
    pub uri: &'static str,
    pub description: &'static str,
    pub text: &'static str,
    tools: &'static [&'static str],
}

macro_rules! reference {
    ($id:literal, $description:literal, $tools:expr) => {
        Topic {
            id: $id,
            uri: concat!("dropbear://skill/", $id),
            description: $description,
            text: include_str!(concat!("../../skills/dropbear-plus/references/", $id, ".md")),
            tools: $tools,
        }
    };
}

pub const TOPICS: &[Topic] = &[
    Topic {
        id: "dropbear",
        uri: "dropbear://skill",
        description: "DropbearPlus remote task guide (Windows & Linux) / 跨平台远程任务导航",
        text: EMBEDDED_SKILL_MD,
        tools: &["dropbear_guide"],
    },
    Topic {
        id: "wsl",
        uri: "dropbear://wsl-skill",
        description: "Windows WSL tooling and wsl-bridge (Windows-only) / WSL 桥接工具链",
        text: EMBEDDED_WSL_SKILL_MD,
        tools: &["dropbear_wsl"],
    },
    reference!("host", "Host OS identity, metrics and tools / 主机身份与环境", &["dropbear_context", "dropbear_sysinfo"]),
    reference!("mcp", "SSH stdio and MCP parameters / 连接与参数", &["dropbear_manifest", "dropbear_skill"]),
    reference!("qjs", "QuickJS, files, HTTPS and shell / 脚本与文件操作", &["dropbear_qjs", "dropbear_exec"]),
    reference!("transfer", "copyparty (recommended), SCP and SFTP / 推荐文件传输", &["dropbear_copyparty"]),
    reference!("sessions", "User sessions (WTS/Linux) and background processes / 用户会话与后台进程", &["dropbear_runas_user", "dropbear_bg_start"]),
    reference!("cua", "Windows desktop, browser, RDP and screenshots (Windows-only) / 桌面与截图（仅 Windows）", &["dropbear_cua", "dropbear_cua_repl", "dropbear_rdp", "dropbear_session_screenshot"]),
];

pub fn index() -> &'static str {
    static INDEX: OnceLock<String> = OnceLock::new();
    INDEX.get_or_init(|| {
        let topics: Vec<_> = TOPICS
            .iter()
            .map(|t| {
                json!({
                    "id": t.id, "uri": t.uri, "description": t.description,
                    "tools": t.tools, "bytes": t.text.len(), "sha256": sha256_hex(t.text)
                })
            })
            .collect();
        json!({
            "version": 1,
            "ssh": "__dropbear_plus_skill__ <id>",
            "legacy_ssh": "__dropbear_win_skill__ <id>",
            "mcp": {"tool":"dropbear_skill","argument":"target"},
            "cua_repl": {"topic":"cua","windows_only_desktop_control":true,"tools":["js","js_reset","js_add_node_module_dir","turn_ended"]},
            "topics": topics
        })
        .to_string()
            + "\n"
    })
}

pub fn read(id: &str) -> Option<&'static str> {
    match id {
        "index" => Some(index()),
        _ => TOPICS.iter().find(|t| t.id == id).map(|t| t.text),
    }
}
