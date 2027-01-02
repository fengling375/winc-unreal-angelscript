use serde_json::{Value, json};
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use winc_unreal_as::dap::run_dap_with_writer;
use winc_unreal_as::lsp::run_lsp_with_writer;
use winc_unreal_as::plugin_host::run_plugin_host_with_writer;
use winc_unreal_as::type_db::TypeDatabase;
use winc_unreal_as::unreal_protocol::{MessageType, PacketBuilder};
use winc_unreal_as::wire::{read_frame, write_frame};

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn decode_all_frames(buf: &SharedBuf) -> Vec<Value> {
    let data = buf.0.lock().unwrap().clone();
    let mut cur = Cursor::new(data);
    let mut out = Vec::new();
    while let Ok(Some(v)) = read_frame(&mut cur) {
        out.push(v);
    }
    out
}

#[test]
fn end_to_end_lsp_with_mock_unreal_27099_server() {
    // No rootUri -> the bridge persists into the process cache dir; serialise on the env lock.
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    // Keep this bridge away from the helpers' process-wide default UE cache slot
    // (`default.ue-db.json`): the session has no `rootUri`, so without an isolated cache
    // directory a concurrently running test could restore a different workspace's cache and
    // replace `UMockWeaponComponent` before completion runs.
    let cache_dir = unique_temp_dir("e2e_lsp_cache");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());

    // 1. Start mock Unreal Editor TCP server pushing C++ reflection types
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_thread = thread::spawn(move || {
        if let Ok((mut sock, _)) = listener.accept() {
            let mut req_buf = [0u8; 64];
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = sock.read(&mut req_buf);

            let ue_db = json!({
                "UMockWeaponComponent": {
                    "inherits": "UActorComponent",
                    "doc": "Native weapon manager",
                    "properties": {
                        "AmmoCount": ["int32", "Remaining magazine bullets"]
                    },
                    "methods": [
                        {
                            "name": "FireWeapon",
                            "return": "bool",
                            "args": [{"name": "BurstCount", "type": "int32", "default": "1"}],
                            "ufunction": true,
                            "doc": "Fires BurstCount rounds"
                        }
                    ]
                }
            });
            let db_pkt = PacketBuilder::new(MessageType::DebugDatabase)
                .write_string(&ue_db.to_string())
                .finish_server_frame();
            let fin_pkt =
                PacketBuilder::new(MessageType::DebugDatabaseFinished).finish_server_frame();
            let _ = sock.write_all(&db_pkt);
            let _ = sock.write_all(&fin_pkt);
            thread::sleep(Duration::from_millis(300));
        }
    });

    // 2. Drive LSP over an OS pipe so background Unreal thread syncs before completion
    let (mut client_tx, server_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let lsp_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(server_rx);
        run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), port).unwrap();
    });

    let uri = "file:///Script/WeaponHero.as";
    let doc_src = r#"UCLASS()
class UHeroWeapon : UMockWeaponComponent
{
    void Shoot()
    {
        this.FireWeapon(3);
    }
};
"#;

    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .unwrap();
    // Wait briefly for mock Unreal TCP sync
    thread::sleep(Duration::from_millis(150));

    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": { "uri": uri, "languageId": "angelscript", "version": 1, "text": doc_src }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/completion",
            "params": { "textDocument": { "uri": uri }, "position": { "line": 5, "character": 15 } }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/hover",
            "params": { "textDocument": { "uri": uri }, "position": { "line": 5, "character": 15 } }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/documentSymbol",
            "params": { "textDocument": { "uri": uri } }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 5, "method": "shutdown"}),
    )
    .unwrap();
    write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
    drop(client_tx);

    lsp_thread.join().unwrap();
    let _ = server_thread.join();

    let frames = decode_all_frames(&out_buf);
    let comp = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(2)))
        .expect("completion response");
    let labels: Vec<&str> = comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(labels.contains(&"FireWeapon"), "labels: {labels:?}");

    let hover = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(3)))
        .expect("hover response");
    let md = hover["result"]["contents"]["value"].as_str().unwrap();
    assert!(
        md.contains("bool FireWeapon(int32 BurstCount = 1)"),
        "hover: {md}"
    );

    let syms = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(4)))
        .expect("documentSymbol response");
    assert_eq!(syms["result"][0]["name"], "UHeroWeapon");
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn end_to_end_dap_with_mock_unreal_debugger() {
    // Shares the process cache-dir env discipline with the LSP cache tests.
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let mock_ue = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 4096];
        let mut dec = winc_unreal_as::unreal_protocol::FrameDecoder::default();
        // Send server version and initial stopped event once StartDebugging arrives
        loop {
            match sock.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    // Client -> UE frames use len = 1 + payload.len(), so handle raw byte[4]
                    if n >= 5 {
                        let mtype = buf[4];
                        if mtype == MessageType::StartDebugging as u8 {
                            let ver = PacketBuilder::new(MessageType::DebugServerVersion)
                                .write_i32(2)
                                .finish_server_frame();
                            let stopped = PacketBuilder::new(MessageType::HasStopped)
                                .write_string("breakpoint")
                                .write_string("Hit breakpoint")
                                .write_string("WeaponHero.as:6")
                                .finish_server_frame();
                            let _ = sock.write_all(&ver);
                            let _ = sock.write_all(&stopped);
                        } else if mtype == MessageType::RequestCallStack as u8 {
                            let cs = PacketBuilder::new(MessageType::CallStack)
                                .write_i32(1)
                                .write_string("UHeroWeapon::Shoot")
                                .write_string("/Script/WeaponHero.as")
                                .write_i32(6)
                                .write_string("WeaponHero")
                                .finish_server_frame();
                            let _ = sock.write_all(&cs);
                        } else if mtype == MessageType::RequestEvaluate as u8 {
                            let ev = PacketBuilder::new(MessageType::Evaluate)
                                .write_string("AmmoCount")
                                .write_string("30")
                                .write_string("int32")
                                .write_i32(0)
                                .finish_server_frame();
                            let _ = sock.write_all(&ev);
                        } else if mtype == MessageType::Disconnect as u8 {
                            break;
                        }
                    }
                    let _ = &mut dec;
                }
            }
        }
    });

    let (mut client_tx, dap_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let dap_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(dap_rx);
        run_dap_with_writer(&mut reader, out_clone, "127.0.0.1".into(), port).unwrap();
    });

    write_frame(
        &mut client_tx,
        &json!({"seq": 1, "type": "request", "command": "initialize"}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"seq": 2, "type": "request", "command": "launch", "arguments": {"hostname": "127.0.0.1", "port": port}}),
    )
    .unwrap();
    thread::sleep(Duration::from_millis(80));
    write_frame(
        &mut client_tx,
        &json!({"seq": 3, "type": "request", "command": "stackTrace", "arguments": {"threadId": 1}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"seq": 4, "type": "request", "command": "evaluate", "arguments": {"expression": "AmmoCount", "frameId": 0}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"seq": 5, "type": "request", "command": "disconnect"}),
    )
    .unwrap();
    drop(client_tx);

    dap_thread.join().unwrap();
    let _ = mock_ue.join();

    let frames = decode_all_frames(&out_buf);
    assert!(frames.iter().any(|f| f["event"] == "stopped"));
    let st = frames
        .iter()
        .find(|f| f["command"] == "stackTrace")
        .unwrap();
    assert_eq!(st["body"]["stackFrames"][0]["name"], "UHeroWeapon::Shoot");
    let ev = frames.iter().find(|f| f["command"] == "evaluate").unwrap();
    assert_eq!(ev["body"]["result"], "30");
}

