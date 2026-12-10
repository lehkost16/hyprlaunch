use crate::config::{
    parse_time_condition, FailurePolicy, StepCondition, StepType, TimeCondition, WorkflowStep,
};
use crate::desktop::{find_desktop_file, parse_desktop_file, parse_exec_line, DesktopEntry};
use crate::health::is_executable_in_path;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

const COMMON_TERMINALS: &[&str] = &[
    "kitty",
    "alacritty",
    "wezterm",
    "foot",
    "ghostty",
    "gnome-terminal",
    "konsole",
    "xfce4-terminal",
    "xterm",
];

static IS_TUI: AtomicBool = AtomicBool::new(false);
static STATUS_VERSION: AtomicU64 = AtomicU64::new(0);

pub fn set_is_tui(val: bool) {
    IS_TUI.store(val, Ordering::Relaxed);
}

pub fn is_tui() -> bool {
    IS_TUI.load(Ordering::Relaxed)
}

pub fn status_version() -> u64 {
    STATUS_VERSION.load(Ordering::Acquire)
}

fn bump_status_version() {
    STATUS_VERSION.fetch_add(1, Ordering::Release);
}

macro_rules! log_info {
    ($($arg:tt)*) => {
        if !$crate::launcher::is_tui() {
            std::println!($($arg)*);
        }
    };
}

macro_rules! log_err {
    ($($arg:tt)*) => {
        if !$crate::launcher::is_tui() {
            std::eprintln!($($arg)*);
        }
    };
}

#[derive(Debug, Clone)]
pub struct CapturedClient {
    pub class: String,
    pub initial_class: String,
    pub workspace: Option<String>,
    pub workspace_id: i64,
}

fn hyprland_instance() -> Option<&'static (String, PathBuf)> {
    static INSTANCE: OnceLock<Option<(String, PathBuf)>> = OnceLock::new();
    INSTANCE
        .get_or_init(|| {
            let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
            let hypr_dir = Path::new(&xdg_runtime).join("hypr");

            if let Ok(sig) = std::env::var("HYPRLAND_INSTANCE_SIGNATURE") {
                if !sig.is_empty() {
                    let dir = hypr_dir.join(&sig);
                    if dir.is_dir() {
                        return Some((sig, dir));
                    }
                }
            }

            let entries = std::fs::read_dir(&hypr_dir).ok()?;
            let mut best: Option<(SystemTime, String, PathBuf)> = None;
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = std::fs::metadata(path.join(".socket.sock")) else {
                    continue;
                };
                let Ok(mtime) = meta.modified() else {
                    continue;
                };
                let Some(sig) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if best.as_ref().is_none_or(|(t, _, _)| mtime > *t) {
                    best = Some((mtime, sig.to_string(), path));
                }
            }
            best.map(|(_, sig, dir)| (sig, dir))
        })
        .as_ref()
}

pub fn get_socket1_path() -> Option<PathBuf> {
    let (_, dir) = hyprland_instance()?;
    let sock = dir.join(".socket.sock");
    sock.exists().then_some(sock)
}

pub fn get_socket2_path() -> Option<PathBuf> {
    let (_, dir) = hyprland_instance()?;
    let sock = dir.join(".socket2.sock");
    sock.exists().then_some(sock)
}

/// Sends a raw IPC request directly to Hyprland's `.socket.sock` (zero subprocesses).
fn hypr_ipc(request: &str) -> Result<String, Box<dyn std::error::Error>> {
    let sock = get_socket1_path().ok_or("Hyprland IPC socket (.socket.sock) not found")?;
    let mut stream = UnixStream::connect(&sock)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    stream.write_all(request.as_bytes())?;
    let mut response = String::new();
    stream.read_to_string(&mut response)?;
    Ok(response)
}

fn hypr_ipc_json(query: &str) -> Option<serde_json::Value> {
    let resp = hypr_ipc(query).ok()?;
    serde_json::from_str(&resp).ok()
}

