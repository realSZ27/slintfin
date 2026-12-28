//! Getting a stream for mpv, and telling the server how playback is going.

use std::{collections::HashMap, time::Duration};

use jellyfin_api::{
    apis::{media_info_api, session_api, urlencode},
    models as dto,
};
use reqwest::Method;
use uuid::Uuid;

use super::{
    Client, Error, Item, MediaSource, PlayMethod, Result, StreamKind, Trickplay, models::to_ticks,
};
use crate::mpv::{ExternalSubtitle, PlayRequest, Subtitle};

/// The server assumes a low limit when none is given, and would transcode
/// anything above it.
const MAX_BITRATE: i32 = 1_000_000_000;

/// Which file of an item to play, and which streams in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracks {
    /// Id of the media source.
    pub source: Option<String>,
    /// Stream indexes. No subtitle index means no subtitles.
    pub audio: Option<i32>,
    pub subtitle: Option<i32>,
}

/// One playthrough of an item. Report started, then progress about every 10
/// seconds and on pause/seek, then stopped. The server needs those for resume
/// positions and watched state, and to end a transcode.
#[derive(Clone)]
pub struct Playback {
    client: Client,
    pub item: Item,
    pub method: PlayMethod,
    /// Contains the access token, so keep it out of logs.
    pub url: String,
    /// The file, and which streams of it are playing.
    pub source: MediaSource,
    pub tracks: Tracks,
    /// The limit that applies, in bits per second.
    pub max_bitrate: Option<i32>,
    /// Whether the server would accept a limit.
    pub can_transcode: bool,
    /// By stream index.
    subtitle_files: HashMap<i32, ExternalSubtitle>,
    /// `None` if the server has made no thumbnails.
    pub trickplay: Option<Trickplay>,
    play_session_id: Option<String>,
}

impl Client {
    /// Asks the server how to play a movie or episode: the original file if
    /// possible, otherwise a transcode. Without `tracks`, the server picks them
    /// from the user's language settings. `max_bitrate` is in bits per second, and
    /// ignored if the user may not transcode.
    pub async fn playback(
        &self,
        item_id: Uuid,
        tracks: Option<&Tracks>,
        max_bitrate: Option<i32>,
    ) -> Result<Playback> {
        let can_transcode = self.user().await?.can_transcode;
        let max_bitrate = max_bitrate.filter(|_| can_transcode);
        let (mut item, info) = tokio::try_join!(
            self.item_dto(item_id),
            self.playback_info(item_id, tracks, max_bitrate),
        )?;
        if info.error_code.flatten().is_some() {
            return Err(Error::NotPlayable);
        }
        let play_session_id = info.play_session_id.flatten();
        let mut sources = info.media_sources.unwrap_or_default();
        let wanted = tracks.and_then(|tracks| tracks.source.as_ref());
        let position = sources
            .iter()
            .position(|source| {
                wanted.is_some() && source.id.as_ref().and_then(Option::as_ref) == wanted
            })
            .unwrap_or(0);
        if sources.is_empty() {
            return Err(Error::NotPlayable);
        }
        let source = sources.swap_remove(position);
        let (audio, subtitle) = match tracks {
            Some(tracks) => (tracks.audio, tracks.subtitle),
            None => (
                source.default_audio_stream_index.flatten(),
                source.default_subtitle_stream_index.flatten(),
            ),
        };
        let (method, url) = self.stream_url(item_id, &source, play_session_id.as_deref())?;

        let trickplay = (item.trickplay.take().flatten())
            .zip(source.id.as_ref().and_then(Option::as_ref))
            .and_then(|(trickplay, id)| Trickplay::from_dto(item_id, id, trickplay));

        Ok(Playback {
            client: self.clone(),
            item: Item::from_dto(item)?,
            method,
            url,
            subtitle_files: self.subtitle_files(&source, method),
            tracks: Tracks {
                source: source.id.clone().flatten(),
                audio,
                subtitle,
            },
            source: MediaSource::from_dto(source),
            max_bitrate,
            can_transcode,
            trickplay,
            play_session_id,
        })
    }