#[test]
fn end_to_end_winc_code_plugin_host_status_and_explorer() {
    // The plugin host loads/persists the UE cache via the process cache dir.
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = std::env::temp_dir().join("winc_as_host_test");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("Script")).unwrap();
    let script_file = tmp.join("Script/PlayerCharacter.as");
    std::fs::write(
        &script_file,
        "UCLASS()\nclass ATestPlayer : ACharacter\n{\n    UPROPERTY()\n    int32 Score = 0;\n};\n",
    )
    .unwrap();

    let mut input_bytes = Vec::new();
    write_frame(
        &mut input_bytes,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "winc/initialize",
            "params": {
                "locale": "zh-CN",
                "workspace": { "path": tmp.to_string_lossy() },
                "settings": { "unrealHost": "127.0.0.1", "unrealPort": 1 }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut input_bytes,
        &json!({"jsonrpc": "2.0", "method": "winc/pageOpened", "params": {"page": "explorer", "tab": 7}}),
    )
    .unwrap();
    write_frame(
        &mut input_bytes,
        &json!({"jsonrpc": "2.0", "method": "winc/input", "params": {"tab": 7, "id": "filter", "value": "ATestPlayer"}}),
    )
    .unwrap();
    write_frame(
        &mut input_bytes,
        &json!({"jsonrpc": "2.0", "method": "winc/click", "params": {"tab": 7, "id": "open-0"}}),
    )
    .unwrap();
    write_frame(
        &mut input_bytes,
        &json!({"jsonrpc": "2.0", "method": "winc/exit"}),
    )
    .unwrap();

    let out_buf = SharedBuf::default();
    let mut reader = Cursor::new(input_bytes);
    run_plugin_host_with_writer(&mut reader, out_buf.clone(), "127.0.0.1".into(), 27099).unwrap();

    let frames = decode_all_frames(&out_buf);
    assert!(frames.iter().any(|f| f["method"] == "winc/setStatus"));
    let renders: Vec<&Value> = frames
        .iter()
        .filter(|f| f["method"] == "winc/render")
        .collect();
    assert!(!renders.is_empty(), "expected winc/render frames");
    for render in &renders {
        let params = &render["params"];
        assert_eq!(
            params.get("page").and_then(Value::as_str),
            Some("explorer"),
            "winc/render must name the explorer page: {params}"
        );
        assert!(
            params.get("tab").is_some(),
            "winc/render must carry the tab: {params}"
        );
        assert!(
            params.get("nodes").and_then(Value::as_array).is_some(),
            "winc/render must carry the node tree: {params}"
        );
    }
    let open = frames
        .iter()
        .find(|f| f["method"] == "winc/openFile")
        .expect("winc/openFile jump");
    assert!(
        open["params"]["path"]
            .as_str()
            .unwrap()
            .ends_with("PlayerCharacter.as")
    );
    assert_eq!(open["params"]["line"], 2);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn plugin_manifest_and_assets_are_valid() {
    let dir = Path::new("plugins/unreal-angelscript");
    let manifest_text = std::fs::read_to_string(dir.join("plugin.json")).unwrap();
    let manifest: Value = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest["manifestVersion"], 1);
    assert_eq!(manifest["type"], "code");
    assert_eq!(manifest["id"], "fengling.unreal-angelscript");

    // Verify all referenced files exist inside plugin dir
    assert!(dir.join("syntax/angelscript.syntax").is_file());
    assert!(dir.join("snippets/angelscript.json").is_file());
    assert!(dir.join("icons/angelscript.svg").is_file());
    assert!(dir.join("locales/en-US.json").is_file());
    assert!(dir.join("locales/zh-CN.json").is_file());
    assert!(dir.join("LICENSE").is_file());
    assert!(dir.join("README.md").is_file());
    assert!(dir.join("README.zh-CN.md").is_file());

    // Validate JSON assets parse cleanly
    let _: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("snippets/angelscript.json")).unwrap(),
    )
    .unwrap();
    let _: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("locales/en-US.json")).unwrap())
            .unwrap();
    let _: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("locales/zh-CN.json")).unwrap())
            .unwrap();
}

