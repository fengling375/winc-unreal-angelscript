//! Standard stdio Language Server Protocol (LSP) server for Unreal Engine AngelScript.
//! Combines offline pure-Rust `.as` workspace indexing with live Unreal Editor TCP 27099 reflection.

use crate::as_parser::{Span, TypeKind, ident_span_at, member_access_chain_at, word_context_at};
use crate::type_db::{TypeDatabase, path_to_uri, uri_to_path};
use crate::unreal_protocol::{
    FrameDecoder, MessageType, build_disconnect, build_request_debug_database,
    parse_debug_database_json, parse_diagnostics,
};
use crate::wire::{read_frame, write_frame};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{self, BufReader, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Clone)]
struct SharedOut {
    inner: Arc<Mutex<Box<dyn Write + Send>>>,
}

impl SharedOut {
    fn new<W: Write + Send + 'static>(w: W) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Box::new(w))),
        }
    }

    fn send(&self, value: &Value) {
        if let Ok(mut guard) = self.inner.lock() {
            let _ = write_frame(&mut *guard, value);
        }
    }
}

struct LspState {
    db: TypeDatabase,
    unreal_diagnostics: HashMap<String, Vec<Value>>,
    shutdown_requested: bool,
    /// Primary workspace root (first root from `initialize`), used as the offline UE cache key.
    workspace_root: Option<PathBuf>,
}

impl LspState {
    fn new() -> Self {
        Self {
            db: TypeDatabase::new(),
            unreal_diagnostics: HashMap::new(),
            shutdown_requested: false,
            workspace_root: None,
        }
    }

    fn combined_diagnostics(&self, uri: &str) -> Vec<Value> {
        let mut out = Vec::new();
        if let Some(m) = self.db.modules.get(uri) {
            for d in &m.diagnostics {
                out.push(json!({
                    "range": span_to_lsp(d.span),
                    "severity": if d.is_error { 1 } else { 2 },
                    "source": "winc-as",
                    "message": d.message,
                }));
            }
        }
        if let Some(ue) = self.unreal_diagnostics.get(uri) {
            out.extend(ue.iter().cloned());
        }
        out
    }
}

pub fn run_lsp(host: String, port: u16) -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let out = SharedOut::new(io::stdout());
    run_lsp_io(&mut reader, out, host, port)
}

