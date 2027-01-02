//! Binary TCP protocol compatible with Hazelight's UnrealEngine-Angelscript
//! reflection & debugging server (default `127.0.0.1:27099`).
//!
//! Frame layout (little-endian):
//! - Outgoing (client -> UE): `[u32 len][u8 msg_type][payload...]` where `len = 1 + payload.len()`.
//! - Incoming (UE -> client): `[u32 msglen][u8 msg_type][payload...]` where `msglen` is payload byte count
//!   (matching Hazelight's `readMessages`: checks `msglen <= remaining - 5` and advances `5 + msglen`).

use serde_json::Value;

/// Largest accepted payload of a single UE frame (64 MiB). Larger length prefixes are
/// rejected outright so a malicious or corrupt server cannot make the client wait for or
/// allocate an arbitrary amount of memory.
pub const MAX_FRAME_SIZE: usize = 64 * 1024 * 1024;

/// Largest accepted length of a single `FString` payload (16 MiB).
pub const MAX_STRING_BYTES: usize = 16 * 1024 * 1024;

/// Largest number of records accepted from a count-prefixed array (`Diagnostics`, `CallStack`,
/// `Variables`).
pub const MAX_RECORDS: usize = 100_000;

/// Fixed framing overhead of a payload (`[u32 len][u8 type]`).
const FRAME_HEADER_BYTES: usize = 5;

/// Exact `MessageType` discriminants matching `Hazelight/vscode-unreal-angelscript`.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageType {
    Diagnostics = 0,
    RequestDebugDatabase = 1,
    DebugDatabase = 2,

    StartDebugging = 3,
    StopDebugging = 4,
    Pause = 5,
    Continue = 6,

    RequestCallStack = 7,
    CallStack = 8,

    ClearBreakpoints = 9,
    SetBreakpoint = 10,

    HasStopped = 11,
    HasContinued = 12,

    StepOver = 13,
    StepIn = 14,
    StepOut = 15,

    EngineBreak = 16,

    RequestVariables = 17,
    Variables = 18,

    RequestEvaluate = 19,
    Evaluate = 20,
    GoToDefinition = 21,

    BreakOptions = 22,
    RequestBreakFilters = 23,
    BreakFilters = 24,

    Disconnect = 25,

    DebugDatabaseFinished = 26,
    AssetDatabaseInit = 27,
    AssetDatabase = 28,
    AssetDatabaseFinished = 29,
    FindAssets = 30,
    DebugDatabaseSettings = 31,

    PingAlive = 32,

    DebugServerVersion = 33,
    CreateBlueprint = 34,

    ReplaceAssetDefinition = 35,

    SetDataBreakpoints = 36,
    ClearDataBreakpoints = 37,

    StopPie = 38,
}

impl MessageType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Diagnostics),
            1 => Some(Self::RequestDebugDatabase),
            2 => Some(Self::DebugDatabase),
            3 => Some(Self::StartDebugging),
            4 => Some(Self::StopDebugging),
            5 => Some(Self::Pause),
            6 => Some(Self::Continue),
            7 => Some(Self::RequestCallStack),
            8 => Some(Self::CallStack),
            9 => Some(Self::ClearBreakpoints),
            10 => Some(Self::SetBreakpoint),
            11 => Some(Self::HasStopped),
            12 => Some(Self::HasContinued),
            13 => Some(Self::StepOver),
            14 => Some(Self::StepIn),
            15 => Some(Self::StepOut),
            16 => Some(Self::EngineBreak),
            17 => Some(Self::RequestVariables),
            18 => Some(Self::Variables),
            19 => Some(Self::RequestEvaluate),
            20 => Some(Self::Evaluate),
            21 => Some(Self::GoToDefinition),
            22 => Some(Self::BreakOptions),
            23 => Some(Self::RequestBreakFilters),
            24 => Some(Self::BreakFilters),
            25 => Some(Self::Disconnect),
            26 => Some(Self::DebugDatabaseFinished),
            27 => Some(Self::AssetDatabaseInit),
            28 => Some(Self::AssetDatabase),
            29 => Some(Self::AssetDatabaseFinished),
            30 => Some(Self::FindAssets),
            31 => Some(Self::DebugDatabaseSettings),
            32 => Some(Self::PingAlive),
            33 => Some(Self::DebugServerVersion),
            34 => Some(Self::CreateBlueprint),
            35 => Some(Self::ReplaceAssetDefinition),
            36 => Some(Self::SetDataBreakpoints),
            37 => Some(Self::ClearDataBreakpoints),
            38 => Some(Self::StopPie),
            _ => None,
        }
    }
}

