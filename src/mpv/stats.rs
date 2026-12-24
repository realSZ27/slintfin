//! Numbers about the playback, for the curious.

use libmpv2::Mpv;

use crate::units;

/// A title, and labels with values.
pub type Block = (&'static str, Vec<(&'static str, String)>);

/// Leaves out what isn't known (yet).
pub fn stats(mpv: &Mpv) -> Vec<Block> {
    let text = |name: &str| mpv.get_property::<String>(name).ok();
    let number = |name: &str| mpv.get_property::<f64>(name).ok();
    let bitrate = |name| number(name).filter(|bits| *bits > 0.0).map(units::bitrate);
    let codec = |name| text(name).map(|name| units::codec(&name));

    let size = |width, height| {
        let (width, height) = (number(width)?, number(height)?);
        (width > 0.0).then(|| format!("{width}×{height}"))
    };
    let color = [
        text("video-params/pixelformat"),
        text("video-params/primaries"),
        text("video-params/gamma"),
    ];
    let color: Vec<_> = color.into_iter().flatten().collect();
    let decoder = text("hwdec-current").map(|name| match name.as_str() {
        "no" | "" => "Software".to_string(),
        name => format!("Hardware ({name})"),
    });
    let dropped = number("frame-drop-count").zip(number("decoder-frame-drop-count"));
    let video = vec![
        ("Codec", codec("current-tracks/video/codec")),
        ("Resolution", size("video-params/w", "video-params/h")),
        ("Shown at", size("osd-width", "osd-height")),
        (
            "Frame rate",
            number("container-fps").map(|fps| format!("{fps:.3} fps")),
        ),
        ("Bitrate", bitrate("video-bitrate")),
        ("Format", (!color.is_empty()).then(|| color.join(", "))),
        ("Decoder", decoder),
        (
            "Dropped frames",
            dropped.map(|(output, decoder)| (output + decoder).to_string()),
        ),
    ];

    let sample_rate = number("audio-params/samplerate");
    let audio = vec![
        ("Codec", codec("current-tracks/audio/codec")),
        ("Channels", text("audio-params/hr-channels")),
        ("Sample rate", sample_rate.map(|rate| format!("{rate} Hz"))),
        ("Bitrate", bitrate("audio-bitrate")),
        (
            "Out of sync",
            number("avsync").map(|seconds| format!("{:.0} ms", seconds * 1000.0 + 0.0)),
        ),
    ];

    let cache = text("demuxer-cache-state").unwrap_or_default();
    let cache: serde_json::Value = serde_json::from_str(&cache).unwrap_or_default();
    let megabytes = |bytes: f64| format!("{:.1} MB", bytes / 1e6);
    let buffer = vec![
        ("Container", text("file-format")),
        (
            "Ahead",
            number("demuxer-cache-duration").map(|seconds| format!("{seconds:.0} s")),
        ),
        ("Memory", cache["total-bytes"].as_f64().map(megabytes)),
        (
            "Download",
            number("cache-speed").map(|bytes| units::bitrate(bytes * 8.0)),
        ),
    ];

    [("Video", video), ("Audio", audio), ("Buffer", buffer)]
        .into_iter()
        .map(|(title, facts)| {
            let facts = facts.into_iter();
            let facts = facts.filter_map(|(label, value)| Some((label, value?)));
            (title, facts.collect())
        })
        .collect()
}
