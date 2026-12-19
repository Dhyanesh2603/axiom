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
    MAX_WIRE_PAYLOAD_LEN, ServerProfile, WIRE_MAGIC, WIRE_VERSION, WireFrame, WireOp,
    read_wire_frame, write_wire_frame,
};