/// Raw decoded message frame from Unreal Engine.
#[derive(Debug, Clone)]
pub struct RawMessage {
    pub msg_type_raw: u8,
    pub payload: Vec<u8>,
}

impl RawMessage {
    pub fn msg_type(&self) -> Option<MessageType> {
        MessageType::from_u8(self.msg_type_raw)
    }

    pub fn reader(&self) -> PayloadReader<'_> {
        PayloadReader {
            buf: &self.payload,
            offset: 0,
        }
    }
}

/// Stateful TCP stream accumulator that splits incoming bytes into `RawMessage` frames.
#[derive(Default)]
pub struct FrameDecoder {
    pending: Vec<u8>,
    /// Length prefix of a frame whose header requested more than [`MAX_FRAME_SIZE`] payload
    /// bytes: that many frame bytes are skipped before decoding resumes.
    reject_remaining: usize,
}

impl FrameDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<RawMessage> {
        let mut out = Vec::new();
        let mut input = bytes;
        if self.reject_remaining > 0 {
            let skip = self.reject_remaining.min(input.len());
            self.reject_remaining -= skip;
            input = &input[skip..];
        }
        self.pending.extend_from_slice(input);
        while self.pending.len() >= 5 {
            let msglen = u32::from_le_bytes([
                self.pending[0],
                self.pending[1],
                self.pending[2],
                self.pending[3],
            ]) as usize;
            if msglen > MAX_FRAME_SIZE {
                // Oversized frame: drop what is buffered, never wait for the declared size
                // (e.g. 4 GiB), and skip the remaining frame bytes as they arrive.
                let total = msglen.saturating_add(FRAME_HEADER_BYTES);
                let buffered = self.pending.len().min(total);
                self.reject_remaining = total - buffered;
                self.pending.clear();
                break;
            }
            let msg_type_raw = self.pending[4];
            if msglen <= self.pending.len() - 5 {
                let payload = self.pending[5..5 + msglen].to_vec();
                self.pending.drain(..5 + msglen);
                out.push(RawMessage {
                    msg_type_raw,
                    payload,
                });
            } else {
                // Incomplete frame: the header is bounded by MAX_FRAME_SIZE, so the buffer
                // never grows beyond header + payload + one read chunk.
                break;
            }
        }
        out
    }
}

/// Little-endian binary reader matching Hazelight's `Message` helper methods.
pub struct PayloadReader<'a> {
    buf: &'a [u8],
    offset: usize,
}

impl<'a> PayloadReader<'a> {
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.offset)
    }

    pub fn read_i32(&mut self) -> Option<i32> {
        if self.remaining() < 4 {
            return None;
        }
        let v = i32::from_le_bytes([
            self.buf[self.offset],
            self.buf[self.offset + 1],
            self.buf[self.offset + 2],
            self.buf[self.offset + 3],
        ]);
        self.offset += 4;
        Some(v)
    }

    pub fn read_i8(&mut self) -> Option<i8> {
        if self.remaining() < 1 {
            return None;
        }
        let v = self.buf[self.offset] as i8;
        self.offset += 1;
        Some(v)
    }

    pub fn read_u8(&mut self) -> Option<u8> {
        if self.remaining() < 1 {
            return None;
        }
        let v = self.buf[self.offset];
        self.offset += 1;
        Some(v)
    }

    pub fn read_u64(&mut self) -> Option<u64> {
        if self.remaining() < 8 {
            return None;
        }
        let v = u64::from_le_bytes(self.buf[self.offset..self.offset + 8].try_into().ok()?);
        self.offset += 8;
        Some(v)
    }

    pub fn read_bool(&mut self) -> Option<bool> {
        Some(self.read_i32()? != 0)
    }

    /// Reads an Unreal `FString` serialized as `[i32 count][bytes]`:
    /// - `count > 0`: UTF-8 bytes of length `count` (strip trailing `\0`)
    /// - `count < 0`: UTF-16LE code units of length `-count` (strip trailing `\0`)
    /// - `count == 0`: empty string
    pub fn read_string(&mut self) -> Option<String> {
        let num = self.read_i32()?;
        if num == 0 {
            return Some(String::new());
        }
        if num < 0 {
            let units = num.unsigned_abs() as usize;
            let byte_len = units.checked_mul(2)?;
            if byte_len > MAX_STRING_BYTES || self.remaining() < byte_len {
                return None;
            }
            let slice = &self.buf[self.offset..self.offset + byte_len];
            self.offset += byte_len;
            let mut u16s: Vec<u16> = Vec::with_capacity(units);
            for c in slice.as_chunks::<2>().0 {
                u16s.push(u16::from_le_bytes([c[0], c[1]]));
            }
            if u16s.last() == Some(&0) {
                u16s.pop();
            }
            Some(String::from_utf16_lossy(&u16s))
        } else {
            let byte_len = num as usize;
            if byte_len > MAX_STRING_BYTES || self.remaining() < byte_len {
                return None;
            }
            let mut slice = &self.buf[self.offset..self.offset + byte_len];
            self.offset += byte_len;
            if slice.last() == Some(&0) {
                slice = &slice[..slice.len() - 1];
            }
            Some(String::from_utf8_lossy(slice).into_owned())
        }
    }

    /// Reads a record count and validates it against [`MAX_RECORDS`], the remaining payload
    /// bytes and the minimum serialized size of one record.
    fn read_count(&mut self, min_item_bytes: usize) -> Option<usize> {
        let raw = self.read_i32()?;
        if raw < 0 {
            return None;
        }
        let count = raw as usize;
        if count > MAX_RECORDS {
            return None;
        }
        if count
            .checked_mul(min_item_bytes)
            .is_none_or(|needed| needed > self.remaining())
        {
            return None;
        }
        Some(count)
    }
}

