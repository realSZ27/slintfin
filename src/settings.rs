//! The user's settings. The page for them is in `src/pages/settings.rs`.

use std::ffi::CStr;

use log::LevelFilter;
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
    pub renderer: Renderer,
    /// What to do when a newer release is available.
    pub update_mode: UpdateMode,
    /// Of the Seerr server, or empty.
    pub seerr_address: String,
    /// What goes into the log file.
    pub log_level: LevelFilter,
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

/// The part of mpv that draws the video.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Renderer {
    Gpu,
    /// Newer, and meant to replace the other one.
    GpuNext,
}

/// How the app handles newer releases.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateMode {
    Auto,
    Notify,
    Disabled,
}

impl Renderer {
    /// What mpv calls it.
    pub fn name(self) -> &'static CStr {
        match self {
            Renderer::Gpu => c"gpu",
            Renderer::GpuNext => c"gpu-next",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            autoplay: true,
            credits: Credits::Both,
            remember_tracks: RememberTracks::Show,
            max_bitrate: None,
            buffer: 64,
            renderer: Renderer::Gpu,
            update_mode: UpdateMode::default(),
            seerr_address: String::new(),
            log_level: LevelFilter::Info,
        }
    }
}

impl Default for UpdateMode {
    fn default() -> Self {
        #[cfg(all(feature = "auto-update", windows))]
        {
            Self::Auto
        }
        #[cfg(all(feature = "auto-update", not(windows)))]
        {
            Self::Notify
        }
        #[cfg(not(feature = "auto-update"))]
        {
            Self::Disabled
        }
    }
}

/// The choices for `max_bitrate`, the same as in Jellyfin's web client. Without
/// its resolutions, because the server decides about those.
pub const QUALITIES: [i32; 14] = [
    120_000_000,
    80_000_000,
    60_000_000,
    40_000_000,
    20_000_000,
    15_000_000,
    10_000_000,
    8_000_000,
    6_000_000,
    4_000_000,
    3_000_000,
    1_500_000,
    720_000,
    420_000,
];

/// The choices that the web client gives for a video with this bitrate: what is
/// below it, and one above.
pub fn qualities_for(bitrate: Option<i32>, codec: Option<&str>) -> &'static [i32] {
    let Some(bitrate) = bitrate.filter(|bitrate| *bitrate > 0) else {
        return &QUALITIES;
    };
    let mut bitrate = f64::from(bitrate);
    // The server converts to H.264, which needs more than these for the same picture.
    if matches!(codec, Some("hevc" | "av1" | "vp9")) && bitrate <= 20e6 {
        bitrate *= 1.5;
    }
    let above = QUALITIES.partition_point(|quality| f64::from(*quality) > bitrate);
    &QUALITIES[above.saturating_sub(1)..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_mode_defaults_for_the_platform() {
        #[cfg(all(feature = "auto-update", windows))]
        assert_eq!(UpdateMode::default(), UpdateMode::Auto);
        #[cfg(all(feature = "auto-update", not(windows)))]
        assert_eq!(UpdateMode::default(), UpdateMode::Notify);
        #[cfg(not(feature = "auto-update"))]
        assert_eq!(UpdateMode::default(), UpdateMode::Disabled);
    }

    #[test]
    fn qualities() {
        let small = [1_500_000, 720_000, 420_000];
        assert_eq!(qualities_for(Some(900_000), Some("av1")), small);
        assert_eq!(qualities_for(Some(900_000), Some("h264")), small);
        assert_eq!(qualities_for(Some(1_400_000), Some("h264")), small);
        // Above 1.5 Mbps with the bonus
        assert_eq!(qualities_for(Some(1_400_000), Some("av1"))[0], 3_000_000);
        assert_eq!(qualities_for(Some(25_000_000), Some("hevc"))[0], 40_000_000);
        assert_eq!(qualities_for(Some(300_000), None), [420_000]);
        assert_eq!(qualities_for(Some(200_000_000), None), QUALITIES);
        assert_eq!(qualities_for(None, None), QUALITIES);
    }
}
