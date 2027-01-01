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
}

#[test]
fn end_to_end_dap_with_mock_unreal_debugger() {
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
        run_dap_with_writer(&mut reader, out_clone).unwrap();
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
    run_plugin_host_with_writer(&mut reader, out_buf.clone()).unwrap();

    let frames = decode_all_frames(&out_buf);
    assert!(frames.iter().any(|f| f["method"] == "winc/setStatus"));
    assert!(frames.iter().any(|f| f["method"] == "winc/render"));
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

/// Minimal cross-thread byte pipe using TCP loopback (stdlib only, zero extra deps).
fn os_pipe_pair() -> (std::net::TcpStream, std::net::TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let tx = std::net::TcpStream::connect(addr).unwrap();
    let (rx, _) = listener.accept().unwrap();
    (tx, rx)
}
