//! Turns Jellyfin items into the `Card`s that the UI lists.

use std::time::Duration;

use super::images::Source;
use crate::jellyfin::{Item, ItemKind};
use crate::{Card, CardPlay};

/// Same as `CardSize` in `ui/components/card-view.slint`.
pub fn width(wide: bool) -> f32 {
    if wide { 240.0 } else { 150.0 }
}

pub fn card(item: &Item) -> Card {
    let year = item.year.map(|year| year.to_string()).unwrap_or_default();
    let (title, subtitle) = match (&item.series_name, item.kind) {
        (Some(series), ItemKind::Episode) => (
            series.clone(),
            join([episode_number(item), Some(item.name.clone())]),
        ),
        (Some(series), ItemKind::Season) => (item.name.clone(), series.clone()),
        _ => (item.name.clone(), year),
    };
    let series = match item.series_id {
        Some(id) => id.to_string().into(),
        None => Default::default(),
    };
    let (title_link, subtitle_link) = match item.kind {
        ItemKind::Episode => (series, Default::default()),
        ItemKind::Season => (Default::default(), series),
        _ => Default::default(),
    };
    Card {
        id: item.id.to_string().into(),
        title: title.into(),
        subtitle: subtitle.into(),
        title_link,
        subtitle_link,
        poster: Default::default(),
        progress: if is_video(item.kind) {
            item.user_data.played_percentage.unwrap_or(0.0) as f32 / 100.0
        } else {
            0.0
        },
        played: item.user_data.played,
        unplayed: match item.kind {
            ItemKind::Series | ItemKind::Season => item.user_data.unplayed_count.unwrap_or(0),
            _ => 0,
        },
        play: match item.kind {
            ItemKind::Series | ItemKind::Season => CardPlay::Next,
            kind if is_video(kind) => CardPlay::Item,
            _ => CardPlay::None,
        },
        position: 0,
    }
}

/// What the cards of `items` show.
pub fn images(items: &[Item], wide: bool) -> Vec<Option<Source>> {
    let images = items.iter().map(|item| match item.kind {
        ItemKind::Movie | ItemKind::Series if wide => {
            item.backdrop.clone().or_else(|| item.poster.clone())
        }
        _ => item.poster.clone(),
    });
    images.map(|image| image.map(Source::from)).collect()
}

pub fn is_video(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Movie | ItemKind::Episode | ItemKind::Video | ItemKind::MusicVideo
    )
}

/// "S01E02"
pub fn episode_number(item: &Item) -> Option<String> {
    Some(format!("S{:02}E{:02}", item.parent_index?, item.index?))
}

/// "1 h 52 min"
pub fn duration(duration: Duration) -> String {
    let minutes = (duration.as_secs() + 30) / 60;
    match minutes / 60 {
        0 => format!("{minutes} min"),
        hours => format!("{hours} h {} min", minutes % 60),
    }
}

pub fn join(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(" · ")
}