/// Serialises integration tests that mutate process-wide env vars (`WINC_UE_AS_CACHE_DIR`).
static CACHE_ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let prev = std::env::var_os(key);
        // SAFETY: callers hold CACHE_ENV_LOCK, so no other test thread reads/writes env.
        unsafe { std::env::set_var(key, value) };
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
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

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "winc_as_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `DebugDatabase` payload pushed by the mock Unreal Editor server in the cache tests.
fn cached_ue_actor_db() -> Value {
    json!({
        "ACachedUeActor": {
            "inherits": "AActor",
            "doc": "C++ actor served by the mock Unreal 27099 server",
            "properties": {
                "CachedCharge": ["float", "Charge level cached from UE"]
            },
            "methods": [
                {
                    "name": "GetCachedPower",
                    "return": "float",
                    "args": [{"name": "Scale", "type": "float", "default": "1.0"}],
                    "const": true,
                    "ufunction": true,
                    "doc": "Returns cached power"
                }
            ]
        }
    })
}

/// Script that holds an `ACachedUeActor` local and completes/hovers `GetCachedPower`
/// at line 6, col 15; `Cached.` (line 8, col 14, right after the dot) lists every member
/// inherited from `AActor` plus the cached C++ members.
const CACHED_ACTOR_SCRIPT: &str = r#"UCLASS()
class UCacheHero : AActor
{
    void TestCached()
    {
        ACachedUeActor Cached = ACachedUeActor();
        Cached.GetCachedPower(2.0f);
        AActor Base = Cached;
        Cached.
    }
};
"#;

#[test]
fn lsp_debug_database_is_persisted_to_workspace_cache_dir() {
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = unique_temp_dir("cache_ws");
    let cache_dir = unique_temp_dir("cache_dir");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());

    // 1. Mock Unreal Editor 27099 TCP server pushing a custom C++ actor.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_thread = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 256];
        let _ = sock.read(&mut buf);
        let db_pkt = PacketBuilder::new(MessageType::DebugDatabase)
            .write_string(&cached_ue_actor_db().to_string())
            .finish_server_frame();
        let fin_pkt = PacketBuilder::new(MessageType::DebugDatabaseFinished).finish_server_frame();
        let _ = sock.write_all(&db_pkt);
        let _ = sock.write_all(&fin_pkt);
        // Keep the socket open until the client disconnects.
        while let Ok(n) = sock.read(&mut buf) {
            if n == 0 {
                break;
            }
        }
    });

    // 2. Drive one LSP session with the workspace root.
    let (mut client_tx, server_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let lsp_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(server_rx);
        run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), port).unwrap();
    });

    let root_uri = format!("file://{}", ws.to_string_lossy());
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "rootUri": root_uri }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .unwrap();

    // 3. Wait for the cache file to be written by the background UE bridge.
    let expected = TypeDatabase::cache_path_for_workspace(Some(ws.as_path())).unwrap();
    assert_eq!(expected.parent().unwrap(), cache_dir.as_path());
    assert!(
        expected
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".ue-db.json")
    );
    let mut persisted = false;
    for _ in 0..100 {
        if expected.is_file() {
            persisted = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        persisted,
        "cache file was not persisted: {}",
        expected.display()
    );

    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 9, "method": "shutdown"}),
    )
    .unwrap();
    write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
    drop(client_tx);
    lsp_thread.join().unwrap();
    let _ = server_thread.join();

    // 4. The cache file holds the raw DebugDatabase payload and has no tmp leftovers.
    let cached: Value = serde_json::from_str(&std::fs::read_to_string(&expected).unwrap()).unwrap();
    assert_eq!(cached, cached_ue_actor_db());
    let names: Vec<String> = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|n| n.contains(".tmp.")),
        "tmp leftovers: {names:?}"
    );
    assert_eq!(names.len(), 1, "unexpected cache files: {names:?}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[test]
fn lsp_offline_session_serves_cached_ue_reflection_without_unreal() {
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = unique_temp_dir("offline_ws");
    let cache_dir = unique_temp_dir("offline_cache");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());

    // 1. Session 1 (online): receive DebugDatabase from the mock UE server, which persists it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_thread = thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 256];
        let _ = sock.read(&mut buf);
        let db_pkt = PacketBuilder::new(MessageType::DebugDatabase)
            .write_string(&cached_ue_actor_db().to_string())
            .finish_server_frame();
        let _ = sock.write_all(&db_pkt);
        let _ = sock.write_all(
            &PacketBuilder::new(MessageType::DebugDatabaseFinished).finish_server_frame(),
        );
        while let Ok(n) = sock.read(&mut buf) {
            if n == 0 {
                break;
            }
        }
    });

    let root_uri = format!("file://{}", ws.to_string_lossy());
    {
        let (mut client_tx, server_rx) = os_pipe_pair();
        let out_buf = SharedBuf::default();
        let out_clone = out_buf.clone();
        let lsp_thread = thread::spawn(move || {
            let mut reader = std::io::BufReader::new(server_rx);
            run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), port).unwrap();
        });
        write_frame(
            &mut client_tx,
            &json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "rootUri": root_uri }
            }),
        )
        .unwrap();
        write_frame(
            &mut client_tx,
            &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        )
        .unwrap();
        let expected = TypeDatabase::cache_path_for_workspace(Some(ws.as_path())).unwrap();
        let mut persisted = false;
        for _ in 0..100 {
            if expected.is_file() {
                persisted = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            persisted,
            "session 1 did not persist cache: {}",
            expected.display()
        );
        write_frame(
            &mut client_tx,
            &json!({"jsonrpc": "2.0", "id": 9, "method": "shutdown"}),
        )
        .unwrap();
        write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
        drop(client_tx);
        lsp_thread.join().unwrap();
        let _ = server_thread.join();
        assert!(expected.is_file());
    }

    // 2. Session 2 (offline): Mock UE is gone; point the bridge at a closed port.
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (mut client_tx, server_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let lsp_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(server_rx);
        run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), closed_port).unwrap();
    });

    let script_path = ws.join("CacheHero.as");
    let script_uri = format!("file://{}", script_path.to_string_lossy());
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "rootUri": root_uri }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": script_uri,
                    "languageId": "angelscript",
                    "version": 1,
                    "text": CACHED_ACTOR_SCRIPT
                }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/completion",
            "params": { "textDocument": { "uri": script_uri }, "position": { "line": 6, "character": 15 } }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "textDocument/hover",
            "params": { "textDocument": { "uri": script_uri }, "position": { "line": 6, "character": 15 } }
        }),
    )
    .unwrap();
    // Receiver completion on `Cached.` (line 8, col 15 is right after the dot, empty prefix).
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 5, "method": "textDocument/completion",
            "params": { "textDocument": { "uri": script_uri }, "position": { "line": 8, "character": 15 } }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 9, "method": "shutdown"}),
    )
    .unwrap();
    write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
    drop(client_tx);
    lsp_thread.join().unwrap();

    let frames = decode_all_frames(&out_buf);
    let comp = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(2)))
        .expect("completion response");
    let items = comp["result"].as_array().unwrap();
    let power = items
        .iter()
        .find(|i| i["label"] == "GetCachedPower")
        .unwrap_or_else(|| panic!("GetCachedPower missing from completion: {items:?}"));
    assert_eq!(power["kind"], 2, "expected method kind");
    assert!(
        power["detail"]
            .as_str()
            .unwrap()
            .contains("float GetCachedPower(float Scale = 1.0)"),
        "detail: {}",
        power["detail"]
    );
    // Inherited built-in AActor members are still available alongside cached C++ types.
    let base_comp = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(5)))
        .expect("base completion response");
    let base_labels: Vec<&str> = base_comp["result"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|i| i["label"].as_str())
        .collect();
    assert!(
        base_labels.contains(&"GetActorLocation"),
        "base labels: {base_labels:?}"
    );
    assert!(
        base_labels.contains(&"GetCachedPower"),
        "base labels: {base_labels:?}"
    );

    let hover = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(3)))
        .expect("hover response");
    let md = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(
        md.contains("float GetCachedPower(float Scale = 1.0) const"),
        "hover: {md}"
    );
    assert!(md.contains("Returns cached power"), "hover doc: {md}");

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Recursively collect every string value inside a Winc render payload.
fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => {
            for v in a {
                collect_strings(v, out);
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                collect_strings(v, out);
            }
        }
        _ => {}
    }
}

