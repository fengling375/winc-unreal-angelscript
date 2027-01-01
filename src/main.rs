//! `winc-unreal-as`: pure-Rust all-in-one binary for Unreal Engine AngelScript in Winc.

use std::env;
use std::process;
use winc_unreal_as::{dap, lsp, plugin_host};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("plugin");

    match cmd {
        "--version" | "-V" | "version" => {
            println!("winc-unreal-as {}", env!("CARGO_PKG_VERSION"));
        }
        "install-local" => match plugin_host::ensure_local_bin_installed() {
            Ok(p) => println!("Installed to {}", p.display()),
            Err(e) => {
                eprintln!("install-local failed: {e}");
                process::exit(1);
            }
        },
        "lsp" => {
            let (host, port) = parse_host_port(&args[1..]);
            if let Err(e) = lsp::run_lsp(host, port) {
                eprintln!("winc-unreal-as lsp error: {e}");
                process::exit(1);
            }
        }
        "dap" => {
            if let Err(e) = dap::run_dap() {
                eprintln!("winc-unreal-as dap error: {e}");
                process::exit(1);
            }
        }
        "plugin" => {
            if let Err(e) = plugin_host::run_plugin_host() {
                eprintln!("winc-unreal-as plugin error: {e}");
                process::exit(1);
            }
        }
        other => {
            eprintln!(
                "Unknown subcommand '{other}'. Expected: plugin | lsp | dap | install-local | --version"
            );
            process::exit(2);
        }
    }
}

fn parse_host_port(args: &[String]) -> (String, u16) {
    let mut host = "127.0.0.1".to_owned();
    let mut port: u16 = 27099;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" if i + 1 < args.len() => {
                if !args[i + 1].trim().is_empty() {
                    host = args[i + 1].trim().to_owned();
                }
                i += 2;
            }
            "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse::<u16>()
                    && p > 0
                {
                    port = p;
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    (host, port)
}
