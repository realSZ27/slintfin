//! The user's settings. The page for them is in `src/pages/settings.rs`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Start the next episode when one ends.
    pub autoplay: bool,
    pub credits: Credits,
    pub remember_tracks: RememberTracks,
    /// In bits per second. `None` plays the original file.
    pub max_bitrate: Option<i32>,
    /// How much video mpv downloads ahead, in MiB.
    pub buffer: i32,
}

/// What the player offers during the credits.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Credits {
    /// The next episode, and also to skip the credits if something follows.
    Both,
    NextEpisode,
    /// Like Jellyfin: only to skip the credits if something follows.
    Skip,
}

/// Which episodes share the audio and subtitles that were picked for one.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RememberTracks {
    Show,
    Season,
    Off,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            autoplay: true,
            credits: Credits::Both,
            remember_tracks: RememberTracks::Show,
            max_bitrate: None,
            buffer: 64,
        }
    }
}

/// The choices for `max_bitrate`. There are no resolutions in the names, because
/// the server decides about those.
pub const QUALITIES: [(Option<i32>, &str); 6] = [
    (None, "Original"),
    (Some(20_000_000), "20 Mbit/s"),
    (Some(10_000_000), "10 Mbit/s"),
    (Some(5_000_000), "5 Mbit/s"),
    (Some(2_500_000), "2.5 Mbit/s"),
    (Some(700_000), "0.7 Mbit/s"),
];
