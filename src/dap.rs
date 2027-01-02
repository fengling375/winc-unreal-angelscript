//! Standard stdio Debug Adapter Protocol (DAP) server for Unreal Engine AngelScript.
//! Connects directly to Unreal Editor's debug server over TCP (default `127.0.0.1:27099`).

use crate::unreal_protocol::{
    FrameDecoder, MessageType, UnrealStackFrame, UnrealVariable, build_clear_breakpoints,
    build_disconnect, build_request_evaluate, build_request_variables, build_set_breakpoint,
    build_simple, build_start_debugging, parse_callstack, parse_evaluate, parse_set_breakpoint_ack,
    parse_stopped, parse_variables,
};
use crate::wire::{read_frame, write_frame};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufReader, Write};
use std::net::TcpStream;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const THREAD_ID: i64 = 1;

struct DapOut {
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    seq: AtomicI64,
}

impl DapOut {
    fn new<W: Write + Send + 'static>(w: W) -> Self {
        Self {
            writer: Arc::new(Mutex::new(Box::new(w))),
            seq: AtomicI64::new(1),
        }
    }

    fn send_response(&self, req: &Value, success: bool, body: Value, message: Option<&str>) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let req_seq = req.get("seq").and_then(Value::as_i64).unwrap_or(0);
        let command = req.get("command").and_then(Value::as_str).unwrap_or("");
        let mut msg = json!({
            "seq": seq,
            "type": "response",
            "request_seq": req_seq,
            "success": success,
            "command": command,
            "body": body
        });
        if let Some(m) = message {
            msg["message"] = Value::String(m.to_owned());
        }
        if let Ok(mut g) = self.writer.lock() {
            let _ = write_frame(&mut *g, &msg);
        }
    }

    fn send_event(&self, event: &str, body: Value) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let msg = json!({
            "seq": seq,
            "type": "event",
            "event": event,
            "body": body
        });
        if let Ok(mut g) = self.writer.lock() {
            let _ = write_frame(&mut *g, &msg);
        }
    }
}

struct PendingChannels {
    callstack: Option<Sender<Vec<UnrealStackFrame>>>,
    variables: Option<Sender<Vec<UnrealVariable>>>,
    evaluate: Option<Sender<UnrealVariable>>,
    server_version: i32,
}

impl Default for PendingChannels {
    fn default() -> Self {
        Self {
            callstack: None,
            variables: None,
            evaluate: None,
            server_version: 2,
        }
    }
}

/// Runs the stdio DAP server. `default_host` / `default_port` are the Unreal AngelScript
/// debug server used when a `launch` / `attach` request does not give its own `hostname` /
/// `port` (normally taken from the `--host` / `--port` command line arguments, which Winc
/// fills in from the `unrealHost` / `unrealPort` settings).
pub fn run_dap(default_host: String, default_port: u16) -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let out = Arc::new(DapOut::new(io::stdout()));
    run_dap_io(&mut reader, out, default_host, default_port)
}

pub fn run_dap_with_writer<R: io::BufRead, W: Write + Send + 'static>(
    reader: &mut R,
    writer: W,
    default_host: String,
    default_port: u16,
) -> io::Result<()> {
    run_dap_io(
        reader,
        Arc::new(DapOut::new(writer)),
        default_host,
        default_port,
    )
}

/// Picks the debug server address for a `launch` / `attach` request: a non-empty, non-template
/// `hostname` / positive `port` from the request's `arguments` wins, otherwise the CLI default
/// is used.
fn resolve_debug_target(args: &Value, default_host: &str, default_port: u16) -> (String, u16) {
    let host = args
        .get("hostname")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with("${"))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if default_host.trim().is_empty() {
                "127.0.0.1".to_owned()
            } else {
                default_host.trim().to_owned()
            }
        });
    let port = args
        .get("port")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
        })
        .filter(|&p| p > 0 && p <= 65535)
        .map(|p| p as u16)
        .unwrap_or(default_port);
    (host, port)
}

