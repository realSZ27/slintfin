//! The app's Jellyfin layer: a small, typed API on top of the generated
//! `jellyfin-api` bindings. UI code should only need this module.
//!
//! * [`auth`]: find a server, log in (password or Quick Connect), log out
//! * [`library`]: libraries, their contents, and the home screen rows
//! * [`media`]: everything one movie/series/season/episode page needs
//! * [`details`]: the metadata and media streams on such a page
//! * [`playback`]: stream URLs for mpv, and progress reporting
//! * [`preview`]: seek bar thumbnails, and segments such as the intro
//! * [`images`]: poster/backdrop URLs and downloads
//!
//! ```ignore
//! let server = Server::connect("jellyfin.example.com", Device::new()).await?;
//! let client = server.login("me", "hunter2").await?;
//! // `client.session()` is serializable: store it, then `Client::from_session`.
//!
//! let libraries = client.libraries().await?;
//! let shows = client.items(&libraries[0], &ItemQuery::default()).await?;
//! let page = client.media_page(shows.items[0].id, None).await?;
//!
//! let playback = client.playback(episode_id, None, None).await?;
//! mpv::play(mpv, &playback.play_request(playback.resume_position()))?;
//! playback.report_started(position).await?;
//! ```
//!
//! The methods are async and must run on a tokio runtime, which Slint's event
//! loop is not. Spawn them on a `tokio::runtime::Runtime` and send results back
//! with `Weak::upgrade_in_event_loop`, like the mpv event thread does.
//! [`Client`] is cheap to clone into tasks.

pub mod auth;
mod client;
pub mod details;
mod error;
pub mod images;
pub mod library;
pub mod media;
mod models;
pub mod playback;
pub mod preview;

#[cfg(test)]
mod tests;

pub(crate) use auth::candidate_urls;
pub use auth::{QuickConnect, Server};
pub use client::{Client, Device, Session};
pub use details::{Details, Link, MediaSource, Stream, StreamKind};
pub(crate) use error::cause;
pub use error::{Error, Result};
pub use images::ImageRef;
pub use library::{ItemQuery, Letter, Page};
pub use media::{Children, MediaPage, Person};
pub use models::{Item, User, UserData};
pub use playback::{Playback, Tracks};
pub use preview::{Segment, SegmentKind, Thumbnail, Trickplay};

// Plain enums from the bindings, re-exported so callers don't need the crate.
pub use jellyfin_api::models::{
    BaseItemKind as ItemKind, CollectionType, ImageType, ItemSortBy, PlayMethod,
};