/// Mock UE 27099 server that pushes `cached_ue_actor_db()` to every connection.
fn spawn_mock_ue_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut sock) = stream else { break };
            let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf);
            let db_pkt = PacketBuilder::new(MessageType::DebugDatabase)
                .write_string(&cached_ue_actor_db().to_string())
                .finish_server_frame();
            let _ = sock.write_all(&db_pkt);
            let _ = sock.write_all(
                &PacketBuilder::new(MessageType::DebugDatabaseFinished).finish_server_frame(),
            );
            // Keep the socket open until the client disconnects.
            while let Ok(n) = sock.read(&mut buf) {
                if n == 0 {
                    break;
                }
            }
        }
    });
    port
}

#[test]
fn plugin_host_explorer_reconnect_and_clear_cache_buttons() {
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = unique_temp_dir("host_reconnect_ws");
    let cache_dir = unique_temp_dir("host_reconnect_cache");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());
    std::fs::create_dir_all(ws.join("Script")).unwrap();
    std::fs::write(
        ws.join("Script/Hero.as"),
        "UCLASS()\nclass AReconnectHero : ACharacter\n{\n    UPROPERTY()\n    int32 Score = 0;\n};\n",
    )
    .unwrap();

    // 1. Seed a stale workspace cache that must disappear on `clear_cache`.
    let expected_cache = TypeDatabase::cache_path_for_workspace(Some(ws.as_path())).unwrap();
    TypeDatabase::save_unreal_database_cache(Some(ws.as_path()), &cached_ue_actor_db()).unwrap();
    assert!(expected_cache.is_file());

    // 2. Mock UE server — only reachable when the initial probe is pointed elsewhere.
    let ue_port = spawn_mock_ue_server();

    let mut input = Vec::new();
    write_frame(
        &mut input,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "winc/initialize",
            "params": {
                "locale": "zh-CN",
                "workspace": { "path": ws.to_string_lossy() },
                // Initial probe targets a closed port, so the plugin starts offline + cache.
                "settings": { "unrealHost": "127.0.0.1", "unrealPort": 1 }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut input,
        &json!({"jsonrpc": "2.0", "method": "winc/pageOpened", "params": {"page": "explorer", "tab": 3}}),
    )
    .unwrap();
    // Switch the configured port to the live mock UE and press Reconnect.
    write_frame(
        &mut input,
        &json!({"jsonrpc": "2.0", "method": "winc/settingsChanged",
                "params": {"unrealHost": "127.0.0.1", "unrealPort": ue_port}}),
    )
    .unwrap();
    write_frame(
        &mut input,
        &json!({"jsonrpc": "2.0", "method": "winc/click", "params": {"tab": 3, "id": "reconnect"}}),
    )
    .unwrap();
    write_frame(
        &mut input,
        &json!({"jsonrpc": "2.0", "method": "winc/click", "params": {"tab": 3, "id": "clear_cache"}}),
    )
    .unwrap();
    write_frame(
        &mut input,
        &json!({"jsonrpc": "2.0", "method": "winc/exit"}),
    )
    .unwrap();

    let out_buf = SharedBuf::default();
    let mut reader = Cursor::new(input);
    run_plugin_host_with_writer(&mut reader, out_buf.clone(), "127.0.0.1".into(), 27099).unwrap();
    let frames = decode_all_frames(&out_buf);

    let renders: Vec<&Value> = frames
        .iter()
        .filter(|f| f["method"] == "winc/render")
        .collect();
    assert!(
        renders.len() >= 3,
        "expected render frames: {}",
        renders.len()
    );
    let statuses: Vec<&Value> = frames
        .iter()
        .filter(|f| f["method"] == "winc/setStatus")
        .collect();
    assert!(
        statuses.len() >= 3,
        "expected setStatus frames: {}",
        statuses.len()
    );

    // Explorer page exposes both buttons (labels in Chinese for locale "zh-CN").
    let all_strings = |payload: &Value| -> Vec<String> {
        let mut out = Vec::new();
        collect_strings(payload, &mut out);
        out
    };
    let first_strings = all_strings(renders.first().unwrap());
    assert!(
        first_strings.iter().any(|s| s == "重新连接 UE"),
        "labels: {first_strings:?}"
    );
    assert!(
        first_strings.iter().any(|s| s == "清空反射缓存"),
        "labels: {first_strings:?}"
    );
    assert!(
        first_strings.iter().any(|s| s == "刷新"),
        "labels: {first_strings:?}"
    );
    // Cache state shows loaded type count and cache file name in the app locale.
    assert!(
        first_strings.iter().any(|s| s.contains("离线缓存")
            && s.contains(
                &expected_cache
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .to_string()
            )),
        "cache state missing file: {first_strings:?}"
    );

    // After `reconnect` the mock UE types are live in the status bar and explorer.
    let connected = statuses.iter().any(|s| {
        s["params"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("已连接"))
    });
    assert!(connected, "status: {statuses:?}");
    let ue_hit = renders
        .iter()
        .flat_map(|r| all_strings(r))
        .any(|s| s.contains("ACachedUeActor") || s.contains("GetCachedPower"));
    assert!(ue_hit, "explorer should list live UE types after reconnect");

    // After `clear_cache` the stale cache file is gone and the explorer reports no cache.
    assert!(!expected_cache.is_file(), "cache file should be removed");
    let last_strings = all_strings(renders.last().unwrap());
    assert!(
        last_strings.iter().any(|s| s.contains("离线缓存：未加载")),
        "cleared state: {last_strings:?}"
    );
    assert!(
        last_strings
            .iter()
            .any(|s| s.contains("已加载 0 个 UE 类型") || s.contains("未加载")),
        "cleared detail: {last_strings:?}"
    );
    let last_status = statuses.last().unwrap()["params"]["text"]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(
        !last_status.contains("离线缓存") || last_status.contains("未加载"),
        "status after clear: {last_status}"
    );

    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Script fixture mirroring the UE-AS sandbox: enum + struct + component + hero.
const OFFLINE_INFERENCE_SCRIPT: &str = r#"UENUM()
enum EDamageElement
{
    Fire,
    Ice,
    Lightning,
    Physical,
};

USTRUCT()
struct FCombatHitInfo
{
    UPROPERTY(EditAnywhere, BlueprintReadWrite)
    float32 RawDamage = 25.0f;

    UPROPERTY(EditAnywhere, BlueprintReadWrite)
    EDamageElement Element = EDamageElement.Physical;
};

UCLASS()
class UHealthComponent : UActorComponent
{
    UPROPERTY(EditAnywhere, BlueprintReadOnly)
    float32 MaxHealth = 100.0f;

    UFUNCTION(BlueprintCallable)
    float32 ApplyHit(FCombatHitInfo Hit) { return Hit.RawDamage; }
};

mixin void ReviveToFull(UHealthComponent Self)
{
    Self.ApplyHit(FCombatHitInfo());
}

UCLASS()
class AHeroCharacter : ACharacter
{
    UPROPERTY(DefaultComponent, Category = "Hero")
    UHealthComponent HealthComp;

    default UHealthComponent DefaultComp;

    void Tick()
    {
        FCombatHitInfo LocalHit;
        AHeroCharacter SpawnedHero = this;
        const UHealthComponent& CompRef = HealthComp;
        auto CastComp = Cast<UHealthComponent>(this);
        HealthComp.
        HealthComp.Ap
        EDamageElement::
        EDamageElement.
        EDamageElement.Fi
        SpawnedHero.
        SpawnedHero.Ta
        LocalHit.
        CompRef.
        CastComp.
        DefaultComp.
    }

    UFUNCTION(BlueprintCallable)
    void TakeHit(FCombatHitInfo Hit)
    {
        if (HealthComp == nullptr)
        {
            return;
        }
        Hit.
    }
};
"#;

#[test]
fn lsp_offline_inference_completes_enum_members_fields_and_locals() {
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cache_dir = unique_temp_dir("infer_cache");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());

    // Closed port: guarantees a pure offline session (no live UE reflection).
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let script = OFFLINE_INFERENCE_SCRIPT;
    let line_of = |needle: &str| -> u32 {
        script
            .lines()
            .position(|l| l.trim() == needle)
            .unwrap_or_else(|| panic!("line not found: {needle}")) as u32
    };
    let comp_line = line_of("EDamageElement::");
    let comp_line2 = line_of("EDamageElement.");
    let hero_comp = line_of("HealthComp.");
    let hero_comp_p = line_of("HealthComp.Ap");
    let hero_comp_p2 = line_of("SpawnedHero.");
    let spawned_prefix_line = line_of("SpawnedHero.Ta");
    let hero_comp_p3 = line_of("LocalHit.");
    let hero_comp_p4 = line_of("CompRef.");
    let hero_comp_p5 = line_of("CastComp.");
    let hero_comp_p6 = line_of("DefaultComp.");
    let hit_line = line_of("Hit.");
    // Definition target line of `Physical` in the enum fixture.
    let physical_def_line = line_of("Physical,");

    let (mut client_tx, server_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let lsp_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(server_rx);
        run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), closed_port).unwrap();
    });
    let uri = "file:///Script/OfflineHero.as";
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "languageId": "angelscript", "version": 1, "text": script } }
        }),
    )
    .unwrap();
    for (id, line) in [
        (10, comp_line),
        (11, comp_line2),
        (12, hero_comp),
        (13, hero_comp_p),
        (14, hero_comp_p2),
        (15, hero_comp_p3),
        (16, hero_comp_p4),
        (17, hero_comp_p5),
        (18, hero_comp_p6),
        (19, hit_line),
        (22, spawned_prefix_line),
    ] {
        let line_text = script.lines().nth(line as usize).unwrap();
        write_frame(
            &mut client_tx,
            &json!({
                "jsonrpc": "2.0", "id": id, "method": "textDocument/completion",
                "params": {
                    "textDocument": { "uri": uri },
                    "position": { "line": line, "character": line_text.chars().count() }
                }
            }),
        )
        .unwrap();
    }
    // `EDamageElement Element = EDamageElement.Physical;` — hover/definition on `Physical`.
    let physical_line = script
        .lines()
        .position(|l| l.contains("EDamageElement.Physical"))
        .unwrap() as u32;
    let physical_col = script
        .lines()
        .nth(physical_line as usize)
        .unwrap()
        .find("EDamageElement.Physical")
        .unwrap() as u32
        + "EDamageElement.".len() as u32
        + 2;
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 20, "method": "textDocument/hover",
                "params": {"textDocument": {"uri": uri}, "position": {"line": physical_line, "character": physical_col}}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 21, "method": "textDocument/definition",
                "params": {"textDocument": {"uri": uri}, "position": {"line": physical_line, "character": physical_col}}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}),
    )
    .unwrap();
    write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
    drop(client_tx);
    lsp_thread.join().unwrap();

    let frames = decode_all_frames(&out_buf);
    let labels = |id: i64| -> Vec<String> {
        frames
            .iter()
            .find(|f| f.get("id") == Some(&json!(id)))
            .unwrap_or_else(|| panic!("no response for id {id}"))["result"]
            .as_array()
            .unwrap_or_else(|| panic!("non-array completion for id {id}"))
            .iter()
            .filter_map(|i| i["label"].as_str().map(str::to_owned))
            .collect()
    };

    // Enum members via `::` and `.`
    let enum_colon = labels(10);
    let enum_dot = labels(11);
    for name in ["Fire", "Ice", "Lightning", "Physical"] {
        assert!(
            enum_colon.contains(&name.to_owned()),
            ":: labels: {enum_colon:?}"
        );
        assert!(
            enum_dot.contains(&name.to_owned()),
            ". labels: {enum_dot:?}"
        );
    }
    // Kind/detail of enum members
    let item = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(11)))
        .unwrap()["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["label"] == "Fire")
        .unwrap()
        .clone();
    assert_eq!(item["kind"], 20, "enum member kind");
    assert_eq!(item["detail"], "EDamageElement::Fire");

    // Class member property `HealthComp.` + mixin method
    let hero = labels(12);
    for name in ["MaxHealth", "ApplyHit", "ReviveToFull"] {
        assert!(
            hero.contains(&name.to_owned()),
            "HealthComp labels: {hero:?}"
        );
    }
    // Partial prefix after `.`
    let hero_p = labels(13);
    assert_eq!(
        hero_p,
        vec!["ApplyHit".to_owned()],
        "HealthComp.Ap: {hero_p:?}"
    );
    // Local `SpawnedHero.` -> AHeroCharacter members
    let spawned = labels(14);
    for name in ["HealthComp", "TakeHit"] {
        assert!(
            spawned.contains(&name.to_owned()),
            "SpawnedHero labels: {spawned:?}"
        );
    }
    // Local struct `LocalHit.`
    let local_hit = labels(15);
    assert!(
        local_hit.contains(&"RawDamage".to_owned()),
        "LocalHit: {local_hit:?}"
    );
    // `const T&` local, `auto = Cast<T>` local, `default` member
    let comp_ref = labels(16);
    assert!(
        comp_ref.contains(&"ApplyHit".to_owned()),
        "CompRef: {comp_ref:?}"
    );
    let cast_comp = labels(17);
    assert!(
        cast_comp.contains(&"ApplyHit".to_owned()),
        "CastComp: {cast_comp:?}"
    );
    let default_comp = labels(18);
    assert!(
        default_comp.contains(&"MaxHealth".to_owned()),
        "DefaultComp: {default_comp:?}"
    );
    // Parameter `Hit.` inside TakeHit
    let hit = labels(19);
    assert!(hit.contains(&"RawDamage".to_owned()), "Hit: {hit:?}");
    // Partial prefix `SpawnedHero.Ta` -> TakeHit (case-insensitive prefix match may also list
    // inherited `...Location` methods); the hero method must be present.
    let spawned_p = labels(22);
    assert!(
        spawned_p.contains(&"TakeHit".to_owned()),
        "SpawnedHero.Ta: {spawned_p:?}"
    );

    // Hover/definition on an enum member accessed via `EDamageElement.Physical`.
    let hover = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(20)))
        .unwrap();
    let md = hover["result"]["contents"]["value"].as_str().unwrap_or("");
    assert!(md.contains("EDamageElement::Physical"), "hover: {md}");
    let def = frames
        .iter()
        .find(|f| f.get("id") == Some(&json!(21)))
        .unwrap();
    assert!(
        def["result"].is_object(),
        "definition result: {}",
        def["result"]
    );
    assert!(
        def["result"]["uri"]
            .as_str()
            .unwrap_or("")
            .ends_with("OfflineHero.as"),
        "definition uri: {}",
        def["result"]
    );
    assert_eq!(
        def["result"]["range"]["start"]["line"], physical_def_line,
        "Physical definition line"
    );

    let _ = std::fs::remove_dir_all(&cache_dir);
}