fn run_lsp_io<R: io::BufRead>(
    reader: &mut R,
    out: SharedOut,
    host: String,
    port: u16,
) -> io::Result<()> {
    let state = Arc::new(Mutex::new(LspState::new()));
    let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));

    // Background Unreal Editor TCP 27099 sync thread
    {
        let state_bg = Arc::clone(&state);
        let out_bg = out.clone();
        let stop_bg = Arc::clone(&stop_flag);
        thread::spawn(move || {
            unreal_bridge_loop(&host, port, state_bg, out_bg, stop_bg);
        });
    }

    while let Some(msg) = read_frame(reader)? {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => {
                if let Ok(mut st) = state.lock() {
                    let roots = extract_roots(&params);
                    st.workspace_root = roots.first().cloned();
                    for root in &roots {
                        st.db.index_workspace(root);
                    }
                    // Restore the offline UE reflection cache for this workspace (or for the
                    // default slot when the client gave no root).
                    let cache_root = st.workspace_root.clone();
                    st.db.load_unreal_database_cache(cache_root.as_deref());
                }
                let result = json!({
                    "capabilities": {
                        "textDocumentSync": 1,
                        "completionProvider": {
                            "triggerCharacters": [".", ":"],
                            "resolveProvider": false
                        },
                        "hoverProvider": true,
                        "definitionProvider": true,
                        "referencesProvider": true,
                        "documentSymbolProvider": true,
                        "workspaceSymbolProvider": true,
                        "signatureHelpProvider": {
                            "triggerCharacters": ["(", ","]
                        },
                        "renameProvider": {
                            "prepareProvider": true
                        }
                    },
                    "serverInfo": {
                        "name": "winc-unreal-as",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                });
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "initialized" => {}
            "shutdown" => {
                if let Ok(mut st) = state.lock() {
                    st.shutdown_requested = true;
                }
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": Value::Null}));
                }
            }
            "exit" => {
                break;
            }
            "textDocument/didOpen" => {
                if let Some(td) = params.get("textDocument") {
                    let uri = td.get("uri").and_then(Value::as_str).unwrap_or("");
                    let text = td.get("text").and_then(Value::as_str).unwrap_or("");
                    let path = uri_to_path(uri);
                    let diags = if let Ok(mut st) = state.lock() {
                        st.db.update_document(uri, &path, text.to_owned());
                        st.combined_diagnostics(uri)
                    } else {
                        Vec::new()
                    };
                    publish_diagnostics(&out, uri, diags);
                }
            }
            "textDocument/didChange" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(changes) = params.get("contentChanges").and_then(Value::as_array)
                    && let Some(last) = changes.last()
                    && let Some(text) = last.get("text").and_then(Value::as_str)
                {
                    let path = uri_to_path(uri);
                    let diags = if let Ok(mut st) = state.lock() {
                        st.db.update_document(uri, &path, text.to_owned());
                        st.combined_diagnostics(uri)
                    } else {
                        Vec::new()
                    };
                    publish_diagnostics(&out, uri, diags);
                }
            }
            "textDocument/didClose" => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !uri.is_empty() {
                    publish_diagnostics(&out, uri, Vec::new());
                }
            }
            "textDocument/completion" => {
                let result = handle_completion(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/hover" => {
                let result = handle_hover(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/definition" => {
                let result = handle_definition(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/references" => {
                let result = handle_references(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/documentSymbol" => {
                let result = handle_document_symbols(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "workspace/symbol" => {
                let result = handle_workspace_symbols(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/signatureHelp" => {
                let result = handle_signature_help(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/prepareRename" => {
                let result = handle_prepare_rename(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            "textDocument/rename" => {
                let result = handle_rename(&state, &params);
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": result}));
                }
            }
            _ => {
                if let Some(id) = id {
                    out.send(&json!({"jsonrpc": "2.0", "id": id, "result": Value::Null}));
                }
            }
        }
    }

    stop_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

fn unreal_bridge_loop(
    host: &str,
    port: u16,
    state: Arc<Mutex<LspState>>,
    out: SharedOut,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    let addr = format!("{host}:{port}");
    let socket = addr
        .parse()
        .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    // Reconnect backoff: 500 ms, doubling up to 5 s. It grows whenever a connection fails or
    // closes without delivering any message, and resets as soon as a server message arrives.
    let mut backoff = BRIDGE_BACKOFF_MIN;
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        let mut received_message = false;
        if let Ok(mut stream) = TcpStream::connect_timeout(&socket, Duration::from_secs(2)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            if let Ok(mut st) = state.lock() {
                st.db.unreal_connected = true;
            }
            // A live server that stays connected without closing is polled; the backoff
            // resets so the next reconnect after a future drop starts at the minimum.
            backoff = BRIDGE_BACKOFF_MIN;
            let _ = stream.write_all(&build_request_debug_database());
            let mut decoder = FrameDecoder::default();
            let mut buf = [0u8; 16384];
            // Real UE-AS streams thousands of `DebugDatabase` chunks followed by
            // `DebugDatabaseFinished`. Accumulate all chunks in memory and flush the
            // merged JSON map once (on `DebugDatabaseFinished`, idle timeout, or EOF)
            // so later chunks never overwrite earlier ones in `.ue-db.json`.
            let mut accumulated_db = serde_json::Map::new();
            let mut cache_dirty = false;
            let flush_cache = |accumulated: &serde_json::Map<String, Value>, dirty: &mut bool| {
                if !*dirty || accumulated.is_empty() {
                    return;
                }
                let root = state.lock().ok().map(|st| st.workspace_root.clone());
                if let Some(root) = root {
                    let _ = TypeDatabase::save_unreal_database_cache(
                        root.as_deref(),
                        &Value::Object(accumulated.clone()),
                    );
                }
                *dirty = false;
            };

            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                match io::Read::read(&mut stream, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let messages = decoder.push(&buf[..n]);
                        if !messages.is_empty() {
                            received_message = true;
                        }
                        for msg in messages {
                            match msg.msg_type() {
                                Some(MessageType::DebugDatabaseSettings) => {
                                    accumulated_db.clear();
                                    cache_dirty = false;
                                }
                                Some(MessageType::DebugDatabase) => {
                                    if let Some(val) = parse_debug_database_json(&msg) {
                                        if let Ok(mut st) = state.lock() {
                                            st.db.ingest_unreal_database(&val);
                                        }
                                        if let Value::Object(map) = val {
                                            for (k, v) in map {
                                                accumulated_db.insert(k, v);
                                            }
                                            cache_dirty = true;
                                        }
                                    }
                                }
                                Some(MessageType::DebugDatabaseFinished) => {
                                    flush_cache(&accumulated_db, &mut cache_dirty);
                                }
                                Some(MessageType::Diagnostics) => {
                                    if let Some(pkt) = parse_diagnostics(&msg) {
                                        // Unreal Editor reports absolute local paths. A path
                                        // that is not a plain local file (UNC / network,
                                        // `..` traversal, device path, NUL) is dropped so a
                                        // hostile or misconfigured server cannot make Winc
                                        // open or probe arbitrary locations.
                                        let Some(uri) = diagnostic_path_to_uri(&pkt.local_path)
                                        else {
                                            continue;
                                        };
                                        let ue_diags: Vec<Value> = pkt
                                                .items
                                                .into_iter()
                                                .map(|d| {
                                                    let line0 = d.line.saturating_sub(1);
                                                    let sev = if d.is_info {
                                                        3
                                                    } else if d.is_error {
                                                        1
                                                    } else {
                                                        2
                                                    };
                                                    json!({
                                                        "range": {
                                                            "start": {"line": line0, "character": d.column},
                                                            "end": {"line": line0, "character": d.column.saturating_add(100)}
                                                        },
                                                        "severity": sev,
                                                        "source": "unreal-as",
                                                        "message": d.message
                                                    })
                                                })
                                                .collect();
                                        let merged = if let Ok(mut st) = state.lock() {
                                            st.unreal_diagnostics.insert(uri.clone(), ue_diags);
                                            st.combined_diagnostics(&uri)
                                        } else {
                                            Vec::new()
                                        };
                                        publish_diagnostics(&out, &uri, merged);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        flush_cache(&accumulated_db, &mut cache_dirty);
                        continue;
                    }
                    Err(_) => break,
                }
            }
            flush_cache(&accumulated_db, &mut cache_dirty);
            let _ = stream.write_all(&build_disconnect());
            if let Ok(mut st) = state.lock() {
                st.db.unreal_connected = false;
            }
        }
        if received_message {
            backoff = BRIDGE_BACKOFF_MIN;
        }
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        // Always pause before reconnecting, including when the server accepted the connection
        // and closed it immediately: otherwise a server that closes right away would make the
        // bridge spin in a tight reconnect loop.
        if !sleep_unless_stopped(&stop, backoff) {
            return;
        }
        backoff = (backoff * 2).min(BRIDGE_BACKOFF_MAX);
    }
}

/// Initial and maximal pause between Unreal Editor reconnect attempts.
const BRIDGE_BACKOFF_MIN: Duration = Duration::from_millis(500);
const BRIDGE_BACKOFF_MAX: Duration = Duration::from_millis(5_000);

/// Sleeps for `duration` in small steps, returning `false` early when `stop` is set.
fn sleep_unless_stopped(stop: &std::sync::atomic::AtomicBool, duration: Duration) -> bool {
    let step = Duration::from_millis(50);
    let mut left = duration;
    while !left.is_zero() {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let step_now = left.min(step);
        thread::sleep(step_now);
        left -= step_now;
    }
    !stop.load(std::sync::atomic::Ordering::Relaxed)
}

/// True when a path reported by the Unreal Editor diagnostics stream is unsafe to turn into a
/// document URI: Windows UNC / device paths, POSIX `//host/share` network paths, NUL bytes and
/// `..` traversal components are rejected. Relative paths are resolved against the workspace
/// root so `local_path` can never be interpreted relative to the language server's own cwd.
fn is_unsafe_diagnostic_path(raw: &str) -> bool {
    if raw.is_empty() || raw.contains('\0') {
        return true;
    }
    if raw.starts_with("\\\\") || raw.starts_with("//") || raw.starts_with("\\/") {
        return true;
    }
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with("//") {
        return true;
    }
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (normalized.len() == 2 || bytes[2] != b'/')
    {
        return true;
    }
    normalized.split('/').any(|part| part == "..")
}

/// Maps a `Diagnostics` `local_path` from Unreal Editor to a file URI, or `None` when the path
/// is unsafe (see [`is_unsafe_diagnostic_path`]).
fn diagnostic_path_to_uri(raw: &str) -> Option<String> {
    if is_unsafe_diagnostic_path(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(path_to_uri(trimmed))
}

fn publish_diagnostics(out: &SharedOut, uri: &str, diags: Vec<Value>) {
    out.send(&json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri,
            "diagnostics": diags
        }
    }));
}

fn extract_roots(params: &Value) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
        for f in folders {
            if let Some(uri) = f.get("uri").and_then(Value::as_str) {
                roots.push(PathBuf::from(uri_to_path(uri)));
            }
        }
    }
    if roots.is_empty() {
        if let Some(uri) = params.get("rootUri").and_then(Value::as_str) {
            roots.push(PathBuf::from(uri_to_path(uri)));
        } else if let Some(path) = params.get("rootPath").and_then(Value::as_str) {
            roots.push(PathBuf::from(path));
        }
    }
    roots
}

fn pos_from_params(params: &Value) -> Option<(String, u32, u32)> {
    let uri = params.pointer("/textDocument/uri")?.as_str()?.to_owned();
    let line = params.pointer("/position/line")?.as_u64()? as u32;
    let col = params.pointer("/position/character")?.as_u64()? as u32;
    Some((uri, line, col))
}

fn handle_completion(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return json!([]);
    };
    let Ok(st) = state.lock() else {
        return json!([]);
    };
    let Some(src) = st.db.sources.get(&uri) else {
        return json!([]);
    };
    let (word_prefix, recv, _is_ns) = word_context_at(src, line, col);
    let mut prefix = word_prefix;
    let mut items = Vec::new();

    // Receiver chain `SpawnedHero.HealthComp.|` / `GetOwner().|` / `EDamageElement::|`.
    // `word_context_at` only reports the identifier directly left of the operator; the
    // chain scanner also covers trigger characters typed right before the cursor
    // (empty prefix) and chained receivers.
    let chain = src.lines().nth(line as usize).and_then(|line_str| {
        member_access_chain_at(line_str, col).or_else(|| {
            // Cursor on a truncated member token (`HealthComp.Ap|` with only `HealthComp.A`
            // under it): scan from the token start so the operator + receiver are found.
            let (tok_start, _) = ident_span_at(line_str, col);
            member_access_chain_at(line_str, tok_start).map(|mut c| {
                c.has_member_token = true;
                c.cursor_start = tok_start;
                c
            })
        })
    });
    let chain_receivers: Vec<String> = match &chain {
        Some(c) => c.receivers.clone(),
        None => recv.iter().cloned().collect(),
    };
    if !chain_receivers.is_empty() {
        // The member token under the cursor is the completion prefix when present.
        if chain.as_ref().is_some_and(|c| c.has_member_token)
            && let Some(line_str) = src.lines().nth(line as usize)
        {
            let chars: Vec<char> = line_str.chars().collect();
            let st = chain.as_ref().map(|c| c.cursor_start as usize).unwrap_or(0);
            let en = (col as usize).min(chars.len());
            if en > st {
                prefix = chars[st..en].iter().collect();
            }
        }
        let prefix_low = prefix.to_lowercase();
        let last = chain_receivers.last().cloned().unwrap_or_default();
        let head = chain_receivers.first().cloned().unwrap_or_default();
        // `SpawnedHero.HealthComp.` -> AHeroCharacter -> UHealthComponent.
        let mut r_type = st.db.infer_receiver_type(&uri, line, &head);
        for step in &chain_receivers[1..] {
            r_type = r_type.and_then(|t| {
                let (props, _) = st.db.members_of_type(&t);
                props
                    .into_iter()
                    .find(|p| &p.name == step)
                    .map(|p| crate::type_db::normalize_type_name(&p.type_name))
            });
        }
        let r = last;
        // Enum members: both `EnumName::` and `EnumName.` are accepted in UE AngelScript.
        if let Some(enum_ty) = st.db.get_type(&r)
            && enum_ty.kind == TypeKind::Enum
        {
            for (ename, _) in &enum_ty.enum_values {
                if prefix_low.is_empty() || ename.to_lowercase().contains(&prefix_low) {
                    items.push(json!({
                        "label": ename,
                        "kind": 20, // EnumMember
                        "detail": format!("{}::{}", enum_ty.name, ename),
                    }));
                }
            }
        }
        if let Some(r_type) = r_type {
            let (props, meths) = st.db.members_of_type(&r_type);
            for p in props {
                if prefix_low.is_empty() || p.name.to_lowercase().contains(&prefix_low) {
                    items.push(json!({
                        "label": p.name,
                        "kind": 10, // Property
                        "detail": p.type_name,
                        "documentation": p.doc.unwrap_or_default()
                    }));
                }
            }
            for m in meths {
                if prefix_low.is_empty() || m.name.to_lowercase().contains(&prefix_low) {
                    items.push(json!({
                        "label": m.name,
                        "kind": 2, // Method
                        "detail": m.signature(),
                        "documentation": m.doc.unwrap_or_default()
                    }));
                }
            }
        }
        return Value::Array(items);
    }
    let prefix_low = prefix.to_lowercase();

    // Scope completions: enclosing class members + types + globals + UE macros
    if let Some(m) = st.db.modules.get(&uri) {
        for ty in &m.types {
            if line >= ty.span.start.line && line <= ty.span.end.line {
                let (props, meths) = st.db.members_of_type(&ty.name);
                for p in props {
                    if prefix_low.is_empty() || p.name.to_lowercase().contains(&prefix_low) {
                        items.push(json!({
                            "label": p.name,
                            "kind": 5, // Field
                            "detail": p.type_name
                        }));
                    }
                }
                for f in meths {
                    if prefix_low.is_empty() || f.name.to_lowercase().contains(&prefix_low) {
                        items.push(json!({
                            "label": f.name,
                            "kind": 2, // Method
                            "detail": f.signature()
                        }));
                    }
                }
            }
        }
    }

    for hit in st.db.search_symbols(&prefix, 150) {
        let kind = match hit.kind_label {
            "class" => 7,
            "struct" => 22,
            "enum" => 13,
            "interface" => 8,
            "namespace" => 9,
            "method" | "mixin" | "function" => 3,
            _ => 6,
        };
        items.push(json!({
            "label": hit.name,
            "kind": kind,
            "detail": hit.detail
        }));
    }

    for kw in [
        "UCLASS()",
        "USTRUCT()",
        "UENUM()",
        "UFUNCTION(BlueprintOverride)",
        "UFUNCTION(BlueprintCallable)",
        "UPROPERTY(EditAnywhere, BlueprintReadWrite)",
        "default",
        "mixin",
        "event",
        "import",
    ] {
        if prefix_low.is_empty() || kw.to_lowercase().contains(&prefix_low) {
            items.push(json!({
                "label": kw,
                "kind": 14 // Keyword
            }));
        }
    }

    Value::Array(items)
}

fn handle_hover(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return Value::Null;
    };
    let Ok(st) = state.lock() else {
        return Value::Null;
    };
    match st.db.hover_markdown(&uri, line, col) {
        Some(md) => json!({
            "contents": {
                "kind": "markdown",
                "value": md
            }
        }),
        None => Value::Null,
    }
}

fn handle_definition(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return Value::Null;
    };
    let Ok(st) = state.lock() else {
        return Value::Null;
    };
    match st.db.find_definition(&uri, line, col) {
        Some(loc) => json!({
            "uri": loc.uri,
            "range": span_to_lsp(loc.span)
        }),
        None => Value::Null,
    }
}

fn handle_references(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return json!([]);
    };
    let Ok(st) = state.lock() else {
        return json!([]);
    };
    let Some(src) = st.db.sources.get(&uri) else {
        return json!([]);
    };
    let (word, _, _) = word_context_at(src, line, col);
    let locs: Vec<Value> = st
        .db
        .find_references(&word)
        .into_iter()
        .map(|l| json!({"uri": l.uri, "range": span_to_lsp(l.span)}))
        .collect();
    Value::Array(locs)
}

