//! Winc `type: "code"` plugin host (`winc-unreal-as plugin`).
//!
//! Responsibilities:
//! 1. On startup, self-install the current executable into the user's login PATH
//!    (`~/.local/bin/winc-unreal-as` on macOS/Linux, `%USERPROFILE%\.local\bin\winc-unreal-as.exe`
//!    on Windows) and keep a copy in `~/.winc-unreal-as/bin/`, so Winc's `winc-unreal-as`
//!    language server and DAP commands resolve zero-config out of the box.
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

const BIN_NAME: &str = "winc-unreal-as";

/// Install the running binary into the user's PATH directory and the legacy plugin bin
/// directory. Returns the primary (PATH) target path.
pub fn ensure_local_bin_installed() -> io::Result<PathBuf> {
    let exe = std::env::current_exe()?;
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME not set"))?;

    let (primary, extra) = install_targets(&home, std::env::var_os("LOCALAPPDATA"));
    let mut first_ok: Option<PathBuf> = None;
    let mut last_err: Option<io::Error> = None;
    for target in [primary, extra] {
        match install_binary(&exe, &target) {
            Ok(()) => {
                if first_ok.is_none() {
                    first_ok = Some(target);
                }
            }
            Err(e) => last_err = Some(e),
        }
    }
    match (first_ok, last_err) {
        (Some(path), _) => Ok(path),
        (None, Some(e)) => Err(e),
        (None, None) => Err(io::Error::other("no install targets")),
    }
}

/// Primary target (a directory on the user's login PATH) and the secondary
/// `~/.winc-unreal-as/bin` copy.
///
/// macOS/Linux: `~/.local/bin/winc-unreal-as` + `~/.winc-unreal-as/bin/winc-unreal-as`.
/// Windows: `%USERPROFILE%\.local\bin\winc-unreal-as.exe` +
/// `%LOCALAPPDATA%\winc-unreal-as\bin\winc-unreal-as.exe` (falling back to
/// `~/.winc-unreal-as/bin/winc-unreal-as.exe` when `LOCALAPPDATA` is unset).
fn install_targets(home: &Path, local_app_data: Option<std::ffi::OsString>) -> (PathBuf, PathBuf) {
    #[cfg(windows)]
    {
        let file_name = format!("{BIN_NAME}.exe");
        let primary = home.join(".local").join("bin").join(&file_name);
        let extra_root = local_app_data
            .filter(|v| !v.is_empty())
            .map(|p| PathBuf::from(p).join("winc-unreal-as"))
            .unwrap_or_else(|| home.join(".winc-unreal-as"));
        let extra = extra_root.join("bin").join(file_name);
        (primary, extra)
    }
    #[cfg(not(windows))]
    {
        let _ = local_app_data;
        let primary = home.join(".local").join("bin").join(BIN_NAME);
        let extra = home.join(".winc-unreal-as").join("bin").join(BIN_NAME);
        (primary, extra)
    }
}

