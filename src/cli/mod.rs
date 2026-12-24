//! CLI argument parsing, shim dispatch, and top-level execution router.

use crate::{
    account::AccountStore, agent, copyparty, core::version, cua, cua_overlay, exec, hot_upgrade,
    mcp, qjs, qjs_io, rdp, screenshot, server, service, win_runas, wsl,
};
use std::env;
use std::path::PathBuf;
use std::process;

pub fn print_help() {
    let svc_help = if cfg!(windows) {
        "Run as Windows SCM service (default name: DropbearPlus)"
    } else {
        "Run in managed service/supervisor mode for systemd (default name: dropbear-plus)"
    };
    let install_help = if cfg!(windows) {
        "Install Windows SCM service from portable data (reinstall replaces managed SSH identity)"
    } else {
        "Install Linux systemd service and managed shims (system service if root, user service otherwise)"
    };
    let uninstall_help = if cfg!(windows) {
        "Stop and remove Windows SCM service (optionally purge known data files)"
    } else {
        "Stop and remove Linux systemd service and managed shims (optionally purge known data files)"
    };
    let cua_note = if cfg!(windows) {
        ""
    } else {
        " [Windows-only desktop control]"
    };

    println!(
        "{ver} ({os}/{arch})\n\n\
Usage: {bin} [options]\n\n\
Options:\n\
  -p, --port <port>              Listen port (default: 22)\n\
  -b, --bind <addr>              Bind address (default: 0.0.0.0)\n\
  --data-dir <dir>               Override data directory (account.conf, authorized_keys, host key)\n\
  --startup-console              Interactive startup diagnostics (Windows console only)\n\
  --setup                        Interactive first-run SSH account & password setup\n\
  --set-account <user> <pass>    Create/update PBKDF2-SHA256 account file and exit\n\
  --service [name]               {svc_help}\n\
  --check-port22                 Inspect TCP 22 ownership without installing or changing services\n\
  --install-autostart            {install_help}\n\
  --uninstall [--purge-data]     {uninstall_help}\n\
  --hot-upgrade <binary>         Graceful zero-downtime rolling upgrade of running supervisor\n\
  --no-sync-installed            With --hot-upgrade, switch worker without overwriting installed binary\n\
  --hot-reload                   Graceful zero-downtime rolling reload of active worker\n\
  --hot-status                   Query supervisor, active worker, and draining workers (JSON)\n\
  --supervisor                   Run foreground server in Supervisor+Worker hot-upgrade mode\n\
  --service-name <name>          Override service name (default: {default_svc})\n\
  --mcp                          Run embedded stdio MCP server\n\
  --cua-mcp [--user <u>|--session <id>]  Run dedicated cua_repl stdio MCP server{cua_note}\n\
  --cua-overlay-daemon           Run per-session CUA visual overlay daemon [Windows-only]\n\
  --cua-repl <code>              Evaluate JS once in persistent CUA REPL{cua_note}\n\
  --rdp <ensure|status|...>      Headless loopback RDP desktop login & keepalive [Windows-only]\n\
  --cua <action> [opts]          Native cross-session desktop automation [Windows-only]\n\
  --session-screenshot [opts]    Capture PNG or Baseline JPEG screenshot [Windows-only]\n\
  --runas-user [opts] <cmd...>   Run command as target user/session (--list / --active / --session)\n\
  --bg [opts] <cmd...>           Launch detached background process surviving SSH disconnect\n\
  --desktop-launch [opts] <cmd>  Launch program in interactive desktop session [Windows-only]\n\
  --wsl-bridge [args...]         Run embedded wsl-bridge [Windows-only]\n\
  --qjs [args...]                Run embedded QuickJS-NG script engine (-e/-p/<file>/-)\n\
  --copyparty [args...]          Run embedded Rust copyparty HTTP/WebDAV/up2k file server\n\
  --default-user-session <mode>  Default exec token policy (system | match-ssh-user | auto | active | <user>)\n\
  --cleanup-codex-config         Idempotently unwrap recursive cua-amiya-helper notify bloat in .codex/config.toml\n\
  --dropbear-plus-probe          Print Agent probe JSON and exit (alias: --dropbear-win-probe)\n\
  --dropbear-plus-guide          Print Agent guide Markdown and exit (alias: --dropbear-win-guide)\n\
  --dropbear-plus-index          Print remote documentation index and exit (alias: --dropbear-win-index)\n\
  --dropbear-plus-skill          Print embedded SKILL.md and exit (alias: --dropbear-win-skill)\n\
  --dropbear-plus-manifest       Print Agent manifest JSON and exit (alias: --dropbear-win-manifest)\n\
  --dropbear-plus-mcp            Print embedded mcp.json and exit (alias: --dropbear-win-mcp)\n\
  -V, --version                  Print version\n\
  -h, --help                     Print help",
        ver = version::SERVER_VERSION,
        os = version::PLATFORM_OS,
        arch = version::PLATFORM_ARCH,
        bin = version::BIN_NAME,
        default_svc = service::DEFAULT_SERVICE_NAME,
    );
}