fn handle_document_symbols(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some(uri) = params.pointer("/textDocument/uri").and_then(Value::as_str) else {
        return json!([]);
    };
    let Ok(st) = state.lock() else {
        return json!([]);
    };
    let Some(m) = st.db.modules.get(uri) else {
        return json!([]);
    };
    let mut syms = Vec::new();
    for ty in &m.types {
        let mut children = Vec::new();
        for p in &ty.properties {
            children.push(json!({
                "name": p.name,
                "detail": p.type_name,
                "kind": 7, // Property
                "range": span_to_lsp(p.span),
                "selectionRange": span_to_lsp(p.name_span)
            }));
        }
        for f in &ty.methods {
            children.push(json!({
                "name": f.name,
                "detail": f.return_type,
                "kind": 6, // Method
                "range": span_to_lsp(f.span),
                "selectionRange": span_to_lsp(f.name_span)
            }));
        }
        for (ev, sp) in &ty.enum_values {
            children.push(json!({
                "name": ev,
                "kind": 22, // EnumMember
                "range": span_to_lsp(*sp),
                "selectionRange": span_to_lsp(*sp)
            }));
        }
        let kind = match ty.kind {
            TypeKind::Class => 5,
            TypeKind::Struct => 23,
            TypeKind::Enum => 10,
            TypeKind::Interface => 11,
            TypeKind::Namespace => 3,
        };
        syms.push(json!({
            "name": ty.name,
            "detail": ty.super_type.clone().unwrap_or_default(),
            "kind": kind,
            "range": span_to_lsp(ty.span),
            "selectionRange": span_to_lsp(ty.name_span),
            "children": children
        }));
    }
    for f in &m.functions {
        syms.push(json!({
            "name": f.name,
            "detail": f.return_type,
            "kind": 12, // Function
            "range": span_to_lsp(f.span),
            "selectionRange": span_to_lsp(f.name_span)
        }));
    }
    Value::Array(syms)
}

