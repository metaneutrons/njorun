//! Host qualification of the exact firmware asset-store implementation.
#[allow(clippy::redundant_pub_crate)] // Preserve the board modules’ parent-only API.
#[path = "../../../experiments/p4-build/src/sound_store.rs"]
#[allow(dead_code)] // The periodic cleanup hook is driven by the board management loop.
mod sound_store;
