//! Winc `type: "code"` plugin host (`winc-unreal-as plugin`).
//!
//! Responsibilities:
//! 1. On startup, self-install/link the current executable into `~/.winc-unreal-as/bin/winc-unreal-as`
//!    so Winc's `languageServers` and `debuggers` (`localBin`) work zero-config out of the box.
//! 2. Maintain a live status bar indicator (`winc/setStatus`) showing Unreal Editor 27099 connection
//!    state and indexed symbol count.
//! 3. Render the native Winc panel page (`explorer`) for browsing/searching Unreal AngelScript
//!    script types & UE C++ reflection types, with click-to-open navigation via `winc/openFile`.

use crate::type_db::{SearchHit, TypeDatabase};
use crate::unreal_protocol::{
    FrameDecoder, MessageType, build_disconnect, build_request_debug_database,
    parse_debug_database_json,
};
use crate::wire::{read_frame, write_frame};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Install (symlink or copy) the running binary into `~/.winc-unreal-as/bin/winc-unreal-as[.exe]`.
pub fn ensure_local_bin_installed() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME not set"))?;
    let bin_dir = home.join(".winc-unreal-as").join("bin");
    fs::create_dir_all(&bin_dir)?;
    #[cfg(windows)]
    let target = bin_dir.join("winc-unreal-as.exe");
    #[cfg(not(windows))]
    let target = bin_dir.join("winc-unreal-as");

    if target == exe {
        return Ok(target);
    }
    let _ = fs::remove_file(&target);
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(&exe, &target).is_err() {
            fs::copy(&exe, &target)?;
        }
    }
    #[cfg(not(unix))]
    {
        fs::copy(&exe, &target)?;
    }
    Ok(target)
}

#[derive(Default)]
struct ExplorerTab {
    query: String,
    hits: Vec<SearchHit>,
}

struct HostState {
    db: TypeDatabase,
    workspace: Option<PathBuf>,
    unreal_host: String,
    unreal_port: u16,
    locale_zh: bool,
    tabs: HashMap<u64, ExplorerTab>,
}

impl HostState {
    fn new() -> Self {
        Self {
            db: TypeDatabase::new(),
            workspace: None,
            unreal_host: "127.0.0.1".to_owned(),
            unreal_port: 27099,
            locale_zh: false,
            tabs: HashMap::new(),
        }
    }

    fn refresh_workspace(&mut self) {
        if let Some(root) = self.workspace.clone() {
            self.db.index_workspace(&root);
        }
    }

