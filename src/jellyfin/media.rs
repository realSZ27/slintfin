//! The page behind a clicked movie, series, season or episode.

use jellyfin_api::{
    apis::{library_api, show_api, user_data_api},
    models as dto,
};
use uuid::Uuid;

use super::{
    Client, Details, ImageRef, ImageType, Item, ItemKind, MediaSource, Result, UserData,
    models::items_from_dto,
};

#[derive(Clone, Debug, PartialEq)]
pub struct MediaPage {
    pub item: Item,
    pub details: Details,
    pub cast: Vec<Person>,
    pub children: Children,
}

/// What the page lists below the item itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Children {
    /// Series: its seasons, and the episode a "Play" button should start. The
    /// server may have no suggestion; fall back to the first episode then.
    Seasons {
        seasons: Vec<Item>,
        next_up: Option<Item>,
    },
    /// Season: its episodes.
    Episodes(Vec<Item>),
    /// Movie, episode, or any other kind of item.
    #[default]
    None,
}

/// Someone from the cast or crew.
#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub name: String,
    /// Character name for actors, or the job for crew.
    pub role: Option<String>,
    pub photo: Option<ImageRef>,
}

impl Client {
    /// `known` is the same item from a list, if there is one. It allows to ask for
    /// everything at once.
    pub async fn media_page(&self, id: Uuid, known: Option<&Item>) -> Result<MediaPage> {
        let (mut dto, children) = match known {
            Some(item) => tokio::try_join!(self.item_dto(id), self.children(item))?,
            None => (self.item_dto(id).await?, Children::None),
        };
        let details = Details::take_from(&mut dto);
        let people = dto.people.take().flatten().unwrap_or_default();
        let item = Item::from_dto(dto)?;
        let children = match known {
            Some(_) => children,
            None => self.children(&item).await?,
        };

        Ok(MediaPage {
            item,
            details,
            cast: people.into_iter().map(Person::from_dto).collect(),
            children,
        })
    }

    async fn children(&self, item: &Item) -> Result<Children> {
        Ok(match (item.kind, item.series_id) {
            (ItemKind::Series, _) => {
                let (seasons, next_up) =
                    tokio::try_join!(self.seasons(item.id), self.next_up(Some(item.id), 1))?;
                Children::Seasons {
                    seasons,
                    next_up: next_up.into_iter().next(),
                }
            }
            (ItemKind::Season, Some(series_id)) => {
                Children::Episodes(self.episodes(series_id, item.id).await?)
            }
            _ => Children::None,
        })
    }

    pub async fn item(&self, id: Uuid) -> Result<Item> {
        Item::from_dto(self.item_dto(id).await?)
    }

    /// The item and its files.
    pub async fn item_with_sources(&self, id: Uuid) -> Result<(Item, Vec<MediaSource>)> {
        let mut dto = self.item_dto(id).await?;
        let sources = Details::take_from(&mut dto).sources;
        Ok((Item::from_dto(dto)?, sources))
    }

    pub async fn seasons(&self, series_id: Uuid) -> Result<Vec<Item>> {
        let params = show_api::GetSeasonsParams {
            series_id: series_id.to_string(),
            user_id: self.user_id(),
            is_missing: Some(false),
            fields: None,
            is_special_season: None,
            adjacent_to: None,
            enable_images: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_user_data: None,
        };
        let result = show_api::get_seasons(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    pub async fn episodes(&self, series_id: Uuid, season_id: Uuid) -> Result<Vec<Item>> {
        let params = show_api::GetEpisodesParams {
            series_id: series_id.to_string(),
            season_id: Some(season_id.to_string()),
            user_id: self.user_id(),
            is_missing: Some(false),
            fields: Some(vec![dto::ItemFields::Overview]),
            season: None,
            adjacent_to: None,
            start_item_id: None,
            start_index: None,
            limit: None,
            enable_images: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_user_data: None,
            sort_by: None,
        };
        let result = show_api::get_episodes(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// "More like this".
    pub async fn similar(&self, id: Uuid, limit: i32) -> Result<Vec<Item>> {
        let params = library_api::GetSimilarItemsParams {
            item_id: id.to_string(),
            exclude_artist_ids: None,
            user_id: self.user_id(),
            limit: Some(limit),
            fields: None,
        };
        let result = library_api::get_similar_items(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// Marks a video, or everything in a series or season, as watched or not.
    /// Either way there is no position to resume from any more.
    pub async fn set_played(&self, id: Uuid, played: bool) -> Result<UserData> {
        let item_id = id.to_string();
        let user_id = self.user_id();
        let data = if played {
            let params = user_data_api::MarkPlayedItemParams {
                item_id,
                user_id,
                date_played: None,
            };
            user_data_api::mark_played_item(&self.config, params).await?
        } else {
            let params = user_data_api::MarkUnplayedItemParams { item_id, user_id };
            user_data_api::mark_unplayed_item(&self.config, params).await?
        };
        Ok(UserData::from_dto(data))
    }

    pub async fn set_favorite(&self, id: Uuid, favorite: bool) -> Result<UserData> {
        let item_id = id.to_string();
        let user_id = self.user_id();
        let data = if favorite {
            let params = user_data_api::MarkFavoriteItemParams { item_id, user_id };
            user_data_api::mark_favorite_item(&self.config, params).await?
        } else {
            let params = user_data_api::UnmarkFavoriteItemParams { item_id, user_id };
            user_data_api::unmark_favorite_item(&self.config, params).await?
        };
        Ok(UserData::from_dto(data))
    }

    /// The episode after this one, which may be in the next season.
    pub async fn next_episode(&self, episode: &Item) -> Result<Option<Item>> {
        let Some(series_id) = episode.series_id else {
            return Ok(None);
        };
        let params = show_api::GetEpisodesParams {
            series_id: series_id.to_string(),
            season_id: None,
            season: None,
            user_id: self.user_id(),
            is_missing: Some(false),
            fields: None,
            adjacent_to: None,
            start_item_id: Some(episode.id.to_string()),
            start_index: None,
            limit: Some(2),
            enable_images: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_user_data: None,
            sort_by: None,
        };
        let result = show_api::get_episodes(&self.config, params).await?;
        let episodes = items_from_dto(result.items.unwrap_or_default())?;
        // The first one is the episode itself.
        Ok(episodes.into_iter().nth(1))
    }

    pub(super) async fn item_dto(&self, id: Uuid) -> Result<dto::BaseItemDto> {
        let params = library_api::GetItemParams {
            item_id: id.to_string(),
            user_id: self.user_id(),
        };
        Ok(library_api::get_item(&self.config, params).await?)
    }
}

impl Person {
    fn from_dto(person: dto::BaseItemPerson) -> Self {
        let photo = match (person.id, person.primary_image_tag.flatten()) {
            (Some(item_id), Some(tag)) => Some(ImageRef {
                item_id,
                kind: ImageType::Primary,
                tag,
            }),
            _ => None,
        };
        Person {
            name: person.name.flatten().unwrap_or_default(),
            role: person
                .role
                .flatten()
                .filter(|role| !role.is_empty())
                .or_else(|| person.r#type.map(|kind| kind.to_string())),
            photo,
        }
    }
}
