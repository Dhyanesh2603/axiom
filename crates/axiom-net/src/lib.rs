//! Zero-dependency `AXNP` v1 binary wire protocol, TCP server/client, and live
//! differential view subscriptions for **Axiom**.

#![forbid(unsafe_code)]

pub mod client;
pub mod error;
pub mod server;
pub mod wire;

pub use client::AxiomClient;
pub use error::NetError;
pub use server::AxiomServer;
pub use wire::{
    MAX_WIRE_PAYLOAD_LEN, MERKLE_BUCKETS, ServerProfile, WIRE_MAGIC, WIRE_VERSION, WireFrame,
    WireOp, compute_32bucket_digest, decode_assertion_list, decode_bucket_fetch_req,
    decode_merkle_digest, encode_assertion_list, encode_bucket_fetch_req, encode_merkle_digest,
    merkle_bucket_of, merkle_mix_u128, read_wire_frame, write_wire_frame,
};