    fn probe_unreal(&mut self) -> bool {
        let addr = format!("{}:{}", self.unreal_host, self.unreal_port);
        let parsed = addr
            .parse()
            .unwrap_or_else(|_| std::net::SocketAddr::from(([127, 0, 0, 1], self.unreal_port)));
        if let Ok(mut stream) = TcpStream::connect_timeout(&parsed, Duration::from_millis(600)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.write_all(&build_request_debug_database());
            let mut dec = FrameDecoder::default();
            let mut buf = [0u8; 16384];
            for _ in 0..8 {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut finished = false;
                        for msg in dec.push(&buf[..n]) {
                            match msg.msg_type() {
                                Some(MessageType::DebugDatabase) => {
                                    if let Some(v) = parse_debug_database_json(&msg) {
                                        self.db.ingest_unreal_database(&v);
                                    }
                                }
                                Some(MessageType::DebugDatabaseFinished) => {
                                    finished = true;
                                }
                                _ => {}
                            }
                        }
                        if finished {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = stream.write_all(&build_disconnect());
            self.db.unreal_connected = true;
            true
        } else {
            self.db.unreal_connected = false;
            false
        }
    }

    fn status_payload(&self) -> Value {
        let (mods, script_types, ue_types) = self.db.stats();
        let text = if self.db.unreal_connected {
            if self.locale_zh {
                format!("UE-AS: 已连接 ({ue_types} 类型)")
            } else {
                format!("UE-AS: Live ({ue_types} types)")
            }
        } else if self.locale_zh {
            format!("UE-AS: 离线 ({mods} 文件 / {script_types} 类)")
        } else {
            format!("UE-AS: Offline ({mods} files / {script_types} types)")
        };
        let tooltip = format!(
            "Unreal AngelScript ({}:{}) — {} scripts, {} script types, {} UE types. Click to reconnect & refresh.",
            self.unreal_host, self.unreal_port, mods, script_types, ue_types
        );
        json!({
            "id": "ue-as-status",
            "text": text,
            "tooltip": tooltip,
            "align": "right"
        })
    }

    fn render_explorer_nodes(&mut self, tab_id: u64) -> Value {
        let (mods, script_types, ue_types) = self.db.stats();
        let connected = self.db.unreal_connected;
        let query = self
            .tabs
            .get(&tab_id)
            .map(|t| t.query.clone())
            .unwrap_or_default();
        let hits = self.db.search_symbols(&query, 60);

        let mut rows = Vec::new();
        for (idx, h) in hits.iter().enumerate() {
            let source_tag = if h.from_unreal { "UE C++" } else { "AS" };
            let loc_label = h
                .location
                .as_ref()
                .map(|l| {
                    let fname = Path::new(&l.path)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| l.path.clone());
                    format!("{}:{}", fname, l.span.start.line + 1)
                })
                .unwrap_or_else(|| "-".to_owned());
            let title = match &h.container {
                Some(c) => format!("{c}::{}", h.name),
                None => h.name.clone(),
            };
            let btn_id = format!("open-{idx}");
            rows.push(json!({
                "type": "box",
                "direction": "row",
                "gap": 8,
                "children": [
                    {
                        "type": "button",
                        "id": btn_id,
                        "label": format!("[{source_tag} {}] {title}", h.kind_label)
                    },
                    {
                        "type": "text",
                        "text": format!("{}  ({})", h.detail, loc_label)
                    }
                ]
            }));
        }

        if let Some(tab) = self.tabs.get_mut(&tab_id) {
            tab.hits = hits;
        }

        let summary = if self.locale_zh {
            format!(
                "状态：{} ({}:{}) · 本地脚本 {} 个 · 脚本类型 {} · UE 反射类型 {}",
                if connected {
                    "已连接 UE Editor"
                } else {
                    "离线本地索引"
                },
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types
            )
        } else {
            format!(
                "Status: {} ({}:{}) · {} scripts · {} script types · {} UE reflection types",
                if connected {
                    "Connected to UE Editor"
                } else {
                    "Offline local index"
                },
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types
            )
        };

        let mut children = vec![
            json!({ "type": "text", "text": summary }),
            json!({
                "type": "box",
                "direction": "row",
                "gap": 8,
                "children": [
                    {
                        "type": "input",
                        "id": "filter",
                        "placeholder": if self.locale_zh { "搜索 UCLASS / UFUNCTION / 类型名…" } else { "Search UCLASS / UFUNCTION / type..." },
                        "value": query
                    },
                    {
                        "type": "button",
                        "id": "refresh",
                        "label": if self.locale_zh { "刷新 & 重连 UE" } else { "Refresh & Reconnect UE" }
                    }
                ]
            }),
            json!({ "type": "separator" }),
        ];
        children.extend(rows);

        json!({
            "tab": tab_id,
            "nodes": [
                {
                    "type": "box",
                    "direction": "column",
                    "gap": 8,
                    "children": children
                }
            ]
        })
    }
}

pub fn run_plugin_host() -> io::Result<()> {
    let _ = ensure_local_bin_installed();
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let writer = Arc::new(Mutex::new(Box::new(io::stdout()) as Box<dyn Write + Send>));
    run_plugin_host_io(&mut reader, writer)
}

pub fn run_plugin_host_with_writer<R: io::BufRead, W: Write + Send + 'static>(
    reader: &mut R,
    writer: W,
) -> io::Result<()> {
    let w = Arc::new(Mutex::new(Box::new(writer) as Box<dyn Write + Send>));
    run_plugin_host_io(reader, w)
}

fn send_msg(writer: &Arc<Mutex<Box<dyn Write + Send>>>, value: &Value) {
    if let Ok(mut g) = writer.lock() {
        let _ = write_frame(&mut *g, value);
    }
}

