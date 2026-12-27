//! Browsing: the user's libraries, their contents, and the home screen rows.
//!
//! The generated param structs have no `Default`, hence the long `None` lists.

use jellyfin_api::{
    apis::{library_api, show_api, user_view_api},
    models as dto,
};
use uuid::Uuid;

use super::{Client, CollectionType, Item, ItemKind, ItemSortBy, Result, models::items_from_dto};

/// Which part of a library to list. The default is the first 100 items by name.
#[derive(Clone, Debug)]
pub struct ItemQuery {
    pub start: i32,
    pub limit: i32,
    pub sort_by: ItemSortBy,
    pub descending: bool,
    pub search: Option<String>,
    pub letter: Option<Letter>,
}

/// What the names have to start with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Letter {
    Letter(char),
    /// Digits and symbols, which sort before A.
    Other,
}

impl Default for ItemQuery {
    fn default() -> Self {
        ItemQuery {
            start: 0,
            limit: 100,
            sort_by: ItemSortBy::SortName,
            descending: false,
            search: None,
            letter: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Page {
    pub items: Vec<Item>,
    /// Number of items across all pages.
    pub total: i32,
}

impl Client {
    /// The libraries this user can see, in their preferred order.
    pub async fn libraries(&self) -> Result<Vec<Item>> {
        let params = user_view_api::GetUserViewsParams {
            user_id: self.user_id(),
            include_external_content: None,
            preset_views: None,
            include_hidden: None,
        };
        let result = user_view_api::get_user_views(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// Lists a library, or any other container such as a folder or collection.
    /// Movie and show libraries give a flat list of movies/series; anything else
    /// gives its direct children.
    pub async fn items(&self, parent: &Item, query: &ItemQuery) -> Result<Page> {
        let kind = match parent.collection_type {
            Some(CollectionType::Movies) => Some(ItemKind::Movie),
            Some(CollectionType::Tvshows) => Some(ItemKind::Series),
            _ => None,
        };
        let order = if query.descending {
            dto::SortOrder::Descending
        } else {
            dto::SortOrder::Ascending
        };
        let params = library_api::GetItemsParams {
            parent_id: Some(parent.id.to_string()),
            start_index: Some(query.start),
            limit: Some(query.limit),
            recursive: Some(kind.is_some() || query.search.is_some()),
            search_term: query.search.clone(),
            include_item_types: kind.map(|kind| vec![kind]),
            sort_by: Some(vec![query.sort_by]),
            sort_order: Some(vec![order]),
            name_starts_with: match query.letter {
                Some(Letter::Letter(letter)) => Some(letter.to_string()),
                _ => None,
            },
            name_less_than: (query.letter == Some(Letter::Other)).then(|| "A".to_string()),
            ..self.all_items()
        };
        let result = library_api::get_items(&self.config, params).await?;
        Ok(Page {
            items: items_from_dto(result.items.unwrap_or_default())?,
            total: result.total_record_count.unwrap_or(0),
        })
    }

    /// The best matches in all libraries.
    pub async fn search(&self, text: &str, kinds: &[ItemKind], limit: i32) -> Result<Vec<Item>> {
        let params = library_api::GetItemsParams {
            limit: Some(limit),
            recursive: Some(true),
            search_term: Some(text.to_string()),
            include_item_types: Some(kinds.to_vec()),
            enable_total_record_count: Some(false),
            ..self.all_items()
        };
        let result = library_api::get_items(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// For `get_items`: everything the user can see, without any filter.
    fn all_items(&self) -> library_api::GetItemsParams {
        library_api::GetItemsParams {
            user_id: self.user_id(),
            collapse_box_set_items: Some(false),
            parent_id: None,
            start_index: None,
            limit: None,
            recursive: None,
            search_term: None,
            include_item_types: None,
            sort_by: None,
            sort_order: None,
            max_official_rating: None,
            has_theme_song: None,
            has_theme_video: None,
            has_subtitles: None,
            has_special_feature: None,
            has_trailer: None,
            adjacent_to: None,
            index_number: None,
            parent_index_number: None,
            has_parental_rating: None,
            is_hd: None,
            is4_k: None,
            location_types: None,
            exclude_location_types: None,
            is_missing: None,
            is_unaired: None,
            min_community_rating: None,
            min_critic_rating: None,
            min_premiere_date: None,
            min_date_last_saved: None,
            min_date_last_saved_for_user: None,
            max_premiere_date: None,
            has_overview: None,
            has_imdb_id: None,
            has_tmdb_id: None,
            has_tvdb_id: None,
            is_movie: None,
            is_series: None,
            is_news: None,
            is_kids: None,
            is_sports: None,
            exclude_item_ids: None,
            fields: None,
            exclude_item_types: None,
            filters: None,
            is_favorite: None,
            media_types: None,
            image_types: None,
            is_played: None,
            genres: None,
            official_ratings: None,
            tags: None,
            years: None,
            enable_user_data: None,
            image_type_limit: None,
            enable_image_types: None,
            person: None,
            person_ids: None,
            person_types: None,
            studios: None,
            artists: None,
            exclude_artist_ids: None,
            artist_ids: None,
            album_artist_ids: None,
            contributing_artist_ids: None,
            albums: None,
            album_ids: None,
            ids: None,
            video_types: None,
            min_official_rating: None,
            is_locked: None,
            is_place_holder: None,
            has_official_rating: None,
            min_width: None,
            min_height: None,
            max_width: None,
            max_height: None,
            is3_d: None,
            series_status: None,
            name_starts_with_or_greater: None,
            name_starts_with: None,
            name_less_than: None,
            studio_ids: None,
            genre_ids: None,
            audio_languages: None,
            subtitle_languages: None,
            enable_total_record_count: None,
            enable_images: None,
        }
    }

    /// "Continue watching": videos that were started but not finished.
    pub async fn continue_watching(&self, limit: i32) -> Result<Vec<Item>> {
        let params = library_api::GetResumeItemsParams {
            user_id: self.user_id(),
            limit: Some(limit),
            media_types: Some(vec![dto::MediaType::Video]),
            start_index: None,
            search_term: None,
            parent_id: None,
            fields: None,
            enable_user_data: None,
            image_type_limit: None,
            enable_image_types: None,
            exclude_item_types: None,
            include_item_types: None,
            enable_total_record_count: None,
            enable_images: None,
            exclude_active_sessions: None,
        };
        let result = library_api::get_resume_items(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// The next episode to watch, for each show in progress or just `series_id`.
    pub async fn next_up(&self, series_id: Option<Uuid>, limit: i32) -> Result<Vec<Item>> {
        let params = show_api::GetNextUpParams {
            user_id: self.user_id(),
            series_id: series_id.map(|id| id.to_string()),
            limit: Some(limit),
            start_index: None,
            fields: None,
            parent_id: None,
            enable_images: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_user_data: None,
            next_up_date_cutoff: None,
            enable_total_record_count: None,
            enable_resumable: None,
            enable_rewatching: None,
        };
        let result = show_api::get_next_up(&self.config, params).await?;
        items_from_dto(result.items.unwrap_or_default())
    }

    /// Recently added to one library. New episodes may be grouped into their
    /// season or series.
    pub async fn latest(&self, library_id: Uuid, limit: i32) -> Result<Vec<Item>> {
        let params = library_api::GetLatestMediaParams {
            user_id: self.user_id(),
            parent_id: Some(library_id.to_string()),
            limit: Some(limit),
            fields: None,
            include_item_types: None,
            is_played: None,
            enable_images: None,
            image_type_limit: None,
            enable_image_types: None,
            enable_user_data: None,
            group_items: None,
        };
        items_from_dto(library_api::get_latest_media(&self.config, params).await?)
    }
}
