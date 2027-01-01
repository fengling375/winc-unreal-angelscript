//! Standard `Content-Length` framed JSON-RPC reader/writer shared by
//! Winc code plugin host, LSP server, and DAP debug adapter.

use serde_json::Value;
use std::io::{self, BufRead, Write};

/// Maximum single frame size accepted (32 MiB).
pub const MAX_FRAME_BYTES: usize = 32 << 20;

/// Read a single `Content-Length` framed JSON message. Returns `Ok(None)` on clean EOF.
pub fn read_frame(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut header_bytes: usize = 0;

    loop {
        let mut line = String::new();
        let n = input.read_line(&mut line)?;
        if n == 0 {
            return Ok(None);
        }
        header_bytes += n;
        if header_bytes > 16 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "JSON-RPC header exceeded 16 KiB",
            ));
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if content_length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            let len = val.trim().parse::<usize>().map_err(|e| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid Content-Length: {e}"),
                )
            })?;
            if len > MAX_FRAME_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("frame length {len} exceeds maximum {MAX_FRAME_BYTES}"),
                ));
            }
            content_length = Some(len);
        }
    }

    let len = content_length.ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length header")
    })?;
    let mut body = vec![0u8; len];
    input.read_exact(&mut body)?;
    let value: Value = serde_json::from_slice(&body).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid JSON body: {e}"),
        )
    })?;
    Ok(Some(value))
}

/// Write a single `Content-Length` framed JSON message and flush immediately.
pub fn write_frame(output: &mut impl Write, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    #[test]
    fn roundtrip_multiple_frames() {
        let mut buf = Vec::new();
        let m1 = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"});
        let m2 = json!({"jsonrpc": "2.0", "method": "exit", "params": {"text": "中文测试"}});
        write_frame(&mut buf, &m1).unwrap();
        write_frame(&mut buf, &m2).unwrap();

        let mut cursor = Cursor::new(buf);
        assert_eq!(read_frame(&mut cursor).unwrap(), Some(m1));
        assert_eq!(read_frame(&mut cursor).unwrap(), Some(m2));
        assert_eq!(read_frame(&mut cursor).unwrap(), None);
    }
}
