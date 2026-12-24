//! Turns Jellyfin items into the `Card`s that the UI lists.

use std::time::Duration;

use slint::{Model, ModelRc, VecModel};

use super::images::Job;
use crate::jellyfin::{ImageRef, Item, ItemKind};
use crate::{App, Card, CardPlay};

/// Twice the size in `ui/components/card-view.slint`, for high-DPI screens.
pub const POSTER_WIDTH: u32 = 300;
const WIDE_WIDTH: u32 = 480;

pub fn model(items: &[Item]) -> ModelRc<Card> {
    ModelRc::new(VecModel::from_iter(items.iter().map(card)))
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

/// Image downloads for `items`, whose cards start at row `offset` of the model
/// that `model` returns.
pub fn image_jobs(
    items: &[Item],
    wide: bool,
    offset: usize,
    model: impl Fn(&App) -> Option<ModelRc<Card>> + Clone + Send + 'static,
) -> Vec<Job> {
    let images = items.iter().map(|item| match item.kind {
        ItemKind::Movie | ItemKind::Series if wide => {
            item.backdrop.clone().or_else(|| item.poster.clone())
        }
        _ => item.poster.clone(),
    });
    let width = if wide { WIDE_WIDTH } else { POSTER_WIDTH };
    jobs(images, width, offset, model)
}

pub fn jobs(
    images: impl Iterator<Item = Option<ImageRef>>,
    width: u32,
    offset: usize,
    model: impl Fn(&App) -> Option<ModelRc<Card>> + Clone + Send + 'static,
) -> Vec<Job> {
    let images = images.enumerate();
    images
        .filter_map(|(i, image)| {
            let model = model.clone();
            let row = offset + i;
            Some(Job {
                image: image?,
                width,
                show: Box::new(move |app, image| {
                    if let Some(model) = model(app)
                        && let Some(mut card) = model.row_data(row)
                    {
                        card.poster = image;
                        model.set_row_data(row, card);
                    }
                }),
            })
        })
        .collect()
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