fn lua_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Builds a Hyprland 0.56+/0.57 Lua `hl.dsp.exec_cmd(cmd, rules?)` expression.
/// Verified against Hyprland 0.57.2's `buildRuleFromTable`: `silent` belongs inside
/// `workspace = "<ws> silent"`, while focus suppression uses `no_initial_focus = true`.
fn build_exec_lua(cmd: &str, workspace: Option<&str>, silent: bool) -> String {
    let escaped_cmd = lua_escape(cmd);
    match (workspace.map(str::trim).filter(|w| !w.is_empty()), silent) {
        (Some(ws), true) => format!(
            "hl.dsp.exec_cmd(\"{escaped_cmd}\", {{ workspace = \"{} silent\", no_initial_focus = true }})",
            lua_escape(ws)
        ),
        (Some(ws), false) => format!(
            "hl.dsp.exec_cmd(\"{escaped_cmd}\", {{ workspace = \"{}\" }})",
            lua_escape(ws)
        ),
        (None, true) => {
            format!("hl.dsp.exec_cmd(\"{escaped_cmd}\", {{ no_initial_focus = true }})")
        }
        (None, false) => format!("hl.dsp.exec_cmd(\"{escaped_cmd}\")"),
    }
}

/// Translates classic Hyprland dispatch shorthand into Hyprland 0.57+ Lua `hl.dsp.*` syntax.
/// Passes native Lua expressions (`hl.dsp.*` / `hl.dispatch(...)`) through untouched.
fn translate_to_lua_dispatch(cmd: &str) -> String {
    let trimmed = cmd.trim();
    let clean = trimmed.strip_prefix("hyprctl dispatch ").unwrap_or(trimmed);

    if clean.starts_with("hl.dsp.") || clean.starts_with("hl.dispatch(") {
        return clean.to_string();
    }

    if clean.eq_ignore_ascii_case("killactive") {
        return "hl.dsp.window.close()".to_string();
    }
    if clean.eq_ignore_ascii_case("fullscreen") {
        return "hl.dsp.window.fullscreen({ action = \"toggle\" })".to_string();
    }
    if clean.eq_ignore_ascii_case("togglefloating") {
        return "hl.dsp.window.float({ action = \"toggle\" })".to_string();
    }
    if clean.eq_ignore_ascii_case("reload") {
        return "hl.dsp.reload_config()".to_string();
    }
    if let Some(ws) = clean.strip_prefix("workspace ") {
        return format!("hl.dsp.focus({{ workspace = \"{}\" }})", lua_escape(ws.trim()));
    }
    if let Some(ws) = clean.strip_prefix("movetoworkspacesilent ") {
        return format!(
            "hl.dsp.window.move({{ workspace = \"{}\", silent = true }})",
            lua_escape(ws.trim())
        );
    }
    if let Some(ws) = clean.strip_prefix("movetoworkspace ") {
        return format!(
            "hl.dsp.window.move({{ workspace = \"{}\" }})",
            lua_escape(ws.trim())
        );
    }
    if clean.eq_ignore_ascii_case("togglespecialworkspace") {
        return "hl.dsp.workspace.toggle_special()".to_string();
    }
    if let Some(name) = clean.strip_prefix("togglespecialworkspace ") {
        let name = name.trim();
        if name.is_empty() {
            return "hl.dsp.workspace.toggle_special()".to_string();
        }
        return format!("hl.dsp.workspace.toggle_special(\"{}\")", lua_escape(name));
    }
    if let Some(arg) = clean.strip_prefix("exec ") {
        return format!("hl.dsp.exec_cmd(\"{}\")", lua_escape(arg.trim()));
    }

    clean.to_string()
}

fn ipc_succeeded(resp: &str) -> bool {
    let t = resp.trim();
    t == "ok" || t.is_empty()
}

fn get_bin_name(exec: &[String]) -> Option<&str> {
    let first = exec.first()?;
    for arg in exec {
        let Some(base) = Path::new(arg).file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(base, "env" | "sh" | "bash" | "flatpak")
            || base.starts_with('-')
            || base.contains('=')
        {
            continue;
        }
        return Some(base);
    }
    Path::new(first).file_name().and_then(|s| s.to_str())
}