fn handle_workspace_symbols(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let query = params.get("query").and_then(Value::as_str).unwrap_or("");
    let Ok(st) = state.lock() else {
        return json!([]);
    };
    let hits: Vec<Value> = st
        .db
        .search_symbols(query, 100)
        .into_iter()
        .filter_map(|h| {
            let loc = h.location?;
            Some(json!({
                "name": h.name,
                "containerName": h.container.unwrap_or_default(),
                "kind": match h.kind_label {
                    "class" => 5,
                    "struct" => 23,
                    "enum" => 10,
                    "method" => 6,
                    _ => 12
                },
                "location": {
                    "uri": loc.uri,
                    "range": span_to_lsp(loc.span)
                }
            }))
        })
        .collect();
    Value::Array(hits)
}

fn handle_signature_help(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return Value::Null;
    };
    let Ok(st) = state.lock() else {
        return Value::Null;
    };
    let Some(src) = st.db.sources.get(&uri) else {
        return Value::Null;
    };
    let Some(line_str) = src.lines().nth(line as usize) else {
        return Value::Null;
    };
    let chars: Vec<char> = line_str.chars().collect();
    let limit = (col as usize).min(chars.len());
    let mut depth = 0i32;
    let mut commas = 0u32;
    let mut open_idx = None;
    for idx in (0..limit).rev() {
        match chars[idx] {
            ')' => depth += 1,
            '(' => {
                if depth == 0 {
                    open_idx = Some(idx);
                    break;
                }
                depth -= 1;
            }
            ',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    let Some(oi) = open_idx else {
        return Value::Null;
    };
    let (fname, recv, _) = word_context_at(src, line, oi as u32);
    if fname.is_empty() {
        return Value::Null;
    }

    let method = recv
        .and_then(|r| st.db.infer_receiver_type(&uri, line, &r))
        .and_then(|ty| {
            st.db
                .members_of_type(&ty)
                .1
                .into_iter()
                .find(|m| m.name == fname)
        })
        .or_else(|| st.db.global_functions.get(&fname).cloned());

    let Some(m) = method else {
        return Value::Null;
    };
    let param_infos: Vec<Value> = m
        .params
        .iter()
        .map(|p| json!({"label": format!("{} {}", p.type_name, p.name).trim().to_owned()}))
        .collect();
    json!({
        "signatures": [{
            "label": m.signature(),
            "documentation": m.doc.unwrap_or_default(),
            "parameters": param_infos
        }],
        "activeSignature": 0,
        "activeParameter": commas
    })
}

