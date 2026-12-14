//! Cross-platform async channel primitives for native and WASM targets.

#[cfg(not(all(target_family = "wasm", not(target_vendor = "browseros"))))]
pub use smol::channel::{Receiver, Sender, unbounded};

#[cfg(all(target_family = "wasm", not(target_vendor = "browseros")))]
pub use async_channel::{Receiver, Sender, unbounded};
