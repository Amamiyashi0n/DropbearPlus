> **当前入口已切换到 Rust**。请参阅[独立 CUA 使用说明](../../../docs/cua-rust.md)。以下内容保留为旧版 Node 实现的历史参考。

# cua-amiya — 独立桌面控制 MCP 服务器（接口与操作文档）

> cua-amiya：从 OpenAI Codex 桌面版 CUA 运行时移植而来的独立服务器。本文档覆盖
> MCP 工具、`cua` JavaScript API、客户端接入配置与实测操作规则。
> 最后全面验证：2026-12-04（回归 17/17 + 画图 E2E PASS）。

- 入口：`vendor\cua\cua-mcp.cmd`（= `cua_node\bin\node.exe cua-mcp.mjs`）
- 协议：MCP stdio（newline-delimited JSON-RPC）
- 运行依赖：npm 版 Codex CLI（`@openai/codex`，提供 app-server 宿主）+ Windows 交互会话
- 进程链：`node.exe cua-mcp.mjs` → `node_repl.exe --disable-sandbox`（MCP 服务本体）
  → `codex.exe` app-server（托管 trusted 服务）→ `cua-amiya-helper.exe`（桌面执行器）

---

## 1. 客户端接入

### 1.1 DeepSeek Harness（已配置，即装即用）

Bundle `@local/cua-amiya` 已安装到当前 profile（`application: applied`），工具已注册：

| 工具 | 用途 |
|---|---|
| `mcp__cua-amiya__js` | 在持久 JS REPL 中执行代码，使用 `cua` 全局 API |
| `mcp__cua-amiya__js_reset` | 重置 REPL（绑定丢弃，`cua` 自动重建） |
| `mcp__cua-amiya__js_add_node_module_dir` | 追加 node_modules 目录供 REPL 导入 |
| `mcp__cua-amiya__turn_ended` | 通知库一轮结束（会话清理，重复调用被忽略） |

关键配置（`vendor\cua\dsh-bundle\cordis.patch.yml`）：
`startupTimeoutMs: 120000`（helper 冷启动预留）、`toolCallTimeoutMs: 240000`
（覆盖 `launch_app` 重试最坏耗时 ~2.5 分钟）。**新开会话即可使用**；截图结果以图片
形式进入对话。修改配置后重装 bundle：`plugin_manager install_bundle`
（target = `vendor\cua\dsh-bundle` 目录）。

### 1.2 通用 MCP 客户端（Claude Desktop 等 .mcp.json 风格）

```json
{
  "mcpServers": {
    "cua": {
      "command": "cmd",
      "args": ["/c", "C:\\Users\\Amamiya\\Dev-ws\\repos\\DropbearWin\\vendor\\cua\\cua-mcp.cmd"],
      "startupTimeoutSec": 120
    }
  }
}
```

### 1.3 Codex CLI（~/.codex/config.toml）

```toml
[mcp_servers.cua]
command = 'C:\Users\Amamiya\Dev-ws\repos\DropbearWin\vendor\cua\cua_node\bin\node.exe'
args = ['C:\Users\Amamiya\Dev-ws\repos\DropbearWin\vendor\cua\cua-mcp.mjs']
```

### 1.4 elicitation 能力

客户端在 `initialize` 中声明 `capabilities: { elicitation: {} }` 并应答
`elicitation/create` 请求（"Allow cua-amiya to use X?"）。未声明时 trusted 路径的
授权会失败（`launch_app` shim 内部已自带自动批准，不受影响）。

---

## 2. MCP 工具参考

### mcp__cua-amiya__js

```json
{ "code": "<JavaScript>", "timeout_ms": 30000, "title": "操作说明(<=80字符)" }
```

- REPL **跨调用持久**（变量/绑定保留），`js_reset` 后清空重建
- **返回内容 = 收集到的 `nodeRepl.write(...)` 文本 + `emitImage` 图片**；
  表达式返回值不回显——需要输出时必须显式 `nodeRepl.write(x)`
- 首次调用会输出完整的 Computer Use 文档与确认政策（约 2.2 万字符）
- 顶层 `const` 跨调用冲突：片段建议包 `(async () => { ... })()`
- 观察类 API 自带输出，重复 write 会造成内容重复；传 `{emit:false}` 可关

### mcp__cua-amiya__js_reset / js_add_node_module_dir / turn_ended

见 1.1 表。`turn_ended` 入参：`hook_event_name` / `session_id` / `turn_id`。

---

## 3. `cua` JavaScript API（computer 面）

### 3.1 清单与状态

```javascript
await cua.getState()                    // { apps, browsers, errors? } 全量快照
await cua.listApps()                    // AppInfo[]（含 displayName/id/isRunning/windows）
await cua.listWindows()                 // WindowInfo[]（所有顶层窗口，含无应用条目的）
```

### 3.2 窗口绑定与观察

```javascript
let app = await cua.getApp({ windowId: 123 });   // 绑定后自动展示一次 AX 状态
await app.getAXState();                          // 无障碍树（Windows 恒为全量树）
await app.getScreenshot();                       // 截图（图片进入对话；返回单 region 或数组）
await app.getAXStateAndScreenshot();             // 两者一起
```