fn is_terminal_app(entry: &DesktopEntry) -> bool {
    if entry.terminal {
        return true;
    }
    get_bin_name(&entry.exec)
        .map(|b| COMMON_TERMINALS.iter().any(|t| b.eq_ignore_ascii_case(t)))
        .unwrap_or(false)
}

fn is_window_open(entry: &DesktopEntry) -> bool {
    let Some(val) = hypr_ipc_json("j/clients") else {
        return false;
    };
    let Some(arr) = val.as_array() else {
        return false;
    };

    let wm_class = entry.startup_wm_class.as_deref().unwrap_or("");
    let desktop_id = entry
        .filename
        .strip_suffix(".desktop")
        .unwrap_or(&entry.filename);
    let bin_name = get_bin_name(&entry.exec).unwrap_or("");

    let matches_token = |candidate: &str| {
        let clean = candidate.rsplit('.').next().unwrap_or(candidate);
        (!wm_class.is_empty()
            && (candidate.eq_ignore_ascii_case(wm_class) || clean.eq_ignore_ascii_case(wm_class)))
            || candidate.eq_ignore_ascii_case(desktop_id)
            || clean.eq_ignore_ascii_case(desktop_id)
            || (!bin_name.is_empty()
                && (candidate.eq_ignore_ascii_case(bin_name)
                    || clean.eq_ignore_ascii_case(bin_name)))
    };

    arr.iter().any(|client| {
        if !client.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true) {
            return false;
        }
        ["class", "initialClass"].iter().any(|field| {
            client
                .get(field)
                .and_then(|v| v.as_str())
                .is_some_and(matches_token)
        })
    })
}

/// Captures currently mapped Hyprland windows sorted by workspace for session snapshots.
pub fn capture_open_clients() -> Vec<CapturedClient> {
    let Some(val) = hypr_ipc_json("j/clients") else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let mut clients: Vec<CapturedClient> = arr
        .iter()
        .filter(|c| c.get("mapped").and_then(|v| v.as_bool()).unwrap_or(false))
        .filter_map(|c| {
            let class = c.get("class").and_then(|v| v.as_str()).unwrap_or("").trim();
            let initial = c
                .get("initialClass")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if class.is_empty() && initial.is_empty() {
                return None;
            }
            let ws_obj = c.get("workspace");
            let workspace_id = ws_obj.and_then(|w| w.get("id")).and_then(|v| v.as_i64()).unwrap_or(0);
            let workspace = ws_obj
                .and_then(|w| w.get("name"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);

            Some(CapturedClient {
                class: class.to_string(),
                initial_class: initial.to_string(),
                workspace,
                workspace_id,
            })
        })
        .collect();

    clients.sort_by_key(|c| c.workspace_id);
    clients
}

pub fn get_active_monitors() -> Vec<String> {
    if let Some(val) = hypr_ipc_json("j/monitors") {
        if let Some(arr) = val.as_array() {
            return arr
                .iter()
                .filter(|m| !m.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false))
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect();
        }
    }
    Vec::new()
}

pub fn resolve_workspace(
    workspace: Option<&str>,
    monitor_cond: Option<&str>,
    active_monitors: &[String],
) -> Option<String> {
    if let Some(cond) = monitor_cond {
        // Syntax: "HDMI-A-1?3:1"
        if let Some((monitor, rest)) = cond.split_once('?') {
            if let Some((true_ws, false_ws)) = rest.split_once(':') {
                let connected = active_monitors.iter().any(|m| m == monitor.trim());
                let resolved = if connected { true_ws } else { false_ws };
                return Some(resolved.trim().to_string());
            }
        }
    }
    workspace.map(String::from)
}