fn invoked_shim_stem() -> Option<String> {
    let argv0 = env::args().next()?;
    let trimmed = argv0.trim().trim_matches('"');
    let base = trimmed
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    match stem {
        "runas-user"
        | "bg"
        | "qjs"
        | "cua"
        | "rdp"
        | "cua-mcp"
        | "cua-repl"
        | "screenshot"
        | "session-screenshot"
        | "copyparty" => Some(stem.to_string()),
        _ => None,
    }
}

pub fn run() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Some(shim) = invoked_shim_stem() {
        let code = match shim.as_str() {
            "runas-user" => win_runas::run_runas_cli_entry(&args, 1),
            "bg" => win_runas::run_bg_cli_entry(&args, 1),
            "qjs" => qjs::run_qjs_cli(&args),
            "copyparty" => copyparty::run_copyparty_cli(&args),
            "cua" => cua::run_cua_cli(&args),
            "rdp" => rdp::run_rdp_cli(&args),
            "cua-mcp" | "cua-repl" => crate::cua_entry::run(&args),
            "screenshot" | "session-screenshot" => screenshot::run_screenshot_cli(&args),
            _ => 2,
        };
        process::exit(code);
    }

    let mut port: u16 = 22;
    let mut bind_addr = "0.0.0.0".to_string();
    let mut data_dir: Option<PathBuf> = None;
    let mut set_account: Option<(String, String)> = None;
    let mut do_setup = false;
    let mut run_as_service = false;
    let mut do_install = false;
    #[cfg(windows)]
    let mut startup_console = args.is_empty();
    let mut check_port22 = false;
    let mut elevated_relaunch = false;
    let mut do_uninstall = false;
    let mut purge_data = false;
    let mut service_name = service::DEFAULT_SERVICE_NAME.to_string();
    let mut hot_upgrade_exe: Option<String> = None;
    let mut hot_sync_installed = true;
    let mut do_hot_reload = false;
    let mut do_hot_status = false;
    let mut run_as_supervisor = false;
    let mut run_as_worker = false;
    let mut worker_pipe: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-h" | "--help" => {
                print_help();
                return;
            }
            "--check-port22" => check_port22 = true,
            "-V" | "--version" => {
                println!("{}", agent::SERVER_VERSION);
                return;
            }
            "--cua-mcp" | "cua-mcp" | "cua_repl" => {
                let code = mcp::run_cua_mcp_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--cua-repl" => {
                let code_str = args.get(i + 1).cloned().unwrap_or_default();
                match qjs::eval_cua_repl_persistent(&code_str, false) {
                    Ok(out) => {
                        println!("{}", out);
                        process::exit(0);
                    }
                    Err(e) => {
                        eprintln!("cua-repl error: {}", e);
                        process::exit(1);
                    }
                }
            }
            "--cua-overlay-daemon" => {
                let code = cua_overlay::run_overlay_daemon_cli();
                process::exit(code);
            }
            "--rdp-session-daemon" => {
                process::exit(rdp::run_rdp_daemon_cli());
            }
            "--rdp" | "rdp" => {
                process::exit(rdp::run_rdp_cli(&args[i + 1..]));
            }
            "--cua" => {
                let code = cua::run_cua_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--session-screenshot" => {
                let code = screenshot::run_screenshot_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--runas-user" | "runas-user" => {
                let code = win_runas::run_runas_cli_entry(&args[i + 1..], i + 2);
                process::exit(code);
            }
            "--bg" | "bg" => {
                let code = win_runas::run_bg_cli_entry(&args[i + 1..], i + 2);
                process::exit(code);
            }
            "--cleanup-codex-config" => {
                let cleaned = service::sanitize_all_codex_configs_on_host();
                let ok = cleaned.iter().all(|entry| entry.get("error").is_none());
                println!("{}", serde_json::json!({ "ok": ok, "cleaned": cleaned }));
                process::exit(if ok { 0 } else { 1 });
            }
            "--default-user-session" => {
                i += 1;
                if args.get(i).is_none_or(|mode| mode.trim().is_empty()) {
                    eprintln!("missing value for --default-user-session <mode>");
                    process::exit(2);
                }
                env::set_var("DROPBEAR_PLUS_DEFAULT_USER_SESSION", &args[i]);
                env::set_var("DROPBEAR_DEFAULT_USER_SESSION", &args[i]);
            }
            "--desktop-launch" => {
                let code = win_runas::run_desktop_launch(&args[i + 1..]);
                process::exit(code);
            }
            "--wsl-bridge" => {
                let code = wsl::run_wsl_bridge_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--qjs" => {
                let code = qjs::run_qjs_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--copyparty" | "copyparty" => {
                let code = copyparty::run_copyparty_cli(&args[i + 1..]);
                process::exit(code);
            }
            "--qjs-exec-b64" => {
                let b64 = match args.get(i + 1) {
                    Some(v) => v,
                    None => {
                        eprintln!("dropbear-plus: --qjs-exec-b64 requires a base64 argument");
                        process::exit(2);
                    }
                };
                let bytes = match qjs::b64_decode(b64) {
                    Ok(b) => b,
                    Err(e) => {
                        eprintln!("dropbear-plus: invalid --qjs-exec-b64 payload: {}", e);
                        process::exit(2);
                    }
                };
                let cmd_str = String::from_utf8_lossy(&bytes).into_owned();
                let mut stdin_bytes = Vec::new();
                if qjs_io::qjs_command_needs_ssh_stdin(cmd_str.trim()) {
                    use std::io::Read;
                    let _ = std::io::stdin().read_to_end(&mut stdin_bytes);
                }
                let out = qjs_io::try_execute_qjs_chain_sync(
                    cmd_str.trim(),
                    stdin_bytes,
                    &std::collections::HashMap::new(),
                )
                .unwrap_or_else(|| qjs::QjsOutput {
                    stdout: Vec::new(),
                    stderr: b"qjs: failed to execute command\n".to_vec(),
                    exit_code: 1,
                });
                use std::io::Write;
                let _ = std::io::stdout().write_all(&out.stdout);
                let _ = std::io::stderr().write_all(&out.stderr);
                process::exit(out.exit_code as i32);
            }
            "--qjs-exec-file" => {
                let path = match args.get(i + 1) {
                    Some(v) => v,
                    None => {
                        eprintln!("dropbear-plus: --qjs-exec-file requires a file path");
                        process::exit(2);
                    }
                };
                let cmd_str = match std::fs::read_to_string(path) {
                    Ok(v) => {
                        let _ = std::fs::remove_file(path);
                        v
                    }
                    Err(e) => {
                        eprintln!(
                            "dropbear-plus: cannot read --qjs-exec-file '{}': {}",
                            path, e
                        );
                        process::exit(2);
                    }
                };
                let mut stdin_bytes = Vec::new();
                if qjs_io::qjs_command_needs_ssh_stdin(cmd_str.trim()) {
                    use std::io::Read;
                    let _ = std::io::stdin().read_to_end(&mut stdin_bytes);
                }
                let out = qjs_io::try_execute_qjs_chain_sync(
                    cmd_str.trim(),
                    stdin_bytes,
                    &std::collections::HashMap::new(),
                )
                .unwrap_or_else(|| qjs::QjsOutput {
                    stdout: Vec::new(),
                    stderr: b"qjs: failed to execute command\n".to_vec(),
                    exit_code: 1,
                });
                use std::io::Write;
                let _ = std::io::stdout().write_all(&out.stdout);
                let _ = std::io::stderr().write_all(&out.stderr);
                process::exit(out.exit_code as i32);
            }
            "--mcp" | "mcp" => {
                let code = mcp::run_mcp_cli();
                process::exit(code);
            }
            "--dropbear-plus-probe" | "--dropbear-win-probe" => {
                print!("{}", agent::probe_json("local", &exec::shell_backend(), port));
                return;
            }
            "--dropbear-plus-guide" | "--dropbear-win-guide" => {
                print!(
                    "{}",
                    agent::guide_markdown("local", &exec::shell_backend(), port)
                );
                return;
            }
            "--dropbear-plus-index" | "--dropbear-win-index" => {
                print!("{}", agent::skill_index::index());
                return;
            }
            "--dropbear-plus-skill" | "--dropbear-win-skill" => {
                print!("{}", agent::EMBEDDED_SKILL_MD);
                return;
            }
            "--dropbear-plus-manifest" | "--dropbear-win-manifest" => {
                print!("{}", agent::manifest_json());
                return;
            }
            "--dropbear-plus-mcp" | "--dropbear-win-mcp" => {
                print!("{}", agent::EMBEDDED_MCP_JSON);
                return;
            }
            "--service" => {
                run_as_service = true;
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    service_name = args[i].clone();
                }
            }
            "--service-name" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --service-name");
                    process::exit(2);
                }
                service_name = args[i].clone();
            }
            #[cfg(windows)]
            "--startup-console" => startup_console = true,
            #[cfg(not(windows))]
            "--startup-console" => {
                eprintln!("--startup-console is only available on Windows");
                process::exit(2);
            }
            "--install-autostart" => {
                do_install = true;
            }
            "--install-autostart-elevated" => {
                do_install = true;
                elevated_relaunch = true;
            }
            "--cleanup-portable" => {
                let code = service::run_cleanup_portable(&args[i + 1..]);
                process::exit(code);
            }
            "--uninstall" => {
                do_uninstall = true;
            }
            "--hot-upgrade" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --hot-upgrade <binary_path>");
                    process::exit(2);
                }
                hot_upgrade_exe = Some(args[i].clone());
            }
            "--no-sync-installed" => {
                hot_sync_installed = false;
            }
            "--hot-reload" => {
                do_hot_reload = true;
            }
            "--hot-status" => {
                do_hot_status = true;
            }
            "--supervisor" => {
                run_as_supervisor = true;
            }
            "--worker" => {
                run_as_worker = true;
            }
            "--worker-pipe" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --worker-pipe");
                    process::exit(2);
                }
                worker_pipe = Some(args[i].clone());
            }
            "--purge-data" => {
                purge_data = true;
            }
            "--setup" => {
                do_setup = true;
            }
            "-p" | "--port" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --port");
                    process::exit(2);
                }
                port = args[i].parse().unwrap_or_else(|_| {
                    eprintln!("invalid port: {}", args[i]);
                    process::exit(2);
                });
            }
            "-b" | "--bind" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --bind");
                    process::exit(2);
                }
                bind_addr = args[i].clone();
            }
            "--data-dir" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("missing value for --data-dir");
                    process::exit(2);
                }
                data_dir = Some(PathBuf::from(&args[i]));
            }
            "--set-account" => {
                if i + 2 >= args.len() {
                    eprintln!("usage: --set-account <user> <password>");
                    process::exit(2);
                }
                set_account = Some((args[i + 1].clone(), args[i + 2].clone()));
                i += 2;
            }
            other => {
                eprintln!("unknown option: {}", other);
                process::exit(2);
            }
        }
        i += 1;
    }

    if check_port22 {
        if let Err(error) = service::check_port22(&bind_addr, &service_name) {
            eprintln!("{error}");
            process::exit(1);
        }
        return;
    }

    if let Some(exe_path) = hot_upgrade_exe {
        match hot_upgrade::cli_hot_upgrade(&service_name, &exe_path, hot_sync_installed) {
            Ok(json_out) => {
                println!("{}", json_out);
                return;
            }
            Err(e) => {
                eprintln!("hot-upgrade error: {}", e);
                process::exit(1);
            }
        }
    }

    if do_hot_reload {
        match hot_upgrade::cli_hot_reload(&service_name) {
            Ok(json_out) => {
                println!("{}", json_out);
                return;
            }
            Err(e) => {
                eprintln!("hot-reload error: {}", e);
                process::exit(1);
            }
        }
    }

    if do_hot_status {
        match hot_upgrade::cli_hot_status(&service_name) {
            Ok(json_out) => {
                println!("{}", json_out);
                return;
            }
            Err(e) => {
                eprintln!("hot-status error: {}", e);
                process::exit(1);
            }
        }
    }

    if run_as_worker {
        let pipe = match worker_pipe {
            Some(p) => p,
            None => {
                eprintln!("--worker requires --worker-pipe <endpoint>");
                process::exit(2);
            }
        };
        let accounts = match AccountStore::new(data_dir.clone()) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("worker account init error: {}", e);
                process::exit(1);
            }
        };
        let rt = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(r) => r,
            Err(e) => {
                eprintln!("failed to build worker tokio runtime: {}", e);
                process::exit(1);
            }
        };
        if let Err(e) = rt.block_on(hot_upgrade::run_worker(&pipe, port, accounts)) {
            eprintln!("worker fatal: {}", e);
            process::exit(1);
        }
        return;
    }

    if do_uninstall {
        match service::uninstall_service(&service_name, purge_data, data_dir.as_deref()) {
            Ok(()) => {
                println!("Stopped and removed service '{}'", service_name);
                return;
            }
            Err(e) => {
                eprintln!("uninstall error: {}", e);
                process::exit(1);
            }
        }
    }

    if run_as_service {
        if let Err(e) = service::run_service(&service_name, &bind_addr, port, data_dir) {
            eprintln!("service error: {}", e);
            process::exit(1);
        }
        return;
    }

    // Explicit --install-autostart must read portable data beside this binary rather than
    // inheriting DROPBEAR_*_DATA_DIR from a parent SSH service session.
    if do_install && data_dir.is_none() {
        env::remove_var("DROPBEAR_PLUS_DATA_DIR");
        env::remove_var("DROPBEAR_WIN_DATA_DIR");
    }

    let install_opts = service::InstallOptions {
        service_name: service_name.clone(),
        port,
        bind_addr: bind_addr.clone(),
        data_dir: data_dir.clone(),
        elevated_relaunch,
    };

    #[cfg(windows)]
    if startup_console {
        if service::is_interactive_console()
            && std::io::IsTerminal::is_terminal(&std::io::stdout())
            && env::var_os("SSH_CONNECTION").is_none()
            && !run_as_supervisor
            && set_account.is_none()
            && !do_setup
        {
            process::exit(service::startup::run(&install_opts, do_install));
        } else if !args.is_empty() {
            eprintln!("--startup-console requires a local interactive Windows console");
            process::exit(2);
        }
    }

    let accounts = match AccountStore::new(data_dir.clone()) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {}", e);
            process::exit(1);
        }
    };

    if let Some((u, p)) = set_account {
        if let Err(e) = accounts.write_account(&u, &p) {
            eprintln!("error writing account: {}", e);
            process::exit(1);
        }
        println!(
            "Account '{}' saved to {}",
            u,
            accounts.account_path().display()
        );
        if !do_install {
            return;
        }
    }

    if do_setup {
        if let Err(e) = accounts.prompt_first_run_setup() {
            eprintln!("setup error: {}", e);
            process::exit(1);
        }
        if !do_install {
            return;
        }
    }

    if do_install {
        if !accounts.has_account() {
            if let Err(e) = accounts.prompt_first_run_setup() {
                eprintln!(
                    "setup error: {} (or run --set-account <user> <password> first)",
                    e
                );
                process::exit(1);
            }
        }
        match service::install_service(&install_opts, &accounts.data_dir, false) {
            Ok(()) => {
                println!(
                    "Installed and started service '{}' on port {}",
                    service_name, port
                );
                return;
            }
            Err(e) => {
                eprintln!("install error: {}", e);
                process::exit(1);
            }
        }
    }

    if !accounts.has_account() {
        if service::is_interactive_console() {
            if let Err(e) = accounts.prompt_first_run_setup() {
                eprintln!("setup error: {}", e);
                process::exit(1);
            }
        } else if let Err(e) = accounts.load_account() {
            eprintln!(
                "error: {} (use --setup or --set-account <user> <password> to initialize)",
                e
            );
            process::exit(1);
        }
    }

    match service::prompt_register_autostart_if_interactive(&install_opts, &accounts.data_dir) {
        Ok(true) => {
            println!(
                "Installed and started service '{}' on port {}",
                service_name, port
            );
            return;
        }
        Ok(false) => {}
        Err(e) => {
            eprintln!("Installation stopped: {}", e);
            process::exit(1);
        }
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("failed to build tokio runtime: {}", e);
            process::exit(1);
        }
    };

    let run_res = if run_as_supervisor {
        rt.block_on(hot_upgrade::run_supervisor_with_shutdown(
            &service_name,
            &bind_addr,
            port,
            accounts,
            shutdown_signal(),
        ))
    } else {
        rt.block_on(server::run_ssh_server_with_shutdown(
            &bind_addr,
            port,
            accounts,
            shutdown_signal(),
        ))
    };
    if let Err(e) = run_res {
        eprintln!("fatal: {}", e);
        process::exit(1);
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    let _ = s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