AX 树行格式：`<缩进><编号> <role> (<中文role>) <Name> [ID: ...]`，
元素索引为行首数字（例：`37 button (按钮) 文本`）。

### 3.3 输入

```javascript
await app.click(37);                              // 元素索引点击（优先）
await app.click([40, 20]);                        // 坐标点击（相对最近截图 region）
await app.click([40, 20], { screenshotId: "..." }); // 多 region 时必须指定
await app.drag([10, 20], [50, 60]);
await app.scroll([40, 20], "down", { pixels: 500 });   // Windows 仅坐标+pixels
await app.typeText("文本");                        // 当前焦点处输入（支持中文）
await app.paste("text");                           // Windows 仅 text 格式
await app.pressKey("Return" | "ctrl+z" | "alt+F4" | "super+c");  // xdotool 风格
await app.setValue(elementIndex, "value");
await app.performSecondaryAction(elementIndex, "Expand");
```

Windows 限制：`click` 不接受 `key`/`durationMs`；`selectText` 不可用。

### 3.4 启动应用

```javascript
await cua.computer.launch_app({ app: appInfo.id });   // id 来自 listApps
```

内置可靠性 shim：失败自动换新 helper 重试（最多 4 轮），实测 100% 收敛；
正常耗时 ~1s，重试轮 ~15s。应用未在清单中时无法启动（AUMID 必须可解析）。

### 3.5 browser 面（可选）

启用：`CUA_REPL_ENABLED_SURFACES=browser,computer`。要求客户端在每次
`tools/call` 的 `_meta` 携带 `{"x-codex-turn-metadata": "{\"session_id\":\"..\",\"turn_id\":\"..\"}"}`
（JSON 字符串），且 Chrome 运行 Codex 扩展。

```javascript
await cua.listBrowsers();                    // BrowserInfo[]（Chrome extension 实例）
await cua.listTabs({ browser: "1" });        // TabInfo[]（标题/URL/时间）
const tab = await cua.getTab(tabId);         // 绑定标签页（DOM 级操作）
await cua.createBrowserTab(browserId, url);
```

---

## 4. 实测操作规则（重要）

1. **坐标动作前必须先截图**：元素/坐标点击依赖最近一次截图建立的坐标映射，
   AX-only 观察会清除映射。规程：`getApp` → `getScreenshot()` → `getAXState`
   找索引 → 动作 → `getAXStateAndScreenshot()` 刷新后再继续。
2. **真人输入保护**：helper 检测到用户正在操作该窗口时会拒绝代理输入并报
   `user input was detected in this window; call get_window_state before continuing`。
   处理：刷新状态（`getAXStateAndScreenshot`）后重试。这是安全特性，不是故障。
3. **保存/ owned 对话框**：对话框不是独立窗口（属主窗口的独立截图 region），
   元素坐标校验会拒绝跨面点击。用**助记键**最稳：`pressKey('alt+n')`（"不保存(&N)"）。
4. **动作后验证**：每次 UI 动作后调 `getAXState()` 再决策；Windows 恒返回全量树。
5. **REPL 作用域**：跨调用持久；`const` 重复声明报错；输出靠 `nodeRepl.write`。

---

## 5. 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `CUA_REPL_ENABLED_SURFACES` | `computer` | `browser` / `computer` / `browser,computer` |
| `CUA_REPL_BROWSER_ENV` | `amiya-app` | `training` / `cloud` / `orbit` |
| `OAI_SKY_WINDOWS_API` | `windows` | 执行器选择（保持默认） |
| `CUA_AMIYA_CLI_PATH` | 自动探测 | codex.exe 路径（env → vendor\cua\codex\ → npm 全局） |
| `CODEX_HOME` | `vendor\cua\amiya-home` | helper 读 `computer_use.default_app_access` |

---

## 6. 安全与边界

- **本服务器自动批准自身的应用访问请求**（`createElicitation` auto-accept +
  `amiya-home/config.toml` 的 `default_app_access="allow"`）——单用户本地自动化语义，
  **不要暴露给不可信调用方**。收紧：把该值改 `deny` 并删除 launcher banner 中
  shim 的 `createElicitation` 行。
- `--disable-sandbox` 意味着 REPL 代码以当前用户权限无沙箱运行（与普通本地
  MCP 服务器同级信任）。
- 许可：OpenAI 专有代码，仅本地研究使用，勿再分发。

## 7. 验证脚本

```
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-smoke.mjs --deep   # 冒烟
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-e2e-suite.mjs     # 回归 17 项
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-e2e-paint.mjs     # 画图全流程
vendor\cua\cua_node\bin\node.exe vendor\cua\scripts\mcp-dbg.mjs browsers  # browser 面探测
```

调试：`mcp-probe.mjs`（自定义 node_repl 参数）、`helper-direct.mjs`
（绕开上层直测 helper JSON 协议）。