    async fn playback_info(
        &self,
        item_id: Uuid,
        tracks: Option<&Tracks>,
        max_bitrate: Option<i32>,
    ) -> Result<dto::PlaybackInfoResponse> {
        let body = dto::PlaybackInfoDto {
            user_id: Some(Some(self.session().user_id)),
            max_streaming_bitrate: Some(Some(max_bitrate.unwrap_or(MAX_BITRATE))),
            media_source_id: tracks.map(|tracks| tracks.source.clone()),
            audio_stream_index: tracks.map(|tracks| tracks.audio),
            // -1 is "off"; without a value, the server would pick one.
            subtitle_stream_index: tracks.map(|tracks| Some(tracks.subtitle.unwrap_or(-1))),
            device_profile: Some(Some(Box::new(device_profile()))),
            ..Default::default()
        };
        let params = media_info_api::GetPostedPlaybackInfoParams {
            item_id: item_id.to_string(),
            user_id: self.user_id(),
            playback_info_dto: Some(body),
            max_streaming_bitrate: None,
            start_time_ticks: None,
            audio_stream_index: None,
            subtitle_stream_index: None,
            max_audio_channels: None,
            media_source_id: None,
            live_stream_id: None,
            auto_open_live_stream: None,
            enable_direct_play: None,
            enable_direct_stream: None,
            enable_transcoding: None,
            allow_video_stream_copy: None,
            allow_audio_stream_copy: None,
        };
        Ok(media_info_api::get_posted_playback_info(&self.config, params).await?)
    }

    /// Subtitles that are not part of the stream, and need their own download.
    pub(super) fn subtitle_files(
        &self,
        source: &dto::MediaSourceInfo,
        method: PlayMethod,
    ) -> HashMap<i32, ExternalSubtitle> {
        let streams = source.media_streams.iter().flatten().flatten();
        streams
            .filter(|stream| stream.r#type == Some(dto::MediaStreamType::Subtitle))
            // The original file still has its embedded ones; a transcode doesn't.
            .filter(|stream| method == PlayMethod::Transcode || stream.is_external == Some(true))
            .filter_map(|stream| {
                let url = stream.delivery_url.clone().flatten()?;
                let url = match stream.is_external_url.flatten() {
                    Some(true) => url,
                    // Relative to the server, and already includes the token.
                    _ => format!("{}{url}", self.config.base_path),
                };
                let subtitle = ExternalSubtitle {
                    url,
                    title: (stream.title.clone().flatten())
                        .unwrap_or_else(|| "External".to_string()),
                    language: stream.language.clone().flatten().unwrap_or_default(),
                };
                Some((stream.index?, subtitle))
            })
            .collect()
    }

    pub(super) fn stream_url(
        &self,
        item_id: Uuid,
        source: &dto::MediaSourceInfo,
        play_session_id: Option<&str>,
    ) -> Result<(PlayMethod, String)> {
        let base = &self.config.base_path;
        if source.supports_direct_play == Some(true) {
            // `static=true` serves the file untouched.
            let mut url = format!(
                "{base}/Videos/{item_id}/stream?static=true&ApiKey={}",
                urlencode(&self.session().access_token)
            );
            if let Some(Some(id)) = &source.id {
                url += &format!("&mediaSourceId={}", urlencode(id));
            }
            if let Some(id) = play_session_id {
                url += &format!("&playSessionId={}", urlencode(id));
            }
            return Ok((PlayMethod::DirectPlay, url));
        }
        match &source.transcoding_url {
            // Relative to the server, and already includes the token.
            Some(Some(path)) => Ok((PlayMethod::Transcode, format!("{base}{path}"))),
            _ => Err(Error::NotPlayable),
        }
    }
}

/// The number mpv gives to the stream with this index. mpv counts each kind on its
/// own, starting at 1, and doesn't know about streams outside of the file.
pub(super) fn mpv_track(source: &MediaSource, index: i32, kind: StreamKind) -> Option<usize> {
    let mut indexes: Vec<_> = source
        .streams(kind)
        .filter(|stream| !stream.external)
        .map(|stream| stream.index)
        .collect();
    indexes.sort_unstable();
    Some(indexes.iter().position(|other| *other == index)? + 1)
}

/// For the log.
impl std::fmt::Display for Playback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (item, source) = (&self.item, &self.source);
        let container = source.container.as_deref().unwrap_or("unknown container");
        write!(f, "{:?} ({}), ", item.full_title(), item.id)?;
        write!(f, "{:?} of {container}", self.method)?;
        let video = source.streams(StreamKind::Video).next();
        let current = |index: Option<i32>| {
            let index = index?;
            source.streams.iter().find(|stream| stream.index == index)
        };
        for (name, stream) in [
            ("video", video),
            ("audio", current(self.tracks.audio)),
            ("subtitles", current(self.tracks.subtitle)),
        ] {
            match stream {
                Some(stream) => write!(f, ", {name} {} {:?}", stream.index, stream.title)?,
                None => write!(f, ", no {name}")?,
            }
        }
        if let Some(limit) = self.max_bitrate {
            write!(f, ", up to {limit} bits/s")?;
        }
        Ok(())
    }
}