fn run_plugin_host_io<R: io::BufRead>(
    reader: &mut R,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
) -> io::Result<()> {
    let mut state = HostState::new();

    while let Some(msg) = read_frame(reader)? {
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "winc/initialize" => {
                if let Some(locale) = params.get("locale").and_then(Value::as_str) {
                    state.locale_zh = locale.to_lowercase().starts_with("zh");
                }
                if let Some(path) = params.pointer("/workspace/path").and_then(Value::as_str)
                    && params
                        .pointer("/workspace/remote")
                        .is_none_or(Value::is_null)
                {
                    state.workspace = Some(PathBuf::from(path));
                }
                apply_settings(&mut state, &params["settings"]);
                state.refresh_workspace();
                state.probe_unreal();

                if let Some(id) = id {
                    send_msg(
                        &writer,
                        &json!({"jsonrpc": "2.0", "id": id, "result": {"ok": true}}),
                    );
                }
                send_msg(
                    &writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "winc/setStatus",
                        "params": state.status_payload()
                    }),
                );
            }
            "winc/settingsChanged" => {
                apply_settings(&mut state, &params);
                state.probe_unreal();
                send_msg(
                    &writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "winc/setStatus",
                        "params": state.status_payload()
                    }),
                );
            }
            "winc/workspaceChanged" => {
                state.workspace = params
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|_| params.get("remote").is_none_or(Value::is_null))
                    .map(PathBuf::from);
                state.refresh_workspace();
                send_msg(
                    &writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "winc/setStatus",
                        "params": state.status_payload()
                    }),
                );
            }
            "winc/documentSaved" => {
                if let Some(path) = params.get("path").and_then(Value::as_str)
                    && path.ends_with(".as")
                    && let Ok(text) = fs::read_to_string(path)
                {
                    let uri = crate::type_db::path_to_uri(path);
                    state.db.update_document(&uri, path, text);
                    send_msg(
                        &writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "winc/setStatus",
                            "params": state.status_payload()
                        }),
                    );
                }
            }
            "winc/statusClicked" => {
                state.refresh_workspace();
                state.probe_unreal();
                send_msg(
                    &writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "method": "winc/setStatus",
                        "params": state.status_payload()
                    }),
                );
                let tab_ids: Vec<u64> = state.tabs.keys().copied().collect();
                for tab in tab_ids {
                    let payload = state.render_explorer_nodes(tab);
                    send_msg(
                        &writer,
                        &json!({"jsonrpc": "2.0", "method": "winc/render", "params": payload}),
                    );
                }
            }
            "winc/pageOpened" => {
                if let Some(tab) = params.get("tab").and_then(Value::as_u64) {
                    state.tabs.entry(tab).or_default();
                    let payload = state.render_explorer_nodes(tab);
                    send_msg(
                        &writer,
                        &json!({"jsonrpc": "2.0", "method": "winc/render", "params": payload}),
                    );
                }
            }
            "winc/pageClosed" => {
                if let Some(tab) = params.get("tab").and_then(Value::as_u64) {
                    state.tabs.remove(&tab);
                }
            }
            "winc/input" | "winc/submit" => {
                if let Some(tab) = params.get("tab").and_then(Value::as_u64)
                    && params.get("id").and_then(Value::as_str) == Some("filter")
                {
                    let val = params
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    state.tabs.entry(tab).or_default().query = val;
                    let payload = state.render_explorer_nodes(tab);
                    send_msg(
                        &writer,
                        &json!({"jsonrpc": "2.0", "method": "winc/render", "params": payload}),
                    );
                }
            }
            "winc/click" | "winc/activate" => {
                if let Some(tab) = params.get("tab").and_then(Value::as_u64) {
                    let btn = params.get("id").and_then(Value::as_str).unwrap_or("");
                    if btn == "refresh" {
                        state.refresh_workspace();
                        state.probe_unreal();
                        send_msg(
                            &writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "method": "winc/setStatus",
                                "params": state.status_payload()
                            }),
                        );
                        let payload = state.render_explorer_nodes(tab);
                        send_msg(
                            &writer,
                            &json!({"jsonrpc": "2.0", "method": "winc/render", "params": payload}),
                        );
                    } else if let Some(idx_str) = btn.strip_prefix("open-")
                        && let Ok(idx) = idx_str.parse::<usize>()
                        && let Some(hit) = state.tabs.get(&tab).and_then(|t| t.hits.get(idx))
                        && let Some(loc) = &hit.location
                    {
                        send_msg(
                            &writer,
                            &json!({
                                "jsonrpc": "2.0",
                                "method": "winc/openFile",
                                "params": {
                                    "path": loc.path,
                                    "line": loc.span.start.line + 1,
                                    "column": loc.span.start.col + 1
                                }
                            }),
                        );
                    }
                }
            }
            "winc/exit" => break,
            _ => {
                if let Some(id) = id {
                    send_msg(
                        &writer,
                        &json!({"jsonrpc": "2.0", "id": id, "result": Value::Null}),
                    );
                }
            }
        }
    }
    Ok(())
}

fn apply_settings(state: &mut HostState, settings: &Value) {
    if let Some(h) = settings.get("unrealHost").and_then(Value::as_str)
        && !h.trim().is_empty()
    {
        state.unreal_host = h.trim().to_owned();
    }
    if let Some(p) = settings.get("unrealPort").and_then(Value::as_u64)
        && p > 0
        && p <= 65535
    {
        state.unreal_port = p as u16;
    }
}
