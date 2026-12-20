//! Synchronous `AxiomClient` speaking `AXNP` v1 over TCP.

use std::net::{SocketAddr, TcpStream};

use axiom_core::{Assertion, FrameId};

use crate::error::NetError;
use crate::wire::{
    MERKLE_BUCKETS, ServerProfile, WireFrame, WireOp, decode_assertion_list, decode_merkle_digest,
    decode_view_delta, encode_append_batch_payload, encode_bucket_fetch_req, encode_frame_pair,
    read_wire_frame, write_wire_frame,
};

pub struct AxiomClient {
    stream: TcpStream,
    next_stream_id: u32,
}

impl AxiomClient {
    pub fn connect(addr: SocketAddr) -> Result<Self, NetError> {
        let stream = TcpStream::connect(addr)?;
        let _ = stream.set_nodelay(true);
        let timeout = Some(std::time::Duration::from_secs(30));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        Ok(Self {
            stream,
            next_stream_id: 1,
        })
    }

    fn call(
        &mut self,
        stream_id: u32,
        op: WireOp,
        payload: Vec<u8>,
    ) -> Result<WireFrame, NetError> {
        write_wire_frame(
            &mut self.stream,
            &WireFrame {
                stream_id,
                op,
                payload,
            },
        )?;
        let resp = read_wire_frame(&mut self.stream)?;
        if resp.stream_id != stream_id {
            return Err(NetError::Protocol(format!(
                "response stream_id mismatch: expected {stream_id}, got {}",
                resp.stream_id
            )));
        }
        if resp.op == WireOp::Err {
            let msg = String::from_utf8_lossy(&resp.payload).into_owned();
            return Err(NetError::Remote(msg));
        }
        Ok(resp)
    }

    fn alloc_stream_id(&mut self) -> u32 {
        let id = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(1).max(1);
        id
    }

    pub fn ping(&mut self) -> Result<(), NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::Ping, Vec::new())?;
        if resp.op != WireOp::Pong {
            return Err(NetError::Protocol(format!(
                "expected Pong, got {:?}",
                resp.op
            )));
        }
        Ok(())
    }

    pub fn append_batch(&mut self, fid: FrameId, assertions: &[Assertion]) -> Result<(), NetError> {
        let sid = self.alloc_stream_id();
        let payload = encode_append_batch_payload(fid, assertions)?;
        let resp = self.call(sid, WireOp::AppendBatch, payload)?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        Ok(())
    }

    pub fn fork(&mut self, base: FrameId, new_fid: FrameId) -> Result<(), NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::ForkFrame, encode_frame_pair(base, new_fid))?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        Ok(())
    }

    pub fn diff(&mut self, left: FrameId, right: FrameId) -> Result<String, NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::DiffFrames, encode_frame_pair(left, right))?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        Ok(String::from_utf8_lossy(&resp.payload).into_owned())
    }

    pub fn query_aql(&mut self, aql: &str) -> Result<String, NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::QueryAql, aql.as_bytes().to_vec())?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        Ok(String::from_utf8_lossy(&resp.payload).into_owned())
    }

    pub fn subscribe_view(&mut self, view_stream_id: u32, aql: &str) -> Result<usize, NetError> {
        let resp = self.call(
            view_stream_id,
            WireOp::SubscribeView,
            aql.as_bytes().to_vec(),
        )?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        if resp.payload.len() != 8 {
            return Err(NetError::Protocol(
                "invalid SubscribeView response".to_owned(),
            ));
        }
        let rows = u64::from_le_bytes(resp.payload.try_into().expect("8 bytes"));
        Ok(rows as usize)
    }

    /// Returns `(inserted_rows, deleted_rows, delta_assertions_processed)`.
    pub fn poll_view_delta(&mut self, view_stream_id: u32) -> Result<(u64, u64, u64), NetError> {
        let resp = self.call(view_stream_id, WireOp::PollViewDelta, Vec::new())?;
        if resp.op != WireOp::ViewDeltaPush {
            return Err(NetError::Protocol(format!(
                "expected ViewDeltaPush, got {:?}",
                resp.op
            )));
        }
        decode_view_delta(&resp.payload)
    }

    pub fn profile(&mut self) -> Result<ServerProfile, NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::Profile, Vec::new())?;
        if resp.op != WireOp::Ok {
            return Err(NetError::Protocol(format!(
                "expected Ok, got {:?}",
                resp.op
            )));
        }
        ServerProfile::decode(&resp.payload)
    }

    pub fn get_merkle_digest(
        &mut self,
        frame: FrameId,
    ) -> Result<([u128; MERKLE_BUCKETS], u64), NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(sid, WireOp::GetMerkleDigest, frame.to_le_bytes().to_vec())?;
        if resp.op != WireOp::MerkleDigestResp {
            return Err(NetError::Protocol(format!(
                "expected MerkleDigestResp, got {:?}",
                resp.op
            )));
        }
        decode_merkle_digest(&resp.payload)
    }

    pub fn fetch_bucket_assertions(
        &mut self,
        frame: FrameId,
        bucket_mask: u32,
    ) -> Result<Vec<Assertion>, NetError> {
        let sid = self.alloc_stream_id();
        let resp = self.call(
            sid,
            WireOp::FetchBucketAssertions,
            encode_bucket_fetch_req(frame, bucket_mask),
        )?;
        if resp.op != WireOp::BucketAssertionsResp {
            return Err(NetError::Protocol(format!(
                "expected BucketAssertionsResp, got {:?}",
                resp.op
            )));
        }
        decode_assertion_list(&resp.payload)
    }
}