pub fn get_terminal_emulator() -> Option<String> {
    static TERMINAL: OnceLock<Option<String>> = OnceLock::new();
    TERMINAL
        .get_or_init(|| {
            if let Ok(term) = std::env::var("TERMINAL") {
                if !term.is_empty() {
                    return Some(term);
                }
            }
            COMMON_TERMINALS
                .iter()
                .find(|t| is_executable_in_path(t))
                .map(|t| (*t).to_string())
        })
        .clone()
}

fn shell_quote_arg(arg: &str) -> String {
    if arg.contains([' ', '"', '\'']) {
        format!("'{}'", arg.replace('\'', "'\\''"))
    } else {
        arg.to_string()
    }
}

fn wrap_in_terminal(cmd: &str) -> String {
    if let Some(term) = get_terminal_emulator() {
        format!("{term} -e sh -c \"{}\"", cmd.replace('"', "\\\""))
    } else {
        cmd.to_string()
    }
}

pub fn launch_step(
    desktop: &str,
    workspace: Option<&str>,
    silent: Option<bool>,
    monitor_cond: Option<&str>,
    terminal_opt: Option<bool>,
) -> Result<(), Box<dyn std::error::Error>> {
    let monitors = monitor_cond.map(|_| get_active_monitors());
    launch_step_with_monitors(
        desktop,
        workspace,
        silent,
        monitor_cond,
        terminal_opt,
        monitors.as_deref(),
    )
}

fn launch_step_with_monitors(
    desktop: &str,
    workspace: Option<&str>,
    silent: Option<bool>,
    monitor_cond: Option<&str>,
    terminal_opt: Option<bool>,
    active_monitors: Option<&[String]>,
) -> Result<(), Box<dyn std::error::Error>> {
    let resolved_ws = match (monitor_cond, active_monitors) {
        (Some(cond), Some(monitors)) => resolve_workspace(workspace, Some(cond), monitors),
        (Some(cond), None) => {
            let monitors = get_active_monitors();
            resolve_workspace(workspace, Some(cond), &monitors)
        }
        (None, _) => workspace.map(String::from),
    };

    let entry = if let Some(path) = find_desktop_file(desktop) {
        parse_desktop_file(&path)
            .ok_or_else(|| format!("Failed to parse desktop file at: {}", path.display()))?
    } else {
        let exec_args = parse_exec_line(desktop).unwrap_or_else(|| vec![desktop.to_string()]);
        DesktopEntry {
            filename: desktop.to_string(),
            file_path: PathBuf::new(),
            name: "Custom Command".to_string(),
            exec: exec_args,
            path: None,
            hidden: false,
            terminal: false,
            startup_wm_class: None,
        }
    };

    if entry.exec.is_empty() {
        return Err("Desktop file has an empty Exec command".into());
    }

    if !is_terminal_app(&entry) && is_window_open(&entry) {
        log_info!("Application '{}' is already running. Skipping.", entry.name);
        return Ok(());
    }

    let joined_cmd = entry
        .exec
        .iter()
        .map(|a| shell_quote_arg(a))
        .collect::<Vec<_>>()
        .join(" ");

    let full_exec_cmd = match &entry.path {
        Some(work_dir) => format!(
            "sh -c \"cd '{}' && exec {}\"",
            work_dir.replace('\'', "'\\''"),
            joined_cmd
        ),
        None => joined_cmd,
    };

    let run_in_terminal = terminal_opt.unwrap_or(entry.terminal);
    let final_exec_cmd = if run_in_terminal {
        log_info!("Launching {} in terminal...", entry.name);
        wrap_in_terminal(&full_exec_cmd)
    } else {
        log_info!("Launching {}...", entry.name);
        full_exec_cmd
    };

    let lua = build_exec_lua(&final_exec_cmd, resolved_ws.as_deref(), silent.unwrap_or(false));
    let resp = hypr_ipc(&format!("dispatch {lua}"))?;
    if !ipc_succeeded(&resp) {
        return Err(format!("Hyprland exec failed: {}", resp.trim()).into());
    }
    Ok(())
}