/// Minimal cross-thread byte pipe using TCP loopback (stdlib only, zero extra deps).
fn os_pipe_pair() -> (std::net::TcpStream, std::net::TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let tx = std::net::TcpStream::connect(addr).unwrap();
    let (rx, _) = listener.accept().unwrap();
    (tx, rx)
}

/// Mock debug server that answers a `RequestCallStack` with one frame whose source path is
/// `source_path`. Returns the bound port and the server thread.
fn spawn_callstack_server(source_path: &'static str) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let Ok((mut sock, _)) = listener.accept() else {
            return;
        };
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 4096];
        loop {
            match sock.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) if n >= 5 => {
                    let mtype = buf[4];
                    if mtype == MessageType::RequestCallStack as u8 {
                        let cs = PacketBuilder::new(MessageType::CallStack)
                            .write_i32(1)
                            .write_string("UHeroWeapon::Shoot")
                            .write_string(source_path)
                            .write_i32(6)
                            .write_string("HeroWeapon")
                            .finish_server_frame();
                        let _ = sock.write_all(&cs);
                    } else if mtype == MessageType::Disconnect as u8 {
                        break;
                    }
                }
                Ok(_) => {}
            }
        }
        // Wait for the client's disconnect frame before exiting.
        let mut drain = [0u8; 64];
        let _ = sock.read(&mut drain);
    });
    (port, handle)
}

