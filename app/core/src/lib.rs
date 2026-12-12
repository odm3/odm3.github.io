//! Event results publisher: reads RECF Competition Control (C2) as a Display device and publishes the
//! event to the results site (results.blackmathnerd.app / announcer.blackmathnerd.app).

pub mod c2;
pub mod cloud;
pub mod engine;
pub mod http;
pub mod payload;
pub mod update;

pub use engine::{start, Config, Shared, Status};
