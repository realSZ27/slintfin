//! Extras for the seek bar: thumbnails ("trickplay") and media segments.

use std::{collections::HashMap, time::Duration};

use jellyfin_api::{apis::media_segment_api, models as dto};
use uuid::Uuid;

use super::{Client, Playback, Result, models::from_ticks};

pub use dto::MediaSegmentType as SegmentKind;

/// Thumbnails narrower than this look blurry in the player.
const MIN_WIDTH: u32 = 320;

/// The thumbnails of a video, taken at a fixed interval. The server combines
/// them into sheets, with a grid of thumbnails on each.
#[derive(Clone, Debug, PartialEq)]
pub struct Trickplay {
    item_id: Uuid,
    source_id: String,
    /// Size of one thumbnail in pixels.
    pub width: u32,
    pub height: u32,
    columns: u32,
    rows: u32,
    count: u32,
    interval: Duration,
}

/// Where to find a thumbnail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumbnail {
    pub sheet: u32,
    /// In pixels, on the sheet.
    pub x: u32,
    pub y: u32,
}

/// A part of a video that people may want to skip.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub kind: SegmentKind,
    pub start: Duration,
    pub end: Duration,
}

type Resolutions = HashMap<String, dto::TrickplayInfoDto>;

impl Trickplay {
    /// `trickplay` has the available resolutions for each media source.
    pub(super) fn from_dto(
        item_id: Uuid,
        source_id: &str,
        mut trickplay: HashMap<String, Resolutions>,
    ) -> Option<Self> {
        let resolutions = trickplay.remove(source_id)?.into_values();
        let mut found: Vec<_> = resolutions
            .filter_map(|info| {
                let positive = |value: Option<i32>| value.and_then(|n| u32::try_from(n).ok());
                let positive = |value| positive(value).filter(|n| *n > 0);
                Some(Trickplay {
                    item_id,
                    source_id: source_id.to_string(),
                    width: positive(info.width)?,
                    height: positive(info.height)?,
                    columns: positive(info.tile_width)?,
                    rows: positive(info.tile_height)?,
                    count: positive(info.thumbnail_count)?,
                    interval: Duration::from_millis(positive(info.interval)?.into()),
                })
            })
            .collect();
        found.sort_by_key(|trickplay| trickplay.width);
        let sharp = found.iter().position(|t| t.width >= MIN_WIDTH);
        let best = sharp.or(found.len().checked_sub(1))?;
        Some(found.swap_remove(best))
    }

    pub fn thumbnail(&self, time: Duration) -> Thumbnail {
        let index = time.as_millis() / self.interval.as_millis();
        let index = index.min(self.count as u128 - 1) as u32;
        let on_sheet = index % (self.columns * self.rows);
        Thumbnail {
            sheet: index / (self.columns * self.rows),
            x: on_sheet % self.columns * self.width,
            y: on_sheet / self.columns * self.height,
        }
    }
}

impl Client {
    /// Downloads one sheet of thumbnails, as a JPEG.
    pub async fn trickplay_sheet(&self, trickplay: &Trickplay, sheet: u32) -> Result<Vec<u8>> {
        let url = format!(
            "{}/Videos/{}/Trickplay/{}/{sheet}.jpg?mediaSourceId={}",
            self.config.base_path, trickplay.item_id, trickplay.width, trickplay.source_id,
        );
        self.download(url).await
    }

    /// The intro, credits and so on, if the server has a plugin that finds them.
    pub async fn segments(&self, playback: &Playback) -> Result<Vec<Segment>> {
        // Another version of a video may have been cut differently. Its media
        // source has the id of its item.
        let source = playback.source.id.as_deref();
        let item_id = source
            .and_then(|id| Uuid::parse_str(id).ok())
            .unwrap_or(playback.item.id);
        let params = media_segment_api::GetItemSegmentsParams {
            item_id: item_id.to_string(),
            include_segment_types: None,
        };
        let result = media_segment_api::get_item_segments(&self.config, params).await?;
        Ok(segments_from_dto(result.items.unwrap_or_default()))
    }
}

pub(super) fn segments_from_dto(segments: Vec<dto::MediaSegmentDto>) -> Vec<Segment> {
    let segments = segments.into_iter().filter_map(|segment| {
        Some(Segment {
            kind: segment.r#type?,
            start: from_ticks(segment.start_ticks?),
            end: from_ticks(segment.end_ticks?),
        })
    });
    segments
        .filter(|segment| segment.kind != SegmentKind::Unknown && segment.end > segment.start)
        .collect()
}