/// Runs `command` ("launch" or "attach") with `arguments` against a DAP process whose CLI
/// default debug target is the mock server's port, and returns the `stackTrace` response.
fn run_dap_stack_only(command: &str, arguments: Value, default_port: u16) -> Value {
    let (mut client_tx, dap_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let dap_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(dap_rx);
        run_dap_with_writer(&mut reader, out_clone, "127.0.0.1".into(), default_port).unwrap();
    });
    write_frame(
        &mut client_tx,
        &json!({"seq": 1, "type": "request", "command": "initialize"}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"seq": 2, "type": "request", "command": command, "arguments": arguments}),
    )
    .unwrap();
    thread::sleep(Duration::from_millis(80));
    write_frame(
        &mut client_tx,
        &json!({"seq": 3, "type": "request", "command": "stackTrace", "arguments": {"threadId": 1}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"seq": 4, "type": "request", "command": "disconnect"}),
    )
    .unwrap();
    drop(client_tx);
    dap_thread.join().unwrap();
    let frames = decode_all_frames(&out_buf);
    let launch_resp = frames
        .iter()
        .find(|f| f.get("request_seq") == Some(&json!(2)))
        .cloned()
        .expect("launch/attach response");
    assert_eq!(
        launch_resp["success"], true,
        "launch response: {launch_resp}"
    );
    frames
        .iter()
        .find(|f| f["command"] == "stackTrace")
        .cloned()
        .expect("stackTrace response")
}

