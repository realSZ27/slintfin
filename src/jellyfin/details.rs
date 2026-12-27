//! What a media page shows besides the [`Item`](super::Item) itself.

use chrono::NaiveDate;
use jellyfin_api::models as dto;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Details {
    pub original_title: Option<String>,
    pub tagline: Option<String>,
    pub premiere: Option<NaiveDate>,
    /// Series: when the last episode aired.
    pub end: Option<NaiveDate>,
    /// Series: whether more episodes are expected.
    pub continuing: bool,
    /// 0 to 100.
    pub critic_rating: Option<f32>,
    pub directors: Vec<String>,
    pub writers: Vec<String>,
    pub studios: Vec<String>,
    /// Pages on IMDb, TMDB and so on.
    pub links: Vec<Link>,
    /// The files of a video, usually one.
    pub sources: Vec<MediaSource>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub name: String,
    pub url: String,
}

/// One version of a video.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaSource {
    pub id: Option<String>,
    pub name: String,
    pub container: Option<String>,
    /// In bytes.
    pub size: Option<i64>,
    /// In bits per second.
    pub bitrate: Option<i32>,
    pub streams: Vec<Stream>,
    /// Indexes of the streams that match the user's language settings.
    pub default_audio: Option<i32>,
    pub default_subtitle: Option<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StreamKind {
    Video,
    Audio,
    Subtitle,
}

/// A video, audio or subtitle stream.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub index: i32,
    pub kind: StreamKind,
    /// A summary by the server, such as "1080p H264 SDR".
    pub title: String,
    /// What the file itself calls it, often nothing.
    pub name: Option<String>,
    pub language: Option<String>,
    pub codec: Option<String>,
    pub profile: Option<String>,
    /// In bits per second.
    pub bitrate: Option<i32>,
    /// In its own file next to the video.
    pub external: bool,
    pub default: bool,
    pub forced: bool,
    pub hearing_impaired: bool,

    pub size: Option<(i32, i32)>,
    pub frame_rate: Option<f32>,
    pub bit_depth: Option<i32>,
    /// "SDR", "HDR10", ...
    pub range: Option<String>,

    /// "stereo", "5.1", ...
    pub layout: Option<String>,
    pub sample_rate: Option<i32>,
}

fn text(value: Option<Option<String>>) -> Option<String> {
    value.flatten().filter(|text| !text.trim().is_empty())
}

impl Details {
    /// Takes these fields out of `item`, except for the people.
    pub(super) fn take_from(item: &mut dto::BaseItemDto) -> Self {
        let people = |kind| {
            let people = item.people.iter().flatten().flatten();
            people
                .filter(|person| person.r#type == Some(kind))
                .filter_map(|person| text(person.name.clone()))
                .collect()
        };
        Details {
            directors: people(dto::PersonKind::Director),
            writers: people(dto::PersonKind::Writer),
            original_title: text(item.original_title.take()),
            tagline: (item.taglines.take().flatten())
                .and_then(|taglines| taglines.into_iter().find(|line| !line.is_empty())),
            premiere: item.premiere_date.flatten().map(|date| date.date_naive()),
            end: item.end_date.flatten().map(|date| date.date_naive()),
            continuing: item.status.take().flatten().as_deref() == Some("Continuing"),
            critic_rating: item.critic_rating.flatten(),
            studios: (item.studios.take().flatten().into_iter().flatten())
                .filter_map(|studio| text(studio.name))
                .collect(),
            links: (item.external_urls.take().flatten().into_iter().flatten())
                .filter_map(|link| {
                    Some(Link {
                        name: text(link.name)?,
                        // These are handed to the system to open.
                        url: text(link.url).filter(|url| {
                            url.starts_with("https://") || url.starts_with("http://")
                        })?,
                    })
                })
                .collect(),
            sources: (item.media_sources.take().flatten().into_iter().flatten())
                .map(MediaSource::from_dto)
                .collect(),
        }
    }
}

impl MediaSource {
    pub(super) fn from_dto(source: dto::MediaSourceInfo) -> Self {
        let streams = source.media_streams.flatten().unwrap_or_default();
        MediaSource {
            id: source.id.flatten(),
            name: text(source.name).unwrap_or_default(),
            container: text(source.container),
            size: source.size.flatten(),
            bitrate: source.bitrate.flatten(),
            streams: streams.into_iter().filter_map(Stream::from_dto).collect(),
            default_audio: source.default_audio_stream_index.flatten(),
            default_subtitle: source.default_subtitle_stream_index.flatten(),
        }
    }

    pub fn streams(&self, kind: StreamKind) -> impl Iterator<Item = &Stream> {
        self.streams
            .iter()
            .filter(move |stream| stream.kind == kind)
    }
}

impl Stream {
    #[cfg(test)]
    pub fn new(index: i32, kind: StreamKind) -> Self {
        let r#type = match kind {
            StreamKind::Video => dto::MediaStreamType::Video,
            StreamKind::Audio => dto::MediaStreamType::Audio,
            StreamKind::Subtitle => dto::MediaStreamType::Subtitle,
        };
        let stream = dto::MediaStream {
            r#type: Some(r#type),
            index: Some(index),
            ..Default::default()
        };
        Self::from_dto(stream).unwrap()
    }

    /// Skips the kinds that can't be played, such as cover images.
    fn from_dto(stream: dto::MediaStream) -> Option<Self> {
        let kind = match stream.r#type? {
            dto::MediaStreamType::Video => StreamKind::Video,
            dto::MediaStreamType::Audio => StreamKind::Audio,
            dto::MediaStreamType::Subtitle => StreamKind::Subtitle,
            _ => return None,
        };
        let index = stream.index?;
        Some(Stream {
            index,
            kind,
            title: text(stream.display_title).unwrap_or_else(|| format!("Track {index}")),
            name: text(stream.title),
            language: text(stream.language),
            codec: text(stream.codec),
            profile: text(stream.profile),
            bitrate: stream.bit_rate.flatten(),
            external: stream.is_external == Some(true),
            default: stream.is_default == Some(true),
            forced: stream.is_forced == Some(true),
            hearing_impaired: stream.is_hearing_impaired == Some(true),
            size: stream.width.flatten().zip(stream.height.flatten()),
            frame_rate: (stream.real_frame_rate.flatten()).or(stream.average_frame_rate.flatten()),
            bit_depth: stream.bit_depth.flatten(),
            range: (stream.video_range_type)
                .filter(|range| *range != dto::VideoRangeType::Unknown)
                .map(|range| range.to_string()),
            layout: text(stream.channel_layout),
            sample_rate: stream.sample_rate.flatten(),
        })
    }
}