pub fn run_script_step(
    command: &str,
    dir: Option<&str>,
    terminal_opt: Option<bool>,
) -> Result<(), Box<dyn std::error::Error>> {
    let final_cmd = if terminal_opt.unwrap_or(false) {
        wrap_in_terminal(command)
    } else {
        command.to_string()
    };

    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(&final_cmd);
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    Ok(())
}

pub fn notify_step(title: &str, body: &str) -> Result<(), Box<dyn std::error::Error>> {
    Command::new("notify-send")
        .arg(title)
        .arg(body)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

pub fn dispatch_step(cmd: &str) -> Result<(), Box<dyn std::error::Error>> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return Err("Hyprland dispatch command is empty".into());
    }

    let lua = translate_to_lua_dispatch(trimmed);
    log_info!("Dispatching Hyprland Lua: {lua}");
    let req = if lua.starts_with("hl.dispatch(") {
        format!("eval {lua}")
    } else {
        format!("dispatch {lua}")
    };

    let resp = hypr_ipc(&req)?;
    if !ipc_succeeded(&resp) {
        return Err(format!("Hyprland dispatch failed: {}", resp.trim()).into());
    }
    Ok(())
}

pub fn is_on_battery() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_bat = path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.starts_with("BAT"));
        if !is_bat {
            continue;
        }
        if let Ok(status) = std::fs::read_to_string(path.join("status")) {
            if status.trim().eq_ignore_ascii_case("discharging") {
                return true;
            }
        }
    }
    false
}