#[test]
fn dap_launch_and_attach_fall_back_to_cli_host_port() {
    let ws = unique_temp_dir("dap_fallback_ws");
    std::fs::create_dir_all(ws.join("Script")).unwrap();
    let hero = ws.join("Script/Hero.as");
    std::fs::write(&hero, "class AHero {}\n").unwrap();
    let hero_canonical = std::fs::canonicalize(&hero).unwrap();
    // The workspace root doubles as the launch `cwd`: `workspaceFolder` is not a standard
    // DAP launch field, so this exercises the more common launch configuration.
    let hero_path: &'static str = Box::leak(
        hero_canonical
            .to_string_lossy()
            .into_owned()
            .into_boxed_str(),
    );

    for command in ["launch", "attach"] {
        // No hostname / port in the request: the CLI default host/port is used.
        let (port, server) = spawn_callstack_server(hero_path);
        let resp = run_dap_stack_only(
            command,
            json!({"cwd": ws.to_string_lossy(), "workspaceFolder": ws.to_string_lossy()}),
            port,
        );
        assert_eq!(
            resp["body"]["stackFrames"][0]["name"], "UHeroWeapon::Shoot",
            "{command} should connect to the CLI --port"
        );
        assert_eq!(
            resp["body"]["stackFrames"][0]["source"]["path"],
            hero_canonical.to_string_lossy().as_ref(),
            "{command} should expose the in-workspace source path"
        );
        let _ = server.join();
    }

    // Explicit hostname / port in the request win over the CLI defaults.
    let (port, server) = spawn_callstack_server(hero_path);
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let resp = run_dap_stack_only(
        "launch",
        json!({
            "hostname": "127.0.0.1",
            "port": port,
            "cwd": ws.to_string_lossy()
        }),
        closed,
    );
    assert_eq!(
        resp["body"]["stackFrames"][0]["name"], "UHeroWeapon::Shoot",
        "request port should override the CLI default"
    );
    let _ = server.join();
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn dap_stack_frames_omit_paths_outside_workspace_or_on_network_shares() {
    let ws = unique_temp_dir("dap_path_ws");
    let outside = unique_temp_dir("dap_path_outside");
    let secret = outside.join("Secret.as");
    std::fs::write(&secret, "class ASecret {}\n").unwrap();
    let secret_path: &'static str =
        Box::leak(secret.to_string_lossy().into_owned().into_boxed_str());

    for raw in [
        r"\\192.168.1.10\share\Hero.as",
        "//evil/share/Hero.as",
        r"\\?\UNC\host\share\a.as",
        "../../etc/passwd",
        secret_path,
    ] {
        let (port, server) = spawn_callstack_server(raw);
        let resp = run_dap_stack_only("launch", json!({"cwd": ws.to_string_lossy()}), port);
        let frame = &resp["body"]["stackFrames"][0];
        assert!(
            frame["source"].get("path").is_none(),
            "unsafe server path {raw:?} must not reach Winc: {frame}"
        );
        assert!(frame["source"]["name"].is_string());
        let _ = server.join();
    }
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn plugin_manifest_launches_bundled_binary_without_path_or_commands_permission() {
    let manifest: Value = serde_json::from_str(
        &std::fs::read_to_string("plugins/unreal-angelscript/plugin.json").unwrap(),
    )
    .unwrap();
    let permissions = manifest["permissions"].as_array().unwrap();
    assert!(
        !permissions.iter().any(|p| p == "commands"),
        "the unused `commands` permission must be gone"
    );
    assert!(
        !permissions.iter().any(|p| p["command"] == "winc-unreal-as"),
        "bare PATH program name must not be granted"
    );
    let settings = manifest["contributes"]["settings"].as_array().unwrap();
    let server_path = settings
        .iter()
        .find(|s| s["key"] == "serverPath")
        .expect("serverPath setting must exist");
    assert_eq!(server_path["type"], "choice");
    assert!(
        server_path["discover"]["auto"]["macos"]
            .as_str()
            .unwrap()
            .ends_with("/.winc-bin/winc-unreal-as")
    );
    assert!(
        server_path["discover"]["auto"]["windows"]
            .as_str()
            .unwrap()
            .ends_with("/.winc-bin/winc-unreal-as.exe")
    );
    let servers = manifest["contributes"]["languageServers"]
        .as_array()
        .unwrap();
    assert_eq!(servers.len(), 1, "cross-platform language server entry");
    let server = &servers[0];
    assert_eq!(server["platforms"], json!(["macos", "windows"]));
    assert!(
        server.get("localBin").is_none(),
        "must not rely on project-relative localBin or PATH"
    );
    let command = server["command"].as_str().unwrap();
    assert_eq!(
        command,
        "${setting:serverPath} lsp --host ${setting:unrealHost} --port ${setting:unrealPort}"
    );
    let debugger = &manifest["contributes"]["debuggers"][0];
    assert!(
        debugger.get("arguments").is_none(),
        "${{setting:...}} is not substituted in debugger arguments"
    );
    assert!(debugger.get("localBin").is_none());
    let cmds = debugger["commands"].as_array().unwrap();
    assert_eq!(
        cmds[0],
        "${setting:serverPath} dap --host ${setting:unrealHost} --port ${setting:unrealPort}"
    );
}

#[test]
fn lsp_rename_only_renames_the_matching_class_member() {
    const SCRIPT: &str = r#"UCLASS()
class AAlpha : AActor
{
    UPROPERTY()
    int32 Value = 0;

    UFUNCTION()
    void Reset()
    {
        Value = 0;
    }
};

UCLASS()
class ABeta : AActor
{
    UPROPERTY()
    int32 Value = 0;

    UFUNCTION()
    void Reset()
    {
        Value = 1;
    }
};

void UseBoth()
{
    AAlpha Alpha;
    ABeta Beta;
    Alpha.Reset();
    Beta.Reset();
    Alpha.Value = 10;
    Beta.Value = 20;
}
"#;
    let _lock = CACHE_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ws = unique_temp_dir("lsp_rename_ws");
    let cache_dir = unique_temp_dir("lsp_rename_cache");
    let _env = EnvGuard::set("WINC_UE_AS_CACHE_DIR", cache_dir.to_str().unwrap());
    let root_uri = format!("file://{}", ws.to_string_lossy());
    let script_path = ws.join("Script/TwoClasses.as");
    let script_uri = format!("file://{}", script_path.to_string_lossy());
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (mut client_tx, server_rx) = os_pipe_pair();
    let out_buf = SharedBuf::default();
    let out_clone = out_buf.clone();
    let lsp_thread = thread::spawn(move || {
        let mut reader = std::io::BufReader::new(server_rx);
        run_lsp_with_writer(&mut reader, out_clone, "127.0.0.1".into(), closed_port).unwrap();
    });

    let alpha_decl_line = SCRIPT
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("void Reset()"))
        .unwrap()
        .0 as u32;
    let reset_col = SCRIPT
        .lines()
        .nth(alpha_decl_line as usize)
        .unwrap()
        .find("Reset")
        .unwrap() as u32
        + 2;
    let alpha_call_line = SCRIPT
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("Alpha.Reset();"))
        .unwrap()
        .0 as u32;
    let call_col = SCRIPT
        .lines()
        .nth(alpha_call_line as usize)
        .unwrap()
        .find("Reset")
        .unwrap() as u32
        + 2;
    let unreal_line = SCRIPT
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("AActor"))
        .unwrap()
        .0 as u32;
    let unreal_col = SCRIPT
        .lines()
        .nth(unreal_line as usize)
        .unwrap()
        .find("AActor")
        .unwrap() as u32
        + 2;

    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "rootUri": root_uri }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": script_uri,
                    "languageId": "angelscript",
                    "version": 1,
                    "text": SCRIPT
                }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 2, "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": script_uri },
                "position": { "line": alpha_decl_line, "character": reset_col },
                "newName": "ResetState"
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 3, "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": script_uri },
                "position": { "line": alpha_call_line, "character": call_col },
                "newName": "ResetState"
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({
            "jsonrpc": "2.0", "id": 4, "method": "textDocument/prepareRename",
            "params": {
                "textDocument": { "uri": script_uri },
                "position": { "line": unreal_line, "character": unreal_col }
            }
        }),
    )
    .unwrap();
    write_frame(
        &mut client_tx,
        &json!({"jsonrpc": "2.0", "id": 9, "method": "shutdown"}),
    )
    .unwrap();
    write_frame(&mut client_tx, &json!({"jsonrpc": "2.0", "method": "exit"})).unwrap();
    drop(client_tx);
    lsp_thread.join().unwrap();

    let frames = decode_all_frames(&out_buf);
    let find = |id: i64| {
        frames
            .iter()
            .find(|f| f.get("id") == Some(&json!(id)))
            .unwrap_or_else(|| panic!("missing response id {id}: {frames:?}"))
    };
    let resp2 = find(2);
    let resp3 = find(3);
    let resp4 = find(4);
    let edits = |resp: &Value| -> Vec<(u32, u32, u32, String)> {
        let mut out = Vec::new();
        if let Some(map) = resp["result"]["changes"].as_object() {
            for (uri, list) in map {
                let _ = uri;
                for e in list.as_array().into_iter().flatten() {
                    out.push((
                        e["range"]["start"]["line"].as_u64().unwrap() as u32,
                        e["range"]["start"]["character"].as_u64().unwrap() as u32,
                        e["range"]["end"]["character"].as_u64().unwrap() as u32,
                        e["newText"].as_str().unwrap().to_owned(),
                    ));
                }
            }
        }
        out
    };
    let e2 = edits(resp2);
    let e3 = edits(resp3);
    assert_eq!(e2, e3, "rename from declaration and call must match");
    assert_eq!(e2.len(), 2, "only AAlpha::Reset and Alpha.Reset(): {e2:?}");
    assert!(e2.iter().all(|(_, _, _, name)| name == "ResetState"));
    let lines: Vec<u32> = e2.iter().map(|(l, _, _, _)| *l).collect();
    assert!(lines.contains(&alpha_decl_line), "{lines:?}");
    assert!(lines.contains(&alpha_call_line), "{lines:?}");
    // The Unreal C++ reflection base (AActor) cannot be renamed.
    assert!(
        resp4["result"].is_null(),
        "prepareRename on AActor: {}",
        resp4["result"]
    );
    let _ = std::fs::remove_dir_all(&ws);
    let _ = std::fs::remove_dir_all(&cache_dir);
}
