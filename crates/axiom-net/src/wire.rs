//! `AXNP` v1 CRC32C-framed binary wire protocol.
//!
//! Frame layout:
//! `magic[4]="AXNP" | version: u8 | stream_id: u32 LE | op: u8 | payload_len: u32 LE | payload | crc32c: u32 LE`.

use std::io::{Read, Write};

use axiom_codec::{
    ByteReader, ByteWriter, SymbolTable, crc32c, decode_assertion_block, decode_symbol_table_block,
    encode_assertion_block, encode_symbol_table_block,
};
use axiom_core::{Assertion, FrameId};

use crate::error::NetError;

pub const WIRE_MAGIC: [u8; 4] = *b"AXNP";
pub const WIRE_VERSION: u8 = 1;
pub const MAX_WIRE_PAYLOAD_LEN: usize = 16 * 1024 * 1024;
const HEADER_LEN: usize = 4 + 1 + 4 + 1 + 4; // 14 bytes

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WireOp {
    Ping = 1,
    Pong = 2,
    Ok = 3,
    Err = 4,
    AppendBatch = 10,
    QueryAql = 11,
    ForkFrame = 12,
    DiffFrames = 13,
    SubscribeView = 14,
    ViewDeltaPush = 15,
    Profile = 16,
    PollViewDelta = 17,
}

