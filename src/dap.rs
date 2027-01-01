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
use std::path::Path;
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

pub fn run_dap() -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let out = Arc::new(DapOut::new(io::stdout()));
    run_dap_io(&mut reader, out)
}

pub fn run_dap_with_writer<R: io::BufRead, W: Write + Send + 'static>(
    reader: &mut R,
    writer: W,
) -> io::Result<()> {
    run_dap_io(reader, Arc::new(DapOut::new(writer)))
}

fn run_dap_io<R: io::BufRead>(reader: &mut R, out: Arc<DapOut>) -> io::Result<()> {
    let mut tcp_tx: Option<Arc<Mutex<TcpStream>>> = None;
    let pending = Arc::new(Mutex::new(PendingChannels::default()));
    let mut next_bp_id: i32 = 1;
    let mut next_var_ref: i64 = 100;
    let mut var_handles: HashMap<i64, String> = HashMap::new();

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
                let host = args
                    .get("hostname")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("127.0.0.1");
                let port = args
                    .get("port")
                    .and_then(Value::as_u64)
                    .filter(|&p| p > 0 && p <= 65535)
                    .unwrap_or(27099) as u16;
                let addr = format!("{host}:{port}");
                match TcpStream::connect(&addr) {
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
                        json!({
                            "id": idx,
                            "name": f.name,
                            "source": { "name": fname, "path": f.source_path },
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
