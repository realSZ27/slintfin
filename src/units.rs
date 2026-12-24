//! Numbers and names about videos, the way they are shown to the user.

/// "1.5 Mbps", but "720 kbps"
pub fn bitrate(bits: f64) -> String {
    // What would round to 1000 kbps is 1 Mbps already.
    if bits < 999_500.0 {
        return format!("{:.0} kbps", bits / 1e3);
    }
    let megabits = format!("{:.1}", bits / 1e6);
    format!("{} Mbps", megabits.trim_end_matches(".0"))
}

/// From the name that Jellyfin and mpv (both through FFmpeg) give to it.
pub fn codec(name: &str) -> String {
    match name {
        "mpeg1video" => "MPEG-1".to_string(),
        "mpeg2video" => "MPEG-2".to_string(),
        // The rest is how the samples are stored, for example "pcm_s16le".
        name if name.starts_with("pcm_") => "PCM".to_string(),
        name => name.to_uppercase(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(bitrate(4_173_408.0), "4.2 Mbps");
        assert_eq!(bitrate(120_000_000.0), "120 Mbps");
        assert_eq!(bitrate(999_900.0), "1 Mbps");
        assert_eq!(bitrate(720_000.0), "720 kbps");
        assert_eq!(codec("av1"), "AV1");
        assert_eq!(codec("pcm_s16le"), "PCM");
    }
}