/// Smallest possible serialized size of one record, used to cap initial allocation: the
/// length prefix of at least one string plus the fixed fields.
const DIAGNOSTIC_MIN_BYTES: usize = 4 + 4 + 4 + 4 + 4;
const CALLSTACK_MIN_BYTES: usize = 4 + 4 + 4;
const VARIABLE_MIN_BYTES: usize = 4 + 4 + 4 + 4;

/// Outgoing frame builder (client -> Unreal Engine).
pub struct PacketBuilder {
    msg_type: MessageType,
    payload: Vec<u8>,
}

impl PacketBuilder {
    pub fn new(msg_type: MessageType) -> Self {
        Self {
            msg_type,
            payload: Vec::new(),
        }
    }

    pub fn write_i32(mut self, v: i32) -> Self {
        self.payload.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn write_string(mut self, s: &str) -> Self {
        let bytes = s.as_bytes();
        let len = (bytes.len() + 1) as i32;
        self.payload.extend_from_slice(&len.to_le_bytes());
        self.payload.extend_from_slice(bytes);
        self.payload.push(0);
        self
    }

    /// Encode client -> UE packet (`len = 1 + payload.len()`, matching Hazelight `msg.length - 4`).
    pub fn finish(self) -> Vec<u8> {
        let len = (1 + self.payload.len()) as u32;
        let mut out = Vec::with_capacity(5 + self.payload.len());
        out.extend_from_slice(&len.to_le_bytes());
        out.push(self.msg_type as u8);
        out.extend_from_slice(&self.payload);
        out
    }

    /// Encode server -> client packet (`msglen = payload.len()`, used by mock servers & tests).
    #[allow(dead_code)]
    pub fn finish_server_frame(self) -> Vec<u8> {
        let len = self.payload.len() as u32;
        let mut out = Vec::with_capacity(5 + self.payload.len());
        out.extend_from_slice(&len.to_le_bytes());
        out.push(self.msg_type as u8);
        out.extend_from_slice(&self.payload);
        out
    }
}

// ---- High-level client -> UE packet constructors ----

pub fn build_simple(msg_type: MessageType) -> Vec<u8> {
    PacketBuilder::new(msg_type).finish()
}

pub fn build_request_debug_database() -> Vec<u8> {
    build_simple(MessageType::RequestDebugDatabase)
}

pub fn build_disconnect() -> Vec<u8> {
    build_simple(MessageType::Disconnect)
}

pub fn build_start_debugging(version: i32) -> Vec<u8> {
    PacketBuilder::new(MessageType::StartDebugging)
        .write_i32(version)
        .finish()
}

pub fn build_clear_breakpoints(pathname: &str, module_name: &str) -> Vec<u8> {
    PacketBuilder::new(MessageType::ClearBreakpoints)
        .write_string(pathname)
        .write_string(module_name)
        .finish()
}

pub fn build_set_breakpoint(id: i32, pathname: &str, line: i32, module_name: &str) -> Vec<u8> {
    PacketBuilder::new(MessageType::SetBreakpoint)
        .write_string(pathname)
        .write_i32(line)
        .write_i32(id)
        .write_string(module_name)
        .finish()
}

pub fn build_request_variables(var_path: &str) -> Vec<u8> {
    PacketBuilder::new(MessageType::RequestVariables)
        .write_string(var_path)
        .finish()
}

pub fn build_request_evaluate(expr: &str, frame_id: i32) -> Vec<u8> {
    PacketBuilder::new(MessageType::RequestEvaluate)
        .write_string(expr)
        .write_i32(frame_id)
        .finish()
}

pub fn build_goto(typename: &str, symbol_name: &str) -> Vec<u8> {
    PacketBuilder::new(MessageType::GoToDefinition)
        .write_string(typename)
        .write_string(symbol_name)
        .finish()
}

// ---- High-level UE -> client parsed structs ----

#[derive(Debug, Clone)]
pub struct UnrealDiagnosticItem {
    pub message: String,
    pub line: u32, // 1-based from UE
    pub column: u32,
    pub is_error: bool,
    pub is_info: bool,
}

#[derive(Debug, Clone)]
pub struct UnrealDiagnosticsPacket {
    pub local_path: String,
    pub items: Vec<UnrealDiagnosticItem>,
}

pub fn parse_diagnostics(msg: &RawMessage) -> Option<UnrealDiagnosticsPacket> {
    let mut r = msg.reader();
    let local_path = r.read_string()?;
    let count = r.read_count(DIAGNOSTIC_MIN_BYTES)?;
    let mut items = Vec::with_capacity(count.min(r.remaining() / DIAGNOSTIC_MIN_BYTES));
    for _ in 0..count {
        let message = r.read_string()?;
        let line = r.read_i32()?.max(1) as u32;
        let column = r.read_i32()?.max(0) as u32;
        let is_error = r.read_bool()?;
        let is_info = r.read_bool()?;
        items.push(UnrealDiagnosticItem {
            message,
            line,
            column,
            is_error,
            is_info,
        });
    }
    Some(UnrealDiagnosticsPacket { local_path, items })
}

pub fn parse_debug_database_json(msg: &RawMessage) -> Option<Value> {
    let mut r = msg.reader();
    let json_str = r.read_string()?;
    serde_json::from_str(&json_str).ok()
}

#[derive(Debug, Clone)]
pub struct UnrealStopped {
    pub reason: String,
    pub description: String,
    pub text: String,
}

pub fn parse_stopped(msg: &RawMessage) -> Option<UnrealStopped> {
    let mut r = msg.reader();
    let reason = r.read_string()?;
    let description = r.read_string()?;
    let text = r.read_string()?;
    Some(UnrealStopped {
        reason,
        description,
        text,
    })
}

#[derive(Debug, Clone)]
pub struct UnrealStackFrame {
    pub name: String,
    pub source_path: String,
    pub line: i32,
    pub module_name: String,
}

pub fn parse_callstack(msg: &RawMessage) -> Option<Vec<UnrealStackFrame>> {
    let mut r = msg.reader();
    let count = r.read_count(CALLSTACK_MIN_BYTES)?;
    let mut frames = Vec::with_capacity(count.min(r.remaining() / CALLSTACK_MIN_BYTES));
    for _ in 0..count {
        let name = r.read_string()?;
        let source_path = r.read_string()?;
        let line = r.read_i32()?;
        let module_name = r.read_string().unwrap_or_default();
        frames.push(UnrealStackFrame {
            name,
            source_path,
            line,
            module_name,
        });
    }
    Some(frames)
}

#[derive(Debug, Clone)]
pub struct UnrealVariable {
    pub name: String,
    pub value: String,
    pub type_name: String,
    pub has_members: bool,
    pub address: u64,
    pub value_size: i32,
}

pub fn parse_variables(msg: &RawMessage, server_version: i32) -> Option<Vec<UnrealVariable>> {
    let mut r = msg.reader();
    let count = r.read_count(VARIABLE_MIN_BYTES)?;
    let mut vars = Vec::with_capacity(count.min(r.remaining() / VARIABLE_MIN_BYTES));
    for _ in 0..count {
        let name = r.read_string()?;
        let value = r.read_string()?;
        let type_name = r.read_string()?;
        let has_members = r.read_bool()?;
        let (address, value_size) = if server_version >= 2 && r.remaining() >= 9 {
            (
                r.read_u64().unwrap_or(0),
                i32::from(r.read_u8().unwrap_or(0)),
            )
        } else {
            (0, 0)
        };
        vars.push(UnrealVariable {
            name,
            value,
            type_name,
            has_members,
            address,
            value_size,
        });
    }
    Some(vars)
}

pub fn parse_evaluate(msg: &RawMessage) -> Option<UnrealVariable> {
    let mut r = msg.reader();
    let name = r.read_string()?;
    let value = r.read_string()?;
    let type_name = r.read_string()?;
    let has_members = r.read_bool()?;
    Some(UnrealVariable {
        name,
        value,
        type_name,
        has_members,
        address: 0,
        value_size: 0,
    })
}

pub fn parse_set_breakpoint_ack(msg: &RawMessage) -> Option<(String, i32, i32)> {
    let mut r = msg.reader();
    let filename = r.read_string()?;
    let line = r.read_i32()?;
    let id = r.read_i32()?;
    Some((filename, line, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_variables_v2_reads_u64_address_and_u8_value_size() {
        let mut payload = Vec::new();
        // count = 2
        payload.extend_from_slice(&2i32.to_le_bytes());
        for (name, val, ty, has_members, addr, sz) in [
            (
                "PreviewDamage",
                "15.0",
                "float32",
                false,
                0x1234_5678u64,
                4u8,
            ),
            (
                "DefaultHit",
                "FCombatHitInfo{}",
                "FCombatHitInfo",
                true,
                0x9abc_def0u64,
                32u8,
            ),
        ] {
            for s in [name, val, ty] {
                let bytes = s.as_bytes();
                payload.extend_from_slice(&((bytes.len() + 1) as i32).to_le_bytes());
                payload.extend_from_slice(bytes);
                payload.push(0);
            }
            payload.extend_from_slice(&(if has_members { 1i32 } else { 0i32 }).to_le_bytes());
            payload.extend_from_slice(&addr.to_le_bytes());
            payload.push(sz);
        }
        let msg = RawMessage {
            msg_type_raw: MessageType::Variables as u8,
            payload,
        };
        let vars = parse_variables(&msg, 2).expect("parse v2 variables");
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].name, "PreviewDamage");
        assert_eq!(vars[0].value, "15.0");
        assert_eq!(vars[0].address, 0x1234_5678);
        assert_eq!(vars[0].value_size, 4);
        assert_eq!(vars[1].name, "DefaultHit");
        assert!(vars[1].has_members);
        assert_eq!(vars[1].value_size, 32);
    }

    #[test]
    fn frame_decoder_handles_split_and_utf16_strings() {
        // Construct a UTF-16LE FString payload inside Diagnostics
        let path = "/Game/Test.as";
        let frame = PacketBuilder::new(MessageType::Diagnostics)
            .write_string(path)
            .write_i32(1)
            .write_string("Undefined symbol Foo")
            .write_i32(42)
            .write_i32(5)
            .write_i32(1)
            .write_i32(0)
            .finish_server_frame();

        let mut dec = FrameDecoder::default();
        assert!(dec.push(&frame[..3]).is_empty());
        let msgs = dec.push(&frame[3..]);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].msg_type(), Some(MessageType::Diagnostics));
        let parsed = parse_diagnostics(&msgs[0]).unwrap();
        assert_eq!(parsed.local_path, path);
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.items[0].line, 42);
        assert!(parsed.items[0].is_error);

        // Verify negative-length UTF-16LE string decoding
        let utf16: Vec<u16> = "中文\0".encode_utf16().collect();
        let mut raw = Vec::new();
        raw.extend_from_slice(&(-(utf16.len() as i32)).to_le_bytes());
        for u in utf16 {
            raw.extend_from_slice(&u.to_le_bytes());
        }
        let msg = RawMessage {
            msg_type_raw: MessageType::DebugDatabase as u8,
            payload: raw,
        };
        assert_eq!(msg.reader().read_string().as_deref(), Some("中文"));
    }

    #[test]
    fn frame_decoder_rejects_oversized_4gib_header_without_allocating() {
        let mut dec = FrameDecoder::default();
        // 0xFFFF_FFFF (~4 GiB) length prefix followed by garbage.
        let mut header = u32::MAX.to_le_bytes().to_vec();
        header.push(MessageType::DebugDatabase as u8);
        header.extend_from_slice(&[0xAB; 64]);
        assert!(dec.push(&header).is_empty());
        assert!(
            dec.pending.is_empty(),
            "buffer must be cleared on rejection"
        );
        assert!(dec.reject_remaining > 0);
        // Feeding the rest of the rejected frame (more garbage) still yields nothing and
        // never grows the buffer.
        for _ in 0..8 {
            assert!(dec.push(&[0xCD; 1024]).is_empty());
            assert!(dec.pending.len() <= 8);
        }
        // Slightly over the limit (MAX_FRAME_SIZE + 1) is rejected too.
        let mut dec = FrameDecoder::default();
        let mut header = ((MAX_FRAME_SIZE + 1) as u32).to_le_bytes().to_vec();
        header.push(MessageType::CallStack as u8);
        assert!(dec.push(&header).is_empty());
        assert!(dec.pending.is_empty());
    }

    #[test]
    fn frame_decoder_handles_split_frames() {
        let mut dec = FrameDecoder::default();
        let frame = PacketBuilder::new(MessageType::PingAlive).finish_server_frame();
        let mut first = dec.push(&frame[..2]);
        first.extend(dec.push(&frame[2..]));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].msg_type(), Some(MessageType::PingAlive));
    }

    #[test]
    fn read_string_rejects_huge_lengths() {
        for len in [MAX_STRING_BYTES as i32 + 1, i32::MAX, -i32::MAX, i32::MIN] {
            let mut payload = len.to_le_bytes().to_vec();
            payload.extend_from_slice(&[b'A'; 32]);
            let msg = RawMessage {
                msg_type_raw: MessageType::DebugDatabase as u8,
                payload,
            };
            assert!(
                msg.reader().read_string().is_none(),
                "length {len} must be rejected"
            );
        }
        // A length that fits the limit but exceeds the payload is rejected as well.
        let mut payload = 1024i32.to_le_bytes().to_vec();
        payload.extend_from_slice(b"abc");
        let msg = RawMessage {
            msg_type_raw: MessageType::Diagnostics as u8,
            payload,
        };
        assert!(msg.reader().read_string().is_none());
    }

    #[test]
    fn record_parsers_reject_absurd_counts_without_oom() {
        // Diagnostics: huge count with an empty body.
        let mut payload = 2i32.to_le_bytes().to_vec();
        payload.extend_from_slice(b"/Script/A.as\0");
        payload.extend_from_slice(&i32::MAX.to_le_bytes());
        let msg = RawMessage {
            msg_type_raw: MessageType::Diagnostics as u8,
            payload,
        };
        assert!(parse_diagnostics(&msg).is_none());

        // Count over MAX_RECORDS even when the body could hold that many (padding).
        let mut payload = 2i32.to_le_bytes().to_vec();
        payload.extend_from_slice(b"/Script/A.as\0");
        payload.extend_from_slice(&((MAX_RECORDS as i32) + 1).to_le_bytes());
        payload.resize(payload.len() + 64, 0);
        let msg = RawMessage {
            msg_type_raw: MessageType::Diagnostics as u8,
            payload,
        };
        assert!(parse_diagnostics(&msg).is_none());

        // CallStack: huge count.
        let mut payload = i32::MAX.to_le_bytes().to_vec();
        let msg = RawMessage {
            msg_type_raw: MessageType::CallStack as u8,
            payload: payload.clone(),
        };
        assert!(parse_callstack(&msg).is_none());
        payload = (-1i32).to_le_bytes().to_vec();
        let msg = RawMessage {
            msg_type_raw: MessageType::CallStack as u8,
            payload: payload.clone(),
        };
        assert!(parse_callstack(&msg).is_none());

        // Variables: huge count.
        let mut payload = i32::MAX.to_le_bytes().to_vec();
        let msg = RawMessage {
            msg_type_raw: MessageType::Variables as u8,
            payload: payload.clone(),
        };
        assert!(parse_variables(&msg, 2).is_none());
        payload = i32::MIN.to_le_bytes().to_vec();
        let msg = RawMessage {
            msg_type_raw: MessageType::Variables as u8,
            payload: payload.clone(),
        };
        assert!(parse_variables(&msg, 2).is_none());
    }

    #[test]
    fn record_parser_accepts_valid_counts() {
        let mut payload = i32::to_le_bytes(1).to_vec();
        for s in ["UHero::Shoot", "/Script/Hero.as", "Hero"] {
            payload.extend_from_slice(&((s.len() + 1) as i32).to_le_bytes());
            payload.extend_from_slice(s.as_bytes());
            payload.push(0);
        }
        payload.extend_from_slice(&10i32.to_le_bytes());
        let msg = RawMessage {
            msg_type_raw: MessageType::CallStack as u8,
            payload,
        };
        let frames = parse_callstack(&msg).expect("valid call stack");
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].source_path, "/Script/Hero.as");
    }
}