pub fn is_process_running(name: &str) -> bool {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    let check_cmdline = name.len() > 15;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let path = entry.path();
        if let Ok(comm) = std::fs::read_to_string(path.join("comm")) {
            if comm.trim_end_matches('\n') == name {
                return true;
            }
        }
        if check_cmdline {
            if let Ok(cmdline) = std::fs::read(path.join("cmdline")) {
                if let Some(arg0) = cmdline.split(|&b| b == 0).next() {
                    if let Ok(arg0_str) = std::str::from_utf8(arg0) {
                        if Path::new(arg0_str).file_name().and_then(|s| s.to_str()) == Some(name) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn get_local_minutes() -> Option<u32> {
    let output = Command::new("date").arg("+%H:%M").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    crate::config::parse_hhmm(text)
}

pub fn evaluate_time_condition(time_cond: &str) -> bool {
    let Some(curr_mins) = get_local_minutes() else {
        return true;
    };
    match parse_time_condition(time_cond) {
        Some(TimeCondition::After(t)) => curr_mins >= t,
        Some(TimeCondition::Before(t)) => curr_mins <= t,
        Some(TimeCondition::Between(start, end)) if start <= end => {
            curr_mins >= start && curr_mins <= end
        }
        Some(TimeCondition::Between(start, end)) => curr_mins >= start || curr_mins <= end,
        None => true,
    }
}

pub fn evaluate_step_condition(cond: &StepCondition) -> bool {
    if let Some(on_battery) = cond.if_battery {
        if is_on_battery() != on_battery {
            return false;
        }
    }
    if let Some(ref proc_name) = cond.if_process_not_running {
        if is_process_running(proc_name) {
            return false;
        }
    }
    if let Some(ref time_cond) = cond.if_time {
        if !evaluate_time_condition(time_cond) {
            return false;
        }
    }
    true
}

pub fn execute_step(step: &WorkflowStep) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(ref cond) = step.condition {
        if !evaluate_step_condition(cond) {
            log_info!("Skipping step (condition not met).");
            return Ok(());
        }
    }
    execute_step_unchecked(step, None)
}

fn execute_step_unchecked(
    step: &WorkflowStep,
    active_monitors: Option<&[String]>,
) -> Result<(), Box<dyn std::error::Error>> {
    match &step.step_type {
        StepType::Launch {
            desktop,
            workspace,
            silent,
            monitor_cond,
            terminal,
            ..
        } => launch_step_with_monitors(
            desktop,
            workspace.as_deref(),
            *silent,
            monitor_cond.as_deref(),
            *terminal,
            active_monitors,
        ),
        StepType::RunScript {
            command,
            dir,
            terminal,
        } => {
            log_info!("Running custom command...");
            run_script_step(command, dir.as_deref(), *terminal)
        }
        StepType::Wait { ms } => {
            log_info!("Waiting {ms}ms...");
            thread::sleep(Duration::from_millis(*ms));
            Ok(())
        }
        StepType::WaitForWindow { class, timeout_ms } => wait_for_window(class, *timeout_ms),
        StepType::Notify { title, body } => {
            log_info!("Sending notification: \"{title}\"...");
            notify_step(title, body)
        }
        StepType::Dispatch { command } => dispatch_step(command),
    }
}

fn class_matches(candidate: &str, expected: &str) -> bool {
    let clean = candidate.rsplit('.').next().unwrap_or(candidate);
    candidate.eq_ignore_ascii_case(expected) || clean.eq_ignore_ascii_case(expected)
}

fn wait_for_window(class: &str, timeout_ms: u64) -> Result<(), Box<dyn std::error::Error>> {
    let expected = class.trim();
    if expected.is_empty() {
        return Err("Window class cannot be empty".into());
    }

    log_info!("Waiting for window class '{expected}' (timeout {timeout_ms}ms)...");
    let timeout = Duration::from_millis(timeout_ms);
    let started = Instant::now();

    let check_existing = || -> bool {
        let Some(val) = hypr_ipc_json("j/clients") else {
            return false;
        };
        val.as_array().is_some_and(|arr| {
            arr.iter().any(|client| {
                if !client.get("mapped").and_then(|v| v.as_bool()).unwrap_or(true) {
                    return false;
                }
                ["class", "initialClass"].iter().any(|field| {
                    client
                        .get(field)
                        .and_then(|v| v.as_str())
                        .is_some_and(|v| class_matches(v, expected))
                })
            })
        })
    };

    if check_existing() {
        return Ok(());
    }

    if let Some(sock_path) = get_socket2_path() {
        if let Ok(stream) = UnixStream::connect(&sock_path) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut reader = BufReader::new(stream);
            let mut line = String::new();

            while started.elapsed() < timeout {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        if let Some(payload) = line.trim().strip_prefix("openwindow>>") {
                            if let Some(win_class) = payload.split(',').nth(2) {
                                if class_matches(win_class, expected) {
                                    return Ok(());
                                }
                            }
                        }
                    }
                    Err(ref e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        continue;
                    }
                    Err(_) => break,
                }
            }
            if started.elapsed() >= timeout {
                return Err(format!(
                    "Timed out waiting for window class '{expected}' after {timeout_ms}ms"
                )
                .into());
            }
        }
    }

    loop {
        if check_existing() {
            return Ok(());
        }
        let elapsed = started.elapsed();
        if elapsed >= timeout {
            return Err(format!(
                "Timed out waiting for window class '{expected}' after {timeout_ms}ms"
            )
            .into());
        }
        thread::sleep(Duration::from_millis(150).min(timeout.saturating_sub(elapsed)));
    }
}

#[derive(Debug, Clone)]
pub struct LaunchStatus {
    pub workflow_name: String,
    pub current_step: usize,
    pub total_steps: usize,
    pub step_description: String,
    pub run_state: WorkflowRunState,
    pub step_states: Vec<StepRunState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowRunState {
    Running,
    Completed,
    CompletedWithErrors,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepRunState {
    Pending,
    Running,
    Succeeded,
    Skipped,
    Failed(String),
}

pub fn get_launch_status() -> &'static Mutex<Option<LaunchStatus>> {
    static STATUS: OnceLock<Mutex<Option<LaunchStatus>>> = OnceLock::new();
    STATUS.get_or_init(|| Mutex::new(None))
}

pub fn is_workflow_running() -> bool {
    get_launch_status()
        .lock()
        .ok()
        .and_then(|status| {
            status
                .as_ref()
                .map(|s| s.run_state == WorkflowRunState::Running)
        })
        .unwrap_or(false)
}

fn update_status(f: impl FnOnce(&mut LaunchStatus)) {
    if let Ok(mut guard) = get_launch_status().lock() {
        if let Some(status) = guard.as_mut() {
            f(status);
            bump_status_version();
        }
    }
}

pub fn launch_workflow_with_policy(
    workflow_name: &str,
    steps: &[WorkflowStep],
    on_error: FailurePolicy,
) -> Result<(), Box<dyn std::error::Error>> {
    let total = steps.len();

    {
        let mut status = get_launch_status()
            .lock()
            .map_err(|_| "Workflow status lock is unavailable")?;
        if status
            .as_ref()
            .is_some_and(|s| s.run_state == WorkflowRunState::Running)
        {
            return Err("A workflow is already running".into());
        }
        *status = Some(LaunchStatus {
            workflow_name: workflow_name.to_string(),
            current_step: 0,
            total_steps: total,
            step_description: "Preparing workflow".to_string(),
            run_state: WorkflowRunState::Running,
            step_states: vec![StepRunState::Pending; total],
        });
        bump_status_version();
    }

    let cached_monitors: Option<Vec<String>> = steps
        .iter()
        .any(|s| matches!(&s.step_type, StepType::Launch { monitor_cond: Some(_), .. }))
        .then(get_active_monitors);
    let monitors_ref = cached_monitors.as_deref();

    let mut had_errors = false;
    let mut idx = 0;
    while idx < steps.len() {
        let is_parallel_launch = matches!(
            &steps[idx].step_type,
            StepType::Launch { parallel: true, .. }
        );
        let end = if is_parallel_launch {
            let mut e = idx + 1;
            while e < steps.len()
                && matches!(&steps[e].step_type, StepType::Launch { parallel: true, .. })
            {
                e += 1;
            }
            e
        } else {
            idx + 1
        };

        let group = &steps[idx..end];
        let mut runnable = Vec::new();
        for (offset, grouped_step) in group.iter().enumerate() {
            let step_idx = idx + offset;
            let condition_met = grouped_step
                .condition
                .as_ref()
                .map(evaluate_step_condition)
                .unwrap_or(true);
            update_status(|s| {
                s.current_step = step_idx + 1;
                s.step_description = match &grouped_step.step_type {
                    StepType::Launch { desktop, .. } if group.len() > 1 => {
                        format!("Launching {desktop} (parallel group)")
                    }
                    _ => desc_for_step(grouped_step),
                };
                s.step_states[step_idx] = if condition_met {
                    StepRunState::Running
                } else {
                    StepRunState::Skipped
                };
            });
            if condition_met {
                runnable.push((step_idx, grouped_step));
            }
        }

        if is_parallel_launch && runnable.len() > 1 {
            let results = thread::scope(|scope| {
                let handles: Vec<_> = runnable
                    .iter()
                    .map(|&(step_idx, grouped_step)| {
                        let handle = scope.spawn(move || {
                            execute_step_unchecked(grouped_step, monitors_ref)
                                .map_err(|e| e.to_string())
                        });
                        (step_idx, handle)
                    })
                    .collect();
                handles
                    .into_iter()
                    .map(|(step_idx, h)| {
                        let res = h
                            .join()
                            .unwrap_or_else(|_| Err("Step thread panicked".to_string()));
                        (step_idx, res)
                    })
                    .collect::<Vec<_>>()
            });
            for (step_idx, result) in results {
                match result {
                    Ok(()) => set_step_state(step_idx, StepRunState::Succeeded),
                    Err(error) => {
                        had_errors = true;
                        log_err!("Error executing workflow step: {error}");
                        set_step_state(step_idx, StepRunState::Failed(error));
                    }
                }
            }
        } else if let Some(&(step_idx, grouped_step)) = runnable.first() {
            match execute_step_unchecked(grouped_step, monitors_ref) {
                Ok(()) => set_step_state(step_idx, StepRunState::Succeeded),
                Err(error) => {
                    had_errors = true;
                    log_err!("Error executing workflow step: {error}");
                    set_step_state(step_idx, StepRunState::Failed(error.to_string()));
                }
            }
        }

        idx = end;
        if had_errors && on_error == FailurePolicy::Stop {
            update_status(|s| {
                for state in s.step_states.iter_mut().skip(idx) {
                    *state = StepRunState::Skipped;
                }
            });
            break;
        }
    }

    update_status(|s| {
        s.current_step = total;
        s.step_description = if had_errors {
            "Workflow finished with errors".to_string()
        } else {
            "Workflow finished successfully".to_string()
        };
        s.run_state = if had_errors {
            WorkflowRunState::CompletedWithErrors
        } else {
            WorkflowRunState::Completed
        };
    });

    Ok(())
}

fn desc_for_step(step: &WorkflowStep) -> String {
    match &step.step_type {
        StepType::Launch { desktop, .. } => format!("Launching {desktop}"),
        StepType::RunScript { command, .. } => format!(
            "Running script: {}",
            command.chars().take(30).collect::<String>()
        ),
        StepType::Wait { ms } => format!("Waiting {ms}ms"),
        StepType::WaitForWindow { class, .. } => format!("Waiting for window: {class}"),
        StepType::Notify { title, .. } => format!("Notification: {title}"),
        StepType::Dispatch { command } => {
            format!("Dispatch: {}", command.chars().take(30).collect::<String>())
        }
    }
}

fn set_step_state(index: usize, state: StepRunState) {
    update_status(|s| {
        s.current_step = index + 1;
        s.step_states[index] = state;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resolve_workspace() {
        let active = vec!["HDMI-A-1".to_string(), "eDP-1".to_string()];

        assert_eq!(
            resolve_workspace(Some("1"), Some("HDMI-A-1?3:1"), &active),
            Some("3".to_string())
        );
        assert_eq!(
            resolve_workspace(Some("1"), Some("DP-1?3:1"), &active),
            Some("1".to_string())
        );
        assert_eq!(
            resolve_workspace(Some("5"), None, &active),
            Some("5".to_string())
        );
        assert_eq!(resolve_workspace(None, None, &active), None);
    }

    #[test]
    fn test_build_exec_lua_rules() {
        assert_eq!(
            build_exec_lua("firefox", Some("2"), true),
            r#"hl.dsp.exec_cmd("firefox", { workspace = "2 silent", no_initial_focus = true })"#
        );
        assert_eq!(
            build_exec_lua("kitty", Some("1"), false),
            r#"hl.dsp.exec_cmd("kitty", { workspace = "1" })"#
        );
        assert_eq!(
            build_exec_lua("wechat", None, true),
            r#"hl.dsp.exec_cmd("wechat", { no_initial_focus = true })"#
        );
        assert_eq!(
            build_exec_lua("wechat", None, false),
            r#"hl.dsp.exec_cmd("wechat")"#
        );
    }

    #[test]
    fn test_translate_to_lua_dispatch() {
        assert_eq!(
            translate_to_lua_dispatch("workspace 2"),
            r#"hl.dsp.focus({ workspace = "2" })"#
        );
        assert_eq!(
            translate_to_lua_dispatch("killactive"),
            "hl.dsp.window.close()"
        );
        assert_eq!(
            translate_to_lua_dispatch("movetoworkspacesilent 4"),
            r#"hl.dsp.window.move({ workspace = "4", silent = true })"#
        );
        assert_eq!(
            translate_to_lua_dispatch(r#"hl.dsp.focus({ workspace = "3" })"#),
            r#"hl.dsp.focus({ workspace = "3" })"#
        );
    }

    #[test]
    fn test_class_matches_reverse_dns() {
        assert!(class_matches("app.liten.Gram", "Gram"));
        assert!(class_matches("app.liten.Gram", "app.liten.gram"));
        assert!(!class_matches("firefox", "kitty"));
    }
}