/// Symlink (Unix) or copy (Windows) the running executable to `target`.
fn install_binary(exe: &Path, target: &Path) -> io::Result<()> {
    if target == exe {
        return Ok(());
    }
    if let Some(dir) = target.parent() {
        fs::create_dir_all(dir)?;
    }
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is a directory", target.display()),
                ));
            }
            // Never unlink the running executable itself (it is hard-linked into the plugin).
            if let Ok(resolved) = fs::canonicalize(target)
                && resolved == exe
            {
                return Ok(());
            }
            if meta.file_type().is_symlink() && fs::read_link(target).is_ok_and(|p| p == exe) {
                return Ok(());
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let _ = fs::remove_file(target);
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(exe, target).is_ok() {
            return Ok(());
        }
    }
    fs::copy(exe, target)?;
    Ok(())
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
        // Seed offline UE reflection types before any live probe overwrites them.
        if !self.db.unreal_cache_loaded {
            self.db
                .load_unreal_database_cache(self.workspace.as_deref());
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
                                        // Persist so the next offline launch has UE reflection.
                                        let _ = TypeDatabase::save_unreal_database_cache(
                                            self.workspace.as_deref(),
                                            &v,
                                        );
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

    /// Chinese one-line description of the offline UE reflection cache state.
    fn describe_cache_zh(&self) -> String {
        let n = self.db.unreal_cache_types;
        let path = self
            .db
            .unreal_cache_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        match (self.db.unreal_cache_loaded, self.db.unreal_connected) {
            (true, true) => format!("离线缓存：{n} 个类型，来自 {path}（已由在线 UE 刷新）"),
            (true, false) => format!("离线缓存：{n} 个类型，来自 {path}（离线）"),
            (false, true) => "离线缓存：已连接在线 UE".to_owned(),
            (false, false) => "离线缓存：未加载".to_owned(),
        }
    }

    fn send_status(&self, writer: &Arc<Mutex<Box<dyn Write + Send>>>) {
        send_msg(
            writer,
            &json!({
                "jsonrpc": "2.0",
                "method": "winc/setStatus",
                "params": self.status_payload()
            }),
        );
    }

    fn send_explorer(&mut self, writer: &Arc<Mutex<Box<dyn Write + Send>>>, tab: u64) {
        let payload = self.render_explorer_nodes(tab);
        send_msg(
            writer,
            &json!({"jsonrpc": "2.0", "method": "winc/render", "params": payload}),
        );
    }

    fn status_payload(&self) -> Value {
        let (mods, script_types, ue_types) = self.db.stats();
        let cache_file = self.db.unreal_cache_path.as_ref().map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string())
        });
        let cache_types = self.db.unreal_cache_types;
        let cache_tag_zh = match (&cache_file, self.db.unreal_cache_loaded) {
            (Some(file), true) => format!("，离线缓存 {cache_types} 类型（{file}）"),
            _ => String::new(),
        };
        let cache_tag_en = match (&cache_file, self.db.unreal_cache_loaded) {
            (Some(file), true) => format!(", offline cache {cache_types} types ({file})"),
            _ => String::new(),
        };
        let text = if self.db.unreal_connected {
            if self.locale_zh {
                format!("UE-AS: 已连接 ({ue_types} 类型){cache_tag_zh}")
            } else {
                format!("UE-AS: Connected ({ue_types} types){cache_tag_en}")
            }
        } else if self.locale_zh {
            format!("UE-AS: 离线 ({mods} 文件 / {script_types} 类){cache_tag_zh}")
        } else {
            format!("UE-AS: Offline ({mods} files / {script_types} types){cache_tag_en}")
        };
        let tooltip = if self.locale_zh {
            format!(
                "Unreal AngelScript ({}:{}) — {} 个脚本、{} 个脚本类型、{} 个 UE 类型。{}. 点击重新连接并刷新。",
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types,
                self.describe_cache_zh()
            )
        } else {
            format!(
                "Unreal AngelScript ({}:{}) — {} scripts, {} script types, {} UE types. {}. Click to reconnect & refresh.",
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types,
                self.db.describe_unreal_cache()
            )
        };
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

        let cache_state = if self.locale_zh {
            self.describe_cache_zh()
        } else {
            self.db.describe_unreal_cache()
        };
        let cache_file = self
            .db
            .unreal_cache_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_owned());
        let summary = if self.locale_zh {
            format!(
                "状态：{} ({}:{}) · 本地脚本 {} 个 · 脚本类型 {} · UE 反射类型 {} · {}",
                if connected {
                    "已连接 UE Editor"
                } else {
                    "离线本地索引"
                },
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types,
                cache_state
            )
        } else {
            format!(
                "Status: {} ({}:{}) · {} scripts · {} script types · {} UE reflection types · {}",
                if connected {
                    "Connected to UE Editor"
                } else {
                    "Offline local index"
                },
                self.unreal_host,
                self.unreal_port,
                mods,
                script_types,
                ue_types,
                cache_state
            )
        };
        let cache_detail = if self.locale_zh {
            if self.db.unreal_cache_loaded {
                format!(
                    "离线缓存：已加载 {} 个 UE 类型 · 缓存文件：{}",
                    self.db.unreal_cache_types, cache_file
                )
            } else {
                "离线缓存：未加载（将使用内置类型）".to_owned()
            }
        } else if self.db.unreal_cache_loaded {
            format!(
                "Offline cache: {} UE types loaded · cache file: {}",
                self.db.unreal_cache_types, cache_file
            )
        } else {
            "Offline cache: none loaded (built-in types only)".to_owned()
        };

        let mut children = vec![
            json!({ "type": "text", "text": summary }),
            json!({ "type": "text", "text": cache_detail }),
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
                        "label": if self.locale_zh { "刷新" } else { "Refresh" }
                    }
                ]
            }),
            json!({
                "type": "box",
                "direction": "row",
                "gap": 8,
                "children": [
                    {
                        "type": "button",
                        "id": "reconnect",
                        "label": if self.locale_zh { "重新连接 UE" } else { "Reconnect UE" }
                    },
                    {
                        "type": "button",
                        "id": "clear_cache",
                        "label": if self.locale_zh { "清空反射缓存" } else { "Clear UE Cache" }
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
                        state.send_status(&writer);
                        state.send_explorer(&writer, tab);
                    } else if btn == "reconnect" {
                        // Force a fresh probe of `unrealHost:unrealPort` (even when a previous
                        // probe succeeded), drop any stale offline cache so the live UE
                        // reflection replaces it, then refresh workspace + status bar.
                        state
                            .db
                            .clear_unreal_database_cache(state.workspace.as_deref());
                        state.refresh_workspace();
                        state.probe_unreal();
                        state.send_status(&writer);
                        state.send_explorer(&writer, tab);
                    } else if btn == "clear_cache" {
                        // Drop the workspace cache file and fall back to built-in seeds.
                        // No re-probe here so offline users see the cleared state immediately.
                        state
                            .db
                            .clear_unreal_database_cache(state.workspace.as_deref());
                        state.send_status(&writer);
                        state.send_explorer(&writer, tab);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_targets_follow_platform_conventions() {
        let home = Path::new("/home/tester");
        let (primary, extra) = install_targets(home, None);
        #[cfg(not(windows))]
        {
            assert_eq!(primary, home.join(".local/bin/winc-unreal-as"));
            assert_eq!(extra, home.join(".winc-unreal-as/bin/winc-unreal-as"));
        }
        #[cfg(windows)]
        {
            assert_eq!(primary, home.join(".local/bin/winc-unreal-as.exe"));
            assert_eq!(extra, home.join(".winc-unreal-as/bin/winc-unreal-as.exe"));
            let (_, extra_appdata) =
                install_targets(home, Some(r"C:\Users\tester\AppData\Local".into()));
            assert_eq!(
                extra_appdata,
                Path::new(r"C:\Users\tester\AppData\Local")
                    .join(r"winc-unreal-as\bin\winc-unreal-as.exe")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn install_binary_symlinks_and_keeps_itself() {
        let dir = std::env::temp_dir().join(format!("winc_as_install_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let exe = std::env::current_exe().unwrap();
        let target = dir.join("nested/bin/winc-unreal-as");

        install_binary(&exe, &target).unwrap();
        assert_eq!(fs::read_link(&target).unwrap(), exe);
        // Idempotent: an existing symlink pointing at the same exe is left untouched.
        install_binary(&exe, &target).unwrap();
        assert_eq!(fs::read_link(&target).unwrap(), exe);
        // Installing "onto itself" must not remove the file.
        install_binary(&exe, &exe).unwrap();
        assert!(exe.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