fn handle_prepare_rename(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return Value::Null;
    };
    let Ok(st) = state.lock() else {
        return Value::Null;
    };
    // Only identifiers that resolve to a unique script symbol can be renamed. Unreal C++
    // reflection members and unknown names return `null`.
    let Some(resolution) = st.db.resolve_rename(&uri, line, col) else {
        return Value::Null;
    };
    let Some(occ) = resolution.occurrences.iter().find(|o| {
        o.uri == uri
            && o.span.start.line == line
            && col >= o.span.start.col
            && col <= o.span.end.col
    }) else {
        return Value::Null;
    };
    json!({
        "range": span_to_lsp(occ.span),
        "placeholder": resolution.word
    })
}

fn handle_rename(state: &Arc<Mutex<LspState>>, params: &Value) -> Value {
    let Some((uri, line, col)) = pos_from_params(params) else {
        return Value::Null;
    };
    let Some(new_name) = params.get("newName").and_then(Value::as_str) else {
        return Value::Null;
    };
    let Ok(st) = state.lock() else {
        return Value::Null;
    };
    let Some(resolution) = st.db.resolve_rename(&uri, line, col) else {
        // Not a uniquely attributable script symbol: return no edits rather than renaming
        // unrelated identifiers with the same name.
        return json!({ "changes": {} });
    };
    let mut changes: HashMap<String, Vec<Value>> = HashMap::new();
    for occ in resolution.occurrences {
        changes.entry(occ.uri).or_default().push(json!({
            "range": span_to_lsp(occ.span),
            "newText": new_name
        }));
    }
    json!({ "changes": changes })
}

