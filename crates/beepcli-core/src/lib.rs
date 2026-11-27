//! Async client for the [Beeper Desktop API](https://developers.beeper.com/desktop-api).

pub mod client;
pub mod error;
pub mod live;
pub mod models;
pub mod oauth;

pub use client::{
    ChatSearch, Client, Cursor, DEFAULT_BASE_URL, Direction, MessageSearch, Query, paginate, paginate_where,
};
pub use error::{Error, Result};
pub use live::{Change, Event, Feed, FeedItem, FeedOptions, LiveConnection, Status, Subscription, Transport};
