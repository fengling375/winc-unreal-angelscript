//! `winc-unreal-as`: pure-Rust all-in-one binary for Unreal Engine AngelScript in Winc.

use std::env;
use std::process;
use winc_unreal_as::{dap, lsp, plugin_host};

const DEFAULT_UNREAL_HOST: &str = "127.0.0.1";
const DEFAULT_UNREAL_PORT: u16 = 27099;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("plugin");

    match cmd {
        "--version" | "-V" | "version" => {
            println!("winc-unreal-as {}", env!("CARGO_PKG_VERSION"));
        }
        "lsp" => {
            let (host, port) = parse_host_port(&args[1..]);
            if let Err(e) = lsp::run_lsp(host, port) {
                eprintln!("winc-unreal-as lsp error: {e}");
                process::exit(1);
            }
        }
        "dap" => {
            let (host, port) = parse_host_port(&args[1..]);
            if let Err(e) = dap::run_dap(host, port) {
                eprintln!("winc-unreal-as dap error: {e}");
                process::exit(1);
            }
        }
        "plugin" => {
            let (host, port) = parse_host_port(&args[1..]);
            if let Err(e) = plugin_host::run_plugin_host(host, port) {
                eprintln!("winc-unreal-as plugin error: {e}");
                process::exit(1);
            }
        }
        other => {
            eprintln!("Unknown subcommand '{other}'. Expected: plugin | lsp | dap | --version");
            process::exit(2);
        }
    }
}

fn parse_host_port(args: &[String]) -> (String, u16) {
    let mut host = DEFAULT_UNREAL_HOST.to_owned();
    let mut port: u16 = DEFAULT_UNREAL_PORT;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parse_host_port_defaults_and_overrides() {
        assert_eq!(
            parse_host_port(&args(&[])),
            (DEFAULT_UNREAL_HOST.to_owned(), DEFAULT_UNREAL_PORT)
        );
        assert_eq!(
            parse_host_port(&args(&["--host", "10.0.0.5", "--port", "1234"])),
            ("10.0.0.5".to_owned(), 1234)
        );
        // Blank host and zero / invalid port fall back to the defaults.
        assert_eq!(
            parse_host_port(&args(&["--host", "  ", "--port", "0"])),
            (DEFAULT_UNREAL_HOST.to_owned(), DEFAULT_UNREAL_PORT)
        );
        assert_eq!(
            parse_host_port(&args(&["--port", "70000"])),
            (DEFAULT_UNREAL_HOST.to_owned(), DEFAULT_UNREAL_PORT)
        );
        // Dangling flags are ignored.
        assert_eq!(
            parse_host_port(&args(&["--host"])),
            (DEFAULT_UNREAL_HOST.to_owned(), DEFAULT_UNREAL_PORT)
        );
    }
}