fn span_to_lsp(span: Span) -> Value {
    json!({
        "start": {"line": span.start.line, "character": span.start.col},
        "end": {"line": span.end.line, "character": span.end.col}
    })
}

/// Public helper for integration tests using in-memory streams.
#[allow(dead_code)]
pub fn run_lsp_with_writer<R: io::BufRead, W: Write + Send + 'static>(
    reader: &mut R,
    writer: W,
    host: String,
    port: u16,
) -> io::Result<()> {
    run_lsp_io(reader, SharedOut::new(writer), host, port)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;
    use std::path::Path;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    /// Serialises every test in the unit-test binary that reads or writes
    /// `WINC_UE_AS_CACHE_DIR` (via `EnvGuard` or the LSP/UE bridge threads it spawns).
    pub static CACHE_DIR_LOCK: Mutex<()> = Mutex::new(());

    /// Every test that touches the process cache env must hold [`CACHE_DIR_LOCK`].
    /// Panics can poison it, so never unwrap the guard.
    fn lock_cache_env() -> std::sync::MutexGuard<'static, ()> {
        CACHE_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) struct EnvRestore {
        pub(crate) key: &'static str,
        pub(crate) prev: Option<std::ffi::OsString>,
    }

    impl EnvRestore {
        pub(crate) fn set(key: &'static str, value: &std::ffi::OsStr) -> Self {
            let prev = std::env::var_os(key);
            // SAFETY: callers hold `CACHE_DIR_LOCK`; no other test thread reads/writes env.
            unsafe { std::env::set_var(key, value) };
            Self { key, prev }
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            // SAFETY: same lock discipline as `set`.
            unsafe {
                match &self.prev {
                    Some(v) => std::env::set_var(self.key, v),
                    None => std::env::remove_var(self.key),
                }
            }
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc_as_lsp_{tag}_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A port that nothing listens on: bind, grab the port, drop the listener.
    fn closed_port() -> u16 {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    }

    struct Out {
        bytes: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Out {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// Run an LSP session with `frames` sent as input and return every frame written back.
    fn run_session(input: &[Value], port: u16) -> Vec<Value> {
        let mut raw = Vec::new();
        for v in input {
            write_frame(&mut raw, v).unwrap();
        }
        let out = Arc::new(Mutex::new(Vec::new()));
        let mut reader = Cursor::new(raw);
        run_lsp_io(
            &mut reader,
            SharedOut::new(Out {
                bytes: Arc::clone(&out),
            }),
            "127.0.0.1".into(),
            port,
        )
        .unwrap();
        let data = out.lock().unwrap().clone();
        let mut cur = Cursor::new(data);
        let mut frames = Vec::new();
        while let Ok(Some(v)) = read_frame(&mut cur) {
            frames.push(v);
        }
        frames
    }

    fn cached_actor_json() -> Value {
        json!({
            "ACachedUeActor": {
                "inherits": "AActor",
                "methods": [{
                    "name": "GetCachedPower",
                    "return": "float",
                    "args": [{"name": "Scale", "type": "float", "default": "1.0"}],
                    "const": true,
                    "doc": "Returns cached power"
                }]
            }
        })
    }

    fn root_uri(dir: &Path) -> String {
        format!("file://{}", dir.to_string_lossy())
    }

    #[test]
    fn bridge_backs_off_when_server_closes_immediately() {
        let _lock = lock_cache_env();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accepted_bg = Arc::clone(&accepted);
        let stop_server = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_server_bg = Arc::clone(&stop_server);
        let server = thread::spawn(move || {
            listener
                .set_nonblocking(true)
                .expect("non-blocking listener");
            while !stop_server_bg.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        accepted_bg.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        // Close immediately: the bridge must not spin reconnecting.
                        drop(stream);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let state = Arc::new(Mutex::new(LspState::new()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let out = SharedOut::new(Out {
            bytes: Arc::new(Mutex::new(Vec::new())),
        });
        let bridge = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            thread::spawn(move || unreal_bridge_loop("127.0.0.1", port, state, out, stop))
        };

        thread::sleep(Duration::from_millis(600));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        stop_server.store(true, std::sync::atomic::Ordering::Relaxed);
        bridge.join().unwrap();
        let _ = server.join();

        let count = accepted.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            count <= 3,
            "bridge spun reconnecting to an immediately-closing server: {count} connections in 600 ms"
        );
    }

    #[test]
    fn diagnostic_paths_reject_network_and_traversal() {
        for raw in [
            "\\\\192.168.1.10\\share\\Hero.as",
            "//evil/share/Hero.as",
            "\\\\?\\UNC\\host\\share\\a.as",
            "\\\\?\\C:\\Windows\\win.ini",
            "\\\\.\\pipe\\x",
            "../../etc/passwd",
            "/Game/Script/../../etc/passwd",
            "C:relative\\Hero.as",
            "/Script/\0Hero.as",
            "",
        ] {
            assert!(
                is_unsafe_diagnostic_path(raw),
                "expected unsafe diagnostic path: {raw:?}"
            );
            assert!(diagnostic_path_to_uri(raw).is_none());
        }
        assert_eq!(
            diagnostic_path_to_uri("/Game/Script/Hero.as").as_deref(),
            Some("file:///Game/Script/Hero.as")
        );
    }

    #[test]
    fn initialize_loads_offline_ue_cache_for_workspace_root() {
        let _lock = lock_cache_env();
        let ws = temp_dir("ws");
        let cache_dir = temp_dir("cache");
        let _env = EnvRestore::set("WINC_UE_AS_CACHE_DIR", cache_dir.as_os_str());

        let saved =
            TypeDatabase::save_unreal_database_cache(Some(&ws), &cached_actor_json()).unwrap();
        let uri = format!("file://{}/CacheHero.as", ws.display());
        let frames = run_session(
            &[
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                       "params": {"rootUri": root_uri(&ws)}}),
                json!({"jsonrpc": "2.0", "method": "initialized"}),
                json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
                       "params": {"textDocument": {
                           "uri": uri, "languageId": "angelscript", "version": 1,
                           "text": "UCLASS()\nclass UCacheHero : AActor\n{\n    void Tick()\n    {\n        ACachedUeActor Cached = ACachedUeActor();\n        Cached.GetCachedPower(2.0f);\n    }\n};\n"}}}),
                json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/completion",
                       "params": {"textDocument": {"uri": uri}, "position": {"line": 6, "character": 15}}}),
                json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/hover",
                       "params": {"textDocument": {"uri": uri}, "position": {"line": 6, "character": 15}}}),
                json!({"jsonrpc": "2.0", "method": "shutdown"}),
                json!({"jsonrpc": "2.0", "method": "exit"}),
            ],
            closed_port(),
        );

        let comp = frames.iter().find(|f| f["id"] == json!(2)).unwrap();
        let labels: Vec<&str> = comp["result"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|i| i["label"].as_str())
            .collect();
        assert!(labels.contains(&"GetCachedPower"), "labels: {labels:?}");

        let hover = frames.iter().find(|f| f["id"] == json!(3)).unwrap();
        let md = hover["result"]["contents"]["value"].as_str().unwrap();
        assert!(
            md.contains("float GetCachedPower(float Scale = 1.0) const"),
            "hover: {md}"
        );
        assert!(saved.is_file());

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn initialize_isolates_cache_entries_per_workspace() {
        let _lock = lock_cache_env();
        let ws_a = temp_dir("ws_a");
        let ws_b = temp_dir("ws_b");
        let cache_dir = temp_dir("cache");
        let _env = EnvRestore::set("WINC_UE_AS_CACHE_DIR", cache_dir.as_os_str());

        TypeDatabase::save_unreal_database_cache(Some(&ws_a), &cached_actor_json()).unwrap();

        let session = |ws: &Path| -> String {
            let uri = format!("file://{}/CacheHero.as", ws.display());
            let frames = run_session(
                &[
                    json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                           "params": {"rootUri": root_uri(ws)}}),
                    json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
                           "params": {"textDocument": {
                               "uri": uri, "languageId": "angelscript", "version": 1,
                               "text": "void F()\n{\n    ACachedUeActor Cached = ACachedUeActor();\n    Cached.GetCachedPower(1.0f);\n}\n"}}}),
                    json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover",
                           "params": {"textDocument": {"uri": uri}, "position": {"line": 3, "character": 15}}}),
                    json!({"jsonrpc": "2.0", "method": "exit"}),
                ],
                closed_port(),
            );
            let hover = frames.iter().find(|f| f["id"] == json!(2)).unwrap();
            hover["result"]["contents"]["value"]
                .as_str()
                .unwrap_or("")
                .to_owned()
        };

        // Same workspace root -> cache restored.
        assert!(session(&ws_a).contains("GetCachedPower"));
        // Different workspace root -> no cross-workspace leakage.
        assert!(!session(&ws_b).contains("GetCachedPower"));

        let _ = std::fs::remove_dir_all(&ws_a);
        let _ = std::fs::remove_dir_all(&ws_b);
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn debug_database_frame_is_persisted_for_current_workspace_root() {
        let _lock = lock_cache_env();
        let ws = temp_dir("ws");
        let cache_dir = temp_dir("cache");
        let _env = EnvRestore::set("WINC_UE_AS_CACHE_DIR", cache_dir.as_os_str());

        // A raw `DebugDatabase` frame (same binary layout the mock UE server sends).
        let db = cached_actor_json();
        let mut payload = Vec::new();
        let json_bytes = db.to_string().into_bytes();
        payload.extend_from_slice(&((json_bytes.len() + 1) as i32).to_le_bytes());
        payload.extend_from_slice(&json_bytes);
        payload.push(0);
        let mut frame = Vec::new();
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.push(MessageType::DebugDatabase as u8);
        frame.extend_from_slice(&payload);
        let msg = FrameDecoder::default().push(&frame).pop().unwrap();
        let val = parse_debug_database_json(&msg).unwrap();
        assert_eq!(val, db);

        // Drive the real bridge function against a one-shot mock UE server.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let mut req = [0u8; 64];
            let _ = io::Read::read(&mut sock, &mut req);
            let _ = sock.write_all(&frame);
            // Keep serving until the bridge disconnects (then the loop returns -> exit 0).
            let mut buf = [0u8; 64];
            loop {
                match io::Read::read(&mut sock, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let state = Arc::new(Mutex::new(LspState::new()));
        state.lock().unwrap().workspace_root = Some(ws.clone());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let out = SharedOut::new(Out {
            bytes: Arc::new(Mutex::new(Vec::new())),
        });
        let bridge = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            thread::spawn(move || unreal_bridge_loop("127.0.0.1", port, state, out, stop))
        };

        let expected = TypeDatabase::cache_path_for_workspace(Some(&ws)).unwrap();
        let mut persisted = false;
        for _ in 0..100 {
            if expected.is_file() {
                persisted = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        bridge.join().unwrap();
        let _ = server.join();
        assert!(persisted, "cache not persisted: {}", expected.display());
        let on_disk: Value =
            serde_json::from_str(&std::fs::read_to_string(&expected).unwrap()).unwrap();
        assert_eq!(on_disk, db);
        assert!(
            state
                .lock()
                .unwrap()
                .db
                .get_type("ACachedUeActor")
                .is_some()
        );

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn multi_frame_debug_database_merges_all_chunks_into_cache() {
        let _lock = lock_cache_env();
        let ws =
            std::env::temp_dir().join(format!("winc-as-lsp-multichunk-ws-{}", std::process::id()));
        let cache_dir = std::env::temp_dir().join(format!(
            "winc-as-lsp-multichunk-cache-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&ws);
        let _ = std::fs::create_dir_all(&cache_dir);
        let _env = EnvRestore::set("WINC_UE_AS_CACHE_DIR", cache_dir.as_os_str());

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock UE port");
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut conn, _) = listener.accept().expect("accept lsp client");
            let mut req_buf = [0u8; 64];
            let _ = io::Read::read(&mut conn, &mut req_buf);

            for chunk_json in [
                r#"{"FVector":{"isStruct":true,"properties":{"X":["float"],"Y":["float"],"Z":["float"]},"methods":[{"name":"Size","return":"float","args":[]}]}}"#,
                r#"{"AActor":{"inherits":"UObject","properties":{},"methods":[{"name":"GetActorLocation","return":"FVector","args":[]}]}}"#,
            ] {
                let mut payload = Vec::new();
                payload.extend_from_slice(&((chunk_json.len() + 1) as i32).to_le_bytes());
                payload.extend_from_slice(chunk_json.as_bytes());
                payload.push(0);
                let mut frame = Vec::new();
                frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                frame.push(MessageType::DebugDatabase as u8);
                frame.extend_from_slice(&payload);
                let _ = io::Write::write_all(&mut conn, &frame);
            }
            let mut done = Vec::new();
            done.extend_from_slice(&0u32.to_le_bytes());
            done.push(MessageType::DebugDatabaseFinished as u8);
            let _ = io::Write::write_all(&mut conn, &done);
            let mut buf = [0u8; 64];
            loop {
                match io::Read::read(&mut conn, &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let expected = TypeDatabase::cache_path_for_workspace(Some(&ws)).unwrap();
        let _ = std::fs::remove_file(&expected);

        let state = Arc::new(Mutex::new(LspState::new()));
        state.lock().unwrap().workspace_root = Some(ws.clone());
        let out = SharedOut::new(Out {
            bytes: Arc::new(Mutex::new(Vec::new())),
        });
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let bridge = {
            let state = Arc::clone(&state);
            let stop = Arc::clone(&stop);
            thread::spawn(move || unreal_bridge_loop("127.0.0.1", port, state, out, stop))
        };

        let mut both_present = false;
        for _ in 0..80 {
            if let Ok(raw) = std::fs::read_to_string(&expected)
                && raw.contains("FVector")
                && raw.contains("AActor")
            {
                both_present = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }

        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = bridge.join();
        let _ = server.join();
        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&cache_dir);

        assert!(
            both_present,
            "multi-frame cache should contain both FVector and AActor"
        );
    }
}
