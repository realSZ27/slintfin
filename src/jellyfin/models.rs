//! Flattened versions of the generated DTOs, whose fields are nearly all
//! `Option<Option<T>>`.

use std::time::Duration;

use chrono::{DateTime, FixedOffset};
use jellyfin_api::models as dto;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{CollectionType, Error, ImageRef, ImageType, ItemKind, Result};

/// Jellyfin measures time in ticks of 100 ns.
const TICKS_PER_SECOND: u64 = 10_000_000;

pub(super) fn from_ticks(ticks: i64) -> Duration {
    let ticks = ticks.max(0) as u64;
    Duration::new(
        ticks / TICKS_PER_SECOND,
        (ticks % TICKS_PER_SECOND) as u32 * 100,
    )
}

pub(super) fn to_ticks(duration: Duration) -> i64 {
    (duration.as_nanos() / 100) as i64
}

#[derive(Clone, Debug, PartialEq)]
pub struct User {
    pub id: Uuid,
    pub name: String,
    pub is_admin: bool,
    /// Whether the server may convert videos for this user.
    pub can_transcode: bool,
    pub last_login: Option<DateTime<FixedOffset>>,
    /// Changes whenever the profile picture does.
    pub(super) image_tag: Option<String>,
}

impl User {
    pub(super) fn from_dto(user: dto::UserDto) -> Result<Self> {
        let policy = user.policy.flatten();
        let policy = policy.as_ref();
        Ok(User {
            id: user.id.ok_or_else(|| Error::missing("Id"))?,
            name: user.name.flatten().unwrap_or_default(),
            is_admin: policy.and_then(|p| p.is_administrator).unwrap_or(false),
            can_transcode: policy
                .and_then(|p| p.enable_video_playback_transcoding)
                .unwrap_or(true),
            last_login: user.last_login_date.flatten(),
            image_tag: user.primary_image_tag.flatten(),
        })
    }
}

/// Anything in Jellyfin's tree: a library, movie, series, season, episode...
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: Uuid,
    pub kind: ItemKind,
    pub name: String,
    pub overview: Option<String>,
    pub year: Option<i32>,
    pub runtime: Option<Duration>,
    pub genres: Vec<String>,
    /// Out of 10.
    pub community_rating: Option<f32>,
    /// Age rating, such as "PG-13".
    pub official_rating: Option<String>,

    /// Set on seasons and episodes.
    pub series_id: Option<Uuid>,
    pub series_name: Option<String>,
    /// Set on episodes.
    pub season_id: Option<Uuid>,
    pub season_name: Option<String>,
    /// Episode number for episodes, season number for seasons.
    pub index: Option<i32>,
    /// Season number for episodes.
    pub parent_index: Option<i32>,
    /// Set on libraries.
    pub collection_type: Option<CollectionType>,

    pub user_data: UserData,

    pub poster: Option<ImageRef>,
    /// Falls back to the parent's (an episode uses the series backdrop).
    pub backdrop: Option<ImageRef>,
    pub logo: Option<ImageRef>,
}

/// The current user's state for an item.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UserData {
    pub played: bool,
    pub favorite: bool,
    /// Where to resume; zero when not started or finished.
    pub position: Duration,
    /// 0 to 100.
    pub played_percentage: Option<f64>,
    /// For series and seasons.
    pub unplayed_count: Option<i32>,
}

impl Item {
    pub(super) fn from_dto(item: dto::BaseItemDto) -> Result<Self> {
        let id = item.id.ok_or_else(|| Error::missing("Id"))?;
        let image = |item_id: Option<Uuid>, kind, tag: Option<String>| {
            Some(ImageRef {
                item_id: item_id?,
                kind,
                tag: tag?,
            })
        };
        let first = |tags: Option<Option<Vec<String>>>| tags.flatten()?.into_iter().next();
        let mut tags = item.image_tags.flatten().unwrap_or_default();

        Ok(Item {
            id,
            kind: item.r#type.ok_or_else(|| Error::missing("Type"))?,
            name: item.name.flatten().unwrap_or_default(),
            overview: item.overview.flatten(),
            year: item.production_year.flatten(),
            runtime: item.run_time_ticks.flatten().map(from_ticks),
            genres: item.genres.flatten().unwrap_or_default(),
            community_rating: item.community_rating.flatten(),
            official_rating: item.official_rating.flatten(),
            series_name: item.series_name.flatten(),
            season_id: item.season_id.flatten(),
            season_name: item.season_name.flatten(),
            index: item.index_number.flatten(),
            parent_index: item.parent_index_number.flatten(),
            collection_type: item.collection_type.flatten(),
            user_data: item
                .user_data
                .flatten()
                .map(|data| UserData::from_dto(*data))
                .unwrap_or_default(),
            // Seasons often have no poster of their own.
            poster: image(Some(id), ImageType::Primary, tags.remove("Primary")).or_else(|| {
                image(
                    item.series_id.flatten(),
                    ImageType::Primary,
                    item.series_primary_image_tag.flatten(),
                )
            }),
            backdrop: image(
                Some(id),
                ImageType::Backdrop,
                first(item.backdrop_image_tags),
            )
            .or_else(|| {
                image(
                    item.parent_backdrop_item_id.flatten(),
                    ImageType::Backdrop,
                    first(item.parent_backdrop_image_tags),
                )
            }),
            logo: image(Some(id), ImageType::Logo, tags.remove("Logo")).or_else(|| {
                image(
                    item.parent_logo_item_id.flatten(),
                    ImageType::Logo,
                    item.parent_logo_image_tag.flatten(),
                )
            }),
            series_id: item.series_id.flatten(),
        })
    }

    /// Name with context, e.g. "Some Show - S01E02 - Pilot" for an episode.
    pub fn full_title(&self) -> String {
        if self.kind != ItemKind::Episode {
            return self.name.clone();
        }
        let number = match (self.parent_index, self.index) {
            (Some(season), Some(episode)) => Some(format!("S{season:02}E{episode:02}")),
            _ => None,
        };
        [self.series_name.clone(), number, Some(self.name.clone())]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" - ")
    }
}

impl UserData {
    pub(super) fn from_dto(data: dto::UserItemDataDto) -> Self {
        UserData {
            played: data.played.unwrap_or(false),
            favorite: data.is_favorite.unwrap_or(false),
            position: from_ticks(data.playback_position_ticks.unwrap_or(0)),
            played_percentage: data.played_percentage.flatten(),
            unplayed_count: data.unplayed_item_count.flatten(),
        }
    }
}

pub(super) fn items_from_dto(items: Vec<dto::BaseItemDto>) -> Result<Vec<Item>> {
    items.into_iter().map(Item::from_dto).collect()
}