impl Playback {
    /// Where the user left off, or zero.
    pub fn resume_position(&self) -> Duration {
        self.item.user_data.position
    }

    /// What to give to `mpv::play`. Pass [`Playback::resume_position`] to resume,
    /// or `Duration::ZERO` to start over.
    pub fn play_request(&self, start: Duration) -> PlayRequest {
        let (audio, subtitle) = self.mpv_tracks(&self.tracks);
        PlayRequest {
            url: self.url.clone(),
            title: self.item.full_title(),
            start_seconds: (!start.is_zero()).then(|| start.as_secs_f64()),
            audio,
            // What's missing is part of the picture.
            subtitle: subtitle.unwrap_or(Subtitle::Off),
        }
    }

    /// What mpv has to play to get these tracks. There is no audio number in a
    /// transcode, which only has the one it was made with, and no subtitle if
    /// the server would have to draw it into the picture.
    fn mpv_tracks(&self, tracks: &Tracks) -> (Option<usize>, Option<Subtitle>) {
        let direct = self.method != PlayMethod::Transcode;
        let number = |index: Option<i32>, kind| {
            index
                .filter(|_| direct)
                .and_then(|index| mpv_track(&self.source, index, kind))
        };
        let subtitle = match tracks.subtitle {
            None => Some(Subtitle::Off),
            Some(index) => match self.subtitle_files.get(&index) {
                Some(file) => Some(Subtitle::File(file.clone())),
                None => number(Some(index), StreamKind::Subtitle).map(Subtitle::Track),
            },
        };
        (number(tracks.audio, StreamKind::Audio), subtitle)
    }

    /// What to change in mpv to get other tracks of the same file. `None` if that
    /// takes another stream from the server.
    pub fn switch(&self, tracks: &Tracks) -> Option<(Option<usize>, Subtitle)> {
        let (audio, subtitle) = self.mpv_tracks(tracks);
        let (_, current) = self.mpv_tracks(&self.tracks);
        let same_audio = tracks.audio == self.tracks.audio;
        if tracks.source != self.tracks.source || (audio.is_none() && !same_audio) {
            return None;
        }
        // Subtitles that are in the picture have to go away again, too.
        current.and(subtitle).map(|subtitle| (audio, subtitle))
    }

    /// Ends the transcode, if there is one, without saying that playback stopped.
    pub async fn stop_transcode(&self) -> Result<()> {
        let (PlayMethod::Transcode, Some(id)) = (self.method, &self.play_session_id) else {
            return Ok(());
        };
        let device = &self.client.session().device.id;
        // Not in the bindings.
        let url = format!(
            "{}/Videos/ActiveEncodings?deviceId={}&playSessionId={}",
            self.client.config.base_path,
            urlencode(device),
            urlencode(id),
        );
        let client = &self.client.config.client;
        let request = client.request(Method::DELETE, url).build()?;
        let response = client.execute(request).await?;
        match response.status() {
            status if status.is_success() => Ok(()),
            status => Err(Error::from_status(status, String::new())),
        }
    }