/// True when `raw` is a Windows UNC / device path, a POSIX `//host/share` network path, or
/// contains a NUL byte or a `..` component. `Path::is_absolute()` is not enough: on Unix
/// `\\server\share` is a plain relative component, so the raw string is inspected first.
fn is_unsafe_or_network_path(raw: &str) -> bool {
    if raw.is_empty() || raw.contains('\0') {
        return true;
    }
    // Windows UNC / device paths (`\\server\share`, `\\?\C:\x`, `\\.\pipe\...`) and POSIX
    // network paths (`//server/share`). Checked on the raw text because on Unix a
    // `\\server\share` string is a single ordinary relative path component.
    if raw.starts_with("\\\\") || raw.starts_with("//") || raw.starts_with("\\/") {
        return true;
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with("//") {
        return true;
    }
    // Windows drive-relative paths (`C:foo`, `C:`) are never local absolute files.
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (normalized.len() == 2 || bytes[2] != b'/')
    {
        return true;
    }
    for part in normalized.split('/') {
        if part == ".." {
            return true;
        }
    }
    Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
}

/// Validates a source path reported by the Unreal AngelScript debug server (or the Unreal
/// Editor diagnostics stream) before it is handed to Winc to open.
///
/// Returns the canonical, existing local regular file path as a string only when:
/// - `raw` is not a Windows UNC / device path (`\\server\share`, `\\?\...`, `\\.\...`),
///   not a `//server/share` network path, has no NUL byte and no `..` traversal component;
/// - the path names an existing local regular file;
/// - when `workspace_roots` is non-empty, the file is inside one of those roots.
///
/// Everything else returns `None`, and callers must omit `source.path` from the DAP frame so
/// Winc never opens an arbitrary file or triggers a Windows UNC network request.
pub fn sanitize_debug_source_path(raw: &str, workspace_roots: &[PathBuf]) -> Option<String> {
    if is_unsafe_or_network_path(raw) {
        return None;
    }
    let path = Path::new(raw);
    if !path.is_absolute() && workspace_roots.is_empty() {
        return None;
    }
    // Resolve relative paths against the first workspace root, never against the process CWD.
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace_roots[0].join(path)
    };
    // Follow symlinks, then require a regular file on disk.
    let canonical = std::fs::canonicalize(&candidate).ok()?;
    if !canonical.is_file() {
        return None;
    }
    if !workspace_roots.is_empty() {
        let inside = workspace_roots.iter().any(|root| {
            std::fs::canonicalize(root)
                .map(|canon_root| canonical.starts_with(&canon_root))
                .unwrap_or(false)
        });
        if !inside {
            return None;
        }
    }
    Some(canonical.to_string_lossy().into_owned())
}

/// Collects the workspace roots known to the session from the DAP `launch` / `attach`
/// arguments (`workspaceFolder`, `workspaceFolders`, `rootPath`, `cwd` and the directory of
/// `program`), falling back to the process working directory.
fn workspace_roots_from_launch(args: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |p: &str| {
        let trimmed = p.trim();
        if trimmed.is_empty() || is_unsafe_or_network_path(trimmed) {
            return;
        }
        let path = PathBuf::from(trimmed);
        if !path.is_absolute() {
            return;
        }
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        if !roots.contains(&canonical) {
            roots.push(canonical);
        }
    };
    if let Some(s) = args.get("workspaceFolder").and_then(Value::as_str) {
        push(s);
    }
    if let Some(list) = args.get("workspaceFolders").and_then(Value::as_array) {
        for item in list {
            if let Some(s) = item.as_str() {
                push(s);
            } else if let Some(s) = item.get("path").and_then(Value::as_str) {
                push(s);
            }
        }
    }
    if let Some(s) = args.get("rootPath").and_then(Value::as_str) {
        push(s);
    }
    if let Some(s) = args.get("cwd").and_then(Value::as_str) {
        push(s);
    }
    if let Some(program) = args.get("program").and_then(Value::as_str)
        && !is_unsafe_or_network_path(program)
        && let Some(parent) = Path::new(program).parent()
        && let Some(parent_str) = parent.to_str()
    {
        push(parent_str);
    }
    if roots.is_empty()
        && let Ok(cwd) = std::env::current_dir()
    {
        let canonical = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        roots.push(canonical);
    }
    roots
}

