//! Seeded, in-process sync simulations. Run inside a paused current-thread
//! Tokio runtime. The rooms and the clients exchange production wire frames.
pub mod clock;
pub mod edge;
pub mod network;
pub mod rng;
pub mod world;