    pub async fn report_started(&self, position: Duration) -> Result<()> {
        let info = dto::PlaybackStartInfo {
            item_id: Some(self.item.id),
            media_source_id: Some(self.source.id.clone()),
            play_session_id: Some(self.play_session_id.clone()),
            play_method: Some(self.method),
            position_ticks: Some(Some(to_ticks(position))),
            can_seek: Some(true),
            ..Default::default()
        };
        let params = session_api::ReportPlaybackStartParams {
            playback_start_info: Some(info),
        };
        Ok(session_api::report_playback_start(&self.client.config, params).await?)
    }

    pub async fn report_progress(&self, position: Duration, paused: bool) -> Result<()> {
        let info = dto::PlaybackProgressInfo {
            item_id: Some(self.item.id),
            media_source_id: Some(self.source.id.clone()),
            play_session_id: Some(self.play_session_id.clone()),
            play_method: Some(self.method),
            position_ticks: Some(Some(to_ticks(position))),
            is_paused: Some(paused),
            can_seek: Some(true),
            ..Default::default()
        };
        let params = session_api::ReportPlaybackProgressParams {
            playback_progress_info: Some(info),
        };
        Ok(session_api::report_playback_progress(&self.client.config, params).await?)
    }

    /// The server decides from `position` whether this counts as watched.
    pub async fn report_stopped(&self, position: Duration) -> Result<()> {
        let info = dto::PlaybackStopInfo {
            item_id: Some(self.item.id),
            media_source_id: Some(self.source.id.clone()),
            play_session_id: Some(self.play_session_id.clone()),
            position_ticks: Some(Some(to_ticks(position))),
            ..Default::default()
        };
        let params = session_api::ReportPlaybackStoppedParams {
            playback_stop_info: Some(info),
        };
        Ok(session_api::report_playback_stopped(&self.client.config, params).await?)
    }
}

/// mpv plays practically everything, so direct play is allowed for any container
/// and codec. The HLS profile is the fallback when the server won't (for example
/// because of a per-user bitrate limit).
///
/// Subtitles are allowed both inside the file and as separate files. If a format
/// is missing here, the server refuses direct play and wants to burn it in.
fn device_profile() -> dto::DeviceProfile {
    let subtitles = [
        "srt", "subrip", "ass", "ssa", "vtt", "webvtt", "mov_text", "text", "ttml", "sub",
        "microdvd", "smi", "sami", "pgssub", "pgs", "sup", "dvdsub", "vobsub", "idx", "dvbsub",
    ];
    let methods = [
        dto::SubtitleDeliveryMethod::Embed,
        dto::SubtitleDeliveryMethod::External,
    ];
    dto::DeviceProfile {
        name: Some(Some("mpv".to_string())),
        max_streaming_bitrate: Some(Some(MAX_BITRATE)),
        max_static_bitrate: Some(Some(MAX_BITRATE)),
        direct_play_profiles: Some(vec![dto::DirectPlayProfile {
            r#type: Some(dto::DlnaProfileType::Video),
            ..Default::default()
        }]),
        transcoding_profiles: Some(vec![dto::TranscodingProfile {
            r#type: Some(dto::DlnaProfileType::Video),
            context: Some(dto::EncodingContext::Streaming),
            protocol: Some(dto::MediaStreamProtocol::Hls),
            container: Some("ts".to_string()),
            video_codec: Some("h264".to_string()),
            audio_codec: Some("aac,mp3,ac3".to_string()),
            ..Default::default()
        }]),
        subtitle_profiles: Some(
            methods
                .iter()
                .flat_map(|method| {
                    subtitles.map(|format| dto::SubtitleProfile {
                        format: Some(Some(format.to_string())),
                        method: Some(*method),
                        ..Default::default()
                    })
                })
                .collect(),
        ),
        ..Default::default()
    }
}