fn run_dap_io<R: io::BufRead>(
    reader: &mut R,
    out: Arc<DapOut>,
    default_host: String,
    default_port: u16,
) -> io::Result<()> {
    let mut tcp_tx: Option<Arc<Mutex<TcpStream>>> = None;
    let pending = Arc::new(Mutex::new(PendingChannels::default()));
    let mut next_bp_id: i32 = 1;
    let mut next_var_ref: i64 = 100;
    let mut var_handles: HashMap<i64, String> = HashMap::new();
    let mut workspace_roots: Vec<PathBuf> = Vec::new();

    while let Some(req) = read_frame(reader)? {
        if req.get("type").and_then(Value::as_str) != Some("request") {
            continue;
        }
        let cmd = req.get("command").and_then(Value::as_str).unwrap_or("");
        let args = req.get("arguments").cloned().unwrap_or(Value::Null);

        match cmd {
            "initialize" => {
                out.send_response(
                    &req,
                    true,
                    json!({
                        "supportsConfigurationDoneRequest": true,
                        "supportsEvaluateForHovers": true,
                        "supportsStepBack": false,
                        "supportsSetVariable": false,
                        "supportsFunctionBreakpoints": false,
                        "supportsConditionalBreakpoints": false,
                        "supportsTerminateRequest": true
                    }),
                    None,
                );
                out.send_event("initialized", json!({}));
            }
            "launch" | "attach" => {
                let (host, port) = resolve_debug_target(&args, &default_host, default_port);
                workspace_roots = workspace_roots_from_launch(&args);
                let addr = format!("{host}:{port}");
                // A launch without `port`/`hostname` is expected to use the CLI default, which
                // may be an unreachable remote host: keep the timeout short.
                let connect_addr = addr.parse::<std::net::SocketAddr>().ok();
                let connected = match connect_addr {
                    Some(sock) => TcpStream::connect_timeout(&sock, Duration::from_secs(3)),
                    None => TcpStream::connect(&addr),
                };
                match connected {
                    Ok(stream) => {
                        let reader_stream = stream.try_clone()?;
                        let shared_stream = Arc::new(Mutex::new(stream));
                        if let Ok(mut s) = shared_stream.lock() {
                            let _ = s.write_all(&build_start_debugging(2));
                        }
                        tcp_tx = Some(shared_stream);
                        let out_bg = Arc::clone(&out);
                        let pending_bg = Arc::clone(&pending);
                        thread::spawn(move || {
                            unreal_debug_reader(reader_stream, out_bg, pending_bg);
                        });
                        out.send_response(&req, true, json!({}), None);
                    }
                    Err(e) => {
                        out.send_response(
                            &req,
                            false,
                            json!({}),
                            Some(&format!(
                                "Failed to connect to Unreal AngelScript server at {addr}: {e}"
                            )),
                        );
                    }
                }
            }
            "configurationDone" => {
                out.send_response(&req, true, json!({}), None);
            }
            "setBreakpoints" => {
                let path = args
                    .pointer("/source/path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let module_name = infer_module_name(path);
                let mut bps_out = Vec::new();
                if let Some(stream) = &tcp_tx
                    && let Ok(mut s) = stream.lock()
                {
                    let _ = s.write_all(&build_clear_breakpoints(path, &module_name));
                    if let Some(bps) = args.get("breakpoints").and_then(Value::as_array) {
                        for bp in bps {
                            let line = bp.get("line").and_then(Value::as_i64).unwrap_or(1) as i32;
                            let id = next_bp_id;
                            next_bp_id += 1;
                            let _ =
                                s.write_all(&build_set_breakpoint(id, path, line, &module_name));
                            bps_out.push(json!({
                                "id": id,
                                "verified": true,
                                "line": line
                            }));
                        }
                    }
                }
                out.send_response(&req, true, json!({ "breakpoints": bps_out }), None);
            }
            "threads" => {
                out.send_response(
                    &req,
                    true,
                    json!({
                        "threads": [{ "id": THREAD_ID, "name": "Unreal AngelScript" }]
                    }),
                    None,
                );
            }
            "stackTrace" => {
                let frames = request_with_reply(&tcp_tx, &pending, |s, p| {
                    let (tx, rx) = mpsc::channel();
                    p.callstack = Some(tx);
                    let _ = s.write_all(&build_simple(MessageType::RequestCallStack));
                    rx
                })
                .unwrap_or_default();
                let dap_frames: Vec<Value> = frames
                    .into_iter()
                    .enumerate()
                    .map(|(idx, f)| {
                        let fname = Path::new(&f.source_path)
                            .file_name()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| f.source_path.clone());
                        // Stack frame paths come from the debug server: only pass a `path`
                        // to Winc when it is a local file inside the workspace. Network
                        // (UNC), traversal and out-of-workspace paths keep only the name.
                        let mut source = json!({ "name": fname });
                        if let Some(safe) =
                            sanitize_debug_source_path(&f.source_path, &workspace_roots)
                        {
                            source["path"] = Value::String(safe);
                        }
                        json!({
                            "id": idx,
                            "name": f.name,
                            "source": source,
                            "line": f.line.max(1),
                            "column": 1
                        })
                    })
                    .collect();
                let total = dap_frames.len();
                out.send_response(
                    &req,
                    true,
                    json!({ "stackFrames": dap_frames, "totalFrames": total }),
                    None,
                );
            }
            "scopes" => {
                let frame_id = args.get("frameId").and_then(Value::as_i64).unwrap_or(0);
                let locals_ref = next_var_ref;
                next_var_ref += 1;
                var_handles.insert(locals_ref, format!("{frame_id}:%local%"));
                let this_ref = next_var_ref;
                next_var_ref += 1;
                var_handles.insert(this_ref, format!("{frame_id}:%this%"));
                out.send_response(
                    &req,
                    true,
                    json!({
                        "scopes": [
                            { "name": "Locals", "variablesReference": locals_ref, "expensive": false },
                            { "name": "this", "variablesReference": this_ref, "expensive": false }
                        ]
                    }),
                    None,
                );
            }
            "variables" => {
                let vref = args
                    .get("variablesReference")
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let path = var_handles.get(&vref).cloned().unwrap_or_default();
                let vars = if !path.is_empty() {
                    request_with_reply(&tcp_tx, &pending, |s, p| {
                        let (tx, rx) = mpsc::channel();
                        p.variables = Some(tx);
                        let _ = s.write_all(&build_request_variables(&path));
                        rx
                    })
                    .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let dap_vars: Vec<Value> = vars
                    .into_iter()
                    .map(|v| {
                        let child_ref = if v.has_members {
                            let id = next_var_ref;
                            next_var_ref += 1;
                            var_handles.insert(id, format!("{path}.{}", v.name));
                            id
                        } else {
                            0
                        };
                        json!({
                            "name": v.name,
                            "value": v.value,
                            "type": v.type_name,
                            "variablesReference": child_ref
                        })
                    })
                    .collect();
                out.send_response(&req, true, json!({ "variables": dap_vars }), None);
            }
            "evaluate" => {
                let expr = args.get("expression").and_then(Value::as_str).unwrap_or("");
                let frame_id = args.get("frameId").and_then(Value::as_i64).unwrap_or(0) as i32;
                let res = request_with_reply(&tcp_tx, &pending, |s, p| {
                    let (tx, rx) = mpsc::channel();
                    p.evaluate = Some(tx);
                    let _ = s.write_all(&build_request_evaluate(expr, frame_id));
                    rx
                });
                match res {
                    Some(v) => {
                        let child_ref = if v.has_members {
                            let id = next_var_ref;
                            next_var_ref += 1;
                            var_handles.insert(id, format!("{frame_id}:{expr}"));
                            id
                        } else {
                            0
                        };
                        out.send_response(
                            &req,
                            true,
                            json!({
                                "result": v.value,
                                "type": v.type_name,
                                "variablesReference": child_ref
                            }),
                            None,
                        );
                    }
                    None => out.send_response(&req, false, json!({}), Some("Evaluate timed out")),
                }
            }
            "continue" => {
                send_simple(&tcp_tx, MessageType::Continue);
                out.send_response(&req, true, json!({ "allThreadsContinued": true }), None);
            }
            "next" => {
                send_simple(&tcp_tx, MessageType::StepOver);
                out.send_response(&req, true, json!({}), None);
            }
            "stepIn" => {
                send_simple(&tcp_tx, MessageType::StepIn);
                out.send_response(&req, true, json!({}), None);
            }
            "stepOut" => {
                send_simple(&tcp_tx, MessageType::StepOut);
                out.send_response(&req, true, json!({}), None);
            }
            "pause" => {
                send_simple(&tcp_tx, MessageType::Pause);
                out.send_response(&req, true, json!({}), None);
            }
            "disconnect" | "terminate" => {
                if let Some(stream) = tcp_tx.take()
                    && let Ok(mut s) = stream.lock()
                {
                    let _ = s.write_all(&build_simple(MessageType::StopDebugging));
                    let _ = s.write_all(&build_disconnect());
                }
                out.send_response(&req, true, json!({}), None);
                break;
            }
            _ => {
                out.send_response(&req, true, json!({}), None);
            }
        }
    }
    Ok(())
}

fn send_simple(tcp_tx: &Option<Arc<Mutex<TcpStream>>>, msg_type: MessageType) {
    if let Some(stream) = tcp_tx
        && let Ok(mut s) = stream.lock()
    {
        let _ = s.write_all(&build_simple(msg_type));
    }
}

fn request_with_reply<T, F>(
    tcp_tx: &Option<Arc<Mutex<TcpStream>>>,
    pending: &Arc<Mutex<PendingChannels>>,
    setup: F,
) -> Option<T>
where
    F: FnOnce(&mut TcpStream, &mut PendingChannels) -> Receiver<T>,
{
    let stream = tcp_tx.as_ref()?;
    let rx = {
        let mut s = stream.lock().ok()?;
        let mut p = pending.lock().ok()?;
        setup(&mut s, &mut p)
    };
    rx.recv_timeout(Duration::from_secs(3)).ok()
}

fn unreal_debug_reader(
    mut stream: TcpStream,
    out: Arc<DapOut>,
    pending: Arc<Mutex<PendingChannels>>,
) {
    let mut decoder = FrameDecoder::default();
    let mut buf = [0u8; 16384];
    loop {
        match io::Read::read(&mut stream, &mut buf) {
            Ok(0) | Err(_) => {
                out.send_event("terminated", json!({}));
                break;
            }
            Ok(n) => {
                for msg in decoder.push(&buf[..n]) {
                    match msg.msg_type() {
                        Some(MessageType::DebugServerVersion) => {
                            if let Some(v) = msg.reader().read_i32()
                                && let Ok(mut p) = pending.lock()
                            {
                                p.server_version = v;
                            }
                        }
                        Some(MessageType::HasStopped) => {
                            if let Some(st) = parse_stopped(&msg) {
                                out.send_event(
                                    "stopped",
                                    json!({
                                        "reason": st.reason,
                                        "description": st.description,
                                        "text": st.text,
                                        "threadId": THREAD_ID,
                                        "allThreadsStopped": true
                                    }),
                                );
                            }
                        }
                        Some(MessageType::HasContinued) => {
                            out.send_event(
                                "continued",
                                json!({
                                    "threadId": THREAD_ID,
                                    "allThreadsContinued": true
                                }),
                            );
                        }
                        Some(MessageType::CallStack) => {
                            if let Some(frames) = parse_callstack(&msg)
                                && let Ok(mut p) = pending.lock()
                                && let Some(tx) = p.callstack.take()
                            {
                                let _ = tx.send(frames);
                            }
                        }
                        Some(MessageType::Variables) => {
                            let ver = pending.lock().map(|p| p.server_version).unwrap_or(2);
                            if let Some(vars) = parse_variables(&msg, ver)
                                && let Ok(mut p) = pending.lock()
                                && let Some(tx) = p.variables.take()
                            {
                                let _ = tx.send(vars);
                            }
                        }
                        Some(MessageType::Evaluate) => {
                            if let Some(var) = parse_evaluate(&msg)
                                && let Ok(mut p) = pending.lock()
                                && let Some(tx) = p.evaluate.take()
                            {
                                let _ = tx.send(var);
                            }
                        }
                        Some(MessageType::SetBreakpoint) => {
                            if let Some((_file, line, id)) = parse_set_breakpoint_ack(&msg) {
                                out.send_event(
                                    "breakpoint",
                                    json!({
                                        "reason": "changed",
                                        "breakpoint": {
                                            "id": id,
                                            "verified": line > 0,
                                            "line": line
                                        }
                                    }),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn infer_module_name(path: &str) -> String {
    let norm = path.replace('\\', "/");
    let rel = if let Some(idx) = norm.find("/Script/") {
        &norm[idx + "/Script/".len()..]
    } else {
        Path::new(&norm)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&norm)
    };
    rel.trim_end_matches(".as").replace('/', ".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_ws(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc_as_dap_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Script")).unwrap();
        dir
    }

    #[test]
    fn resolve_debug_target_prefers_request_then_cli_defaults() {
        // Missing / templated values fall back to the CLI defaults.
        let empty = json!({});
        assert_eq!(
            resolve_debug_target(&empty, "10.1.2.3", 1234),
            ("10.1.2.3".to_owned(), 1234)
        );
        let template =
            json!({"hostname": "${setting:unrealHost}", "port": "${setting:unrealPort}"});
        assert_eq!(
            resolve_debug_target(&template, "10.1.2.3", 1234),
            ("10.1.2.3".to_owned(), 1234)
        );
        let blank = json!({"hostname": "  ", "port": 0});
        assert_eq!(
            resolve_debug_target(&blank, "10.1.2.3", 1234),
            ("10.1.2.3".to_owned(), 1234)
        );
        let out_of_range = json!({"port": 70000});
        assert_eq!(
            resolve_debug_target(&out_of_range, "10.1.2.3", 1234),
            ("10.1.2.3".to_owned(), 1234)
        );
        // Explicit request values win.
        let explicit = json!({"hostname": "192.168.1.10", "port": 27099});
        assert_eq!(
            resolve_debug_target(&explicit, "10.1.2.3", 1234),
            ("192.168.1.10".to_owned(), 27099)
        );
    }

    #[test]
    fn sanitize_debug_source_path_rejects_network_and_traversal() {
        let ws = temp_ws("sanitize_ws");
        let outside = temp_ws("sanitize_outside");
        let inside_file = ws.join("Script/Hero.as");
        std::fs::write(&inside_file, "class AHero {}\n").unwrap();
        let outside_file = outside.join("Secret.as");
        std::fs::write(&outside_file, "class ASecret {}\n").unwrap();
        let roots = vec![ws.clone()];

        for raw in [
            r"\\192.168.1.10\share\Hero.as",
            "//evil/share/Hero.as",
            r"\\?\UNC\host\share\a.as",
            r"\\?\C:\Windows\win.ini",
            r"\\.\pipe\x.as",
            "../../etc/passwd",
            "/Script/../etc/passwd",
            "C:relative\\Hero.as",
            "/Script/Hero.as\0.as",
            "",
        ] {
            assert!(
                sanitize_debug_source_path(raw, &roots).is_none(),
                "must reject {raw:?}"
            );
        }
        // Existing local file outside the workspace is rejected when roots are configured.
        assert!(
            sanitize_debug_source_path(outside_file.to_str().unwrap(), &roots).is_none(),
            "outside workspace must be rejected"
        );
        // A workspace file that does not exist is rejected too.
        assert!(
            sanitize_debug_source_path(ws.join("Script/Missing.as").to_str().unwrap(), &roots)
                .is_none()
        );
        // A directory is not a regular file.
        assert!(sanitize_debug_source_path(ws.join("Script").to_str().unwrap(), &roots).is_none());

        // A path inside the workspace is accepted and canonicalized.
        let accepted =
            sanitize_debug_source_path(inside_file.to_str().unwrap(), &roots).expect("inside");
        assert_eq!(
            std::fs::canonicalize(&accepted).unwrap(),
            std::fs::canonicalize(&inside_file).unwrap()
        );
        // Without configured roots only existing absolute local files pass.
        assert!(sanitize_debug_source_path(inside_file.to_str().unwrap(), &[]).is_some());
        assert!(sanitize_debug_source_path("Script/Hero.as", &[]).is_none());

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn workspace_roots_from_launch_reads_all_transport_fields() {
        let ws = temp_ws("roots_ws");
        let ws_str = ws.to_str().unwrap().to_owned();
        let args = json!({
            "workspaceFolder": ws_str,
            "workspaceFolders": [{"path": ws_str}],
            "rootPath": ws_str,
            "cwd": ws_str,
        });
        let roots = workspace_roots_from_launch(&args);
        assert_eq!(roots.len(), 1);
        assert_eq!(
            roots[0],
            std::fs::canonicalize(&ws).unwrap_or_else(|_| ws.clone())
        );
        let _ = std::fs::remove_dir_all(&ws);
    }
}