impl WireOp {
    pub fn from_u8(tag: u8) -> Result<Self, NetError> {
        match tag {
            1 => Ok(Self::Ping),
            2 => Ok(Self::Pong),
            3 => Ok(Self::Ok),
            4 => Ok(Self::Err),
            10 => Ok(Self::AppendBatch),
            11 => Ok(Self::QueryAql),
            12 => Ok(Self::ForkFrame),
            13 => Ok(Self::DiffFrames),
            14 => Ok(Self::SubscribeView),
            15 => Ok(Self::ViewDeltaPush),
            16 => Ok(Self::Profile),
            17 => Ok(Self::PollViewDelta),
            other => Err(NetError::Protocol(format!("unknown wire op {other}"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireFrame {
    pub stream_id: u32,
    pub op: WireOp,
    pub payload: Vec<u8>,
}

/// Summary metrics returned by `WireOp::Profile`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerProfile {
    pub hot_active_assertions: u64,
    pub cold_historical_assertions: u64,
    pub total_assertions: u64,
    pub live_frames: u64,
    pub pinned_frames: u64,
    pub vector_count: u64,
    pub segment_count: u64,
    pub active_subscriptions: u64,
}

impl ServerProfile {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::with_capacity(64);
        w.write_u64_le(self.hot_active_assertions);
        w.write_u64_le(self.cold_historical_assertions);
        w.write_u64_le(self.total_assertions);
        w.write_u64_le(self.live_frames);
        w.write_u64_le(self.pinned_frames);
        w.write_u64_le(self.vector_count);
        w.write_u64_le(self.segment_count);
        w.write_u64_le(self.active_subscriptions);
        w.into_bytes()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut r = ByteReader::new(bytes);
        let out = Self {
            hot_active_assertions: r.read_u64_le()?,
            cold_historical_assertions: r.read_u64_le()?,
            total_assertions: r.read_u64_le()?,
            live_frames: r.read_u64_le()?,
            pinned_frames: r.read_u64_le()?,
            vector_count: r.read_u64_le()?,
            segment_count: r.read_u64_le()?,
            active_subscriptions: r.read_u64_le()?,
        };
        r.finish_exact()?;
        Ok(out)
    }
}

/// Serializes and writes a CRC32C-protected [`WireFrame`] to `writer`.
pub fn write_wire_frame<W: Write>(writer: &mut W, frame: &WireFrame) -> Result<(), NetError> {
    if frame.payload.len() > MAX_WIRE_PAYLOAD_LEN {
        return Err(NetError::Protocol(format!(
            "wire payload exceeds {MAX_WIRE_PAYLOAD_LEN} bytes"
        )));
    }
    let mut header = [0u8; HEADER_LEN];
    header[0..4].copy_from_slice(&WIRE_MAGIC);
    header[4] = WIRE_VERSION;
    header[5..9].copy_from_slice(&frame.stream_id.to_le_bytes());
    header[9] = frame.op as u8;
    header[10..14].copy_from_slice(&(frame.payload.len() as u32).to_le_bytes());

    let mut crc_buf = Vec::with_capacity(HEADER_LEN + frame.payload.len());
    crc_buf.extend_from_slice(&header);
    crc_buf.extend_from_slice(&frame.payload);
    let crc = crc32c(&crc_buf);

    writer.write_all(&crc_buf)?;
    writer.write_all(&crc.to_le_bytes())?;
    writer.flush()?;
    Ok(())
}

/// Reads and CRC32C-verifies one [`WireFrame`] from `reader`.
pub fn read_wire_frame<R: Read>(reader: &mut R) -> Result<WireFrame, NetError> {
    let mut header = [0u8; HEADER_LEN];
    reader.read_exact(&mut header)?;
    if header[0..4] != WIRE_MAGIC {
        return Err(NetError::Protocol("invalid AXNP wire magic".to_owned()));
    }
    if header[4] != WIRE_VERSION {
        return Err(NetError::Protocol(format!(
            "unsupported AXNP version {}",
            header[4]
        )));
    }
    let stream_id = u32::from_le_bytes(header[5..9].try_into().expect("4 bytes"));
    let op = WireOp::from_u8(header[9])?;
    let payload_len = u32::from_le_bytes(header[10..14].try_into().expect("4 bytes")) as usize;
    if payload_len > MAX_WIRE_PAYLOAD_LEN {
        return Err(NetError::Protocol(format!(
            "incoming payload {payload_len} exceeds max {MAX_WIRE_PAYLOAD_LEN}"
        )));
    }

    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut payload)?;
    }
    let mut crc_bytes = [0u8; 4];
    reader.read_exact(&mut crc_bytes)?;
    let stored_crc = u32::from_le_bytes(crc_bytes);

    let mut crc_buf = Vec::with_capacity(HEADER_LEN + payload_len);
    crc_buf.extend_from_slice(&header);
    crc_buf.extend_from_slice(&payload);
    let computed = crc32c(&crc_buf);
    if stored_crc != computed {
        return Err(NetError::Protocol(format!(
            "wire CRC32C mismatch: expected {computed:#010x}, found {stored_crc:#010x}"
        )));
    }

    Ok(WireFrame {
        stream_id,
        op,
        payload,
    })
}

pub fn encode_append_batch_payload(
    frame_id: FrameId,
    assertions: &[Assertion],
) -> Result<Vec<u8>, NetError> {
    let mut symbols = SymbolTable::new();
    let ablock = encode_assertion_block(assertions, &mut symbols)?;
    let sblock = encode_symbol_table_block(&symbols)?;
    let mut w = ByteWriter::with_capacity(16 + sblock.len() + ablock.len());
    w.write_identity(frame_id.as_identity());
    w.write_bytes(&sblock);
    w.write_bytes(&ablock);
    Ok(w.into_bytes())
}

pub fn decode_append_batch_payload(bytes: &[u8]) -> Result<(FrameId, Vec<Assertion>), NetError> {
    let mut r = ByteReader::new(bytes);
    let frame_id = FrameId::from_identity(r.read_identity()?);
    let rest = r.remaining_slice();
    let (symbols, s_len) = decode_symbol_table_block(rest)?;
    let (assertions, a_len) = decode_assertion_block(&rest[s_len..], &symbols)?;
    if s_len + a_len != rest.len() {
        return Err(NetError::Protocol(
            "trailing bytes in AppendBatch".to_owned(),
        ));
    }
    Ok((frame_id, assertions))
}

pub fn encode_frame_pair(a: FrameId, b: FrameId) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(32);
    w.write_identity(a.as_identity());
    w.write_identity(b.as_identity());
    w.into_bytes()
}

pub fn decode_frame_pair(bytes: &[u8]) -> Result<(FrameId, FrameId), NetError> {
    let mut r = ByteReader::new(bytes);
    let a = FrameId::from_identity(r.read_identity()?);
    let b = FrameId::from_identity(r.read_identity()?);
    r.finish_exact()?;
    Ok((a, b))
}

pub fn encode_view_delta(inserted: u64, deleted: u64, delta_assertions: u64) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(24);
    w.write_u64_le(inserted);
    w.write_u64_le(deleted);
    w.write_u64_le(delta_assertions);
    w.into_bytes()
}

pub fn decode_view_delta(bytes: &[u8]) -> Result<(u64, u64, u64), NetError> {
    let mut r = ByteReader::new(bytes);
    let ins = r.read_u64_le()?;
    let del = r.read_u64_le()?;
    let delta = r.read_u64_le()?;
    r.finish_exact()?;
    Ok((ins, del, delta))
}
