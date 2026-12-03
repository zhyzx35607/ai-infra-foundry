//! A bounded RESP3 codec and cancellation-safe pipelined TCP client.

pub mod client;
pub mod codec;

pub use client::{Client, ClientConfig, ClientError, ClientStats, PushReceiver};
pub use codec::{DecodeError, DecodeLimits, RespDecoder, RespValue};
