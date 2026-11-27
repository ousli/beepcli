//! Async client for the [Beeper Desktop API](https://developers.beeper.com/desktop-api).

pub mod client;
pub mod error;
pub mod models;

pub use client::{Client, DEFAULT_BASE_URL};
pub use error::{Error, Result};
