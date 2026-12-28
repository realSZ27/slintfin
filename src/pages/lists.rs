//! The rows and grids of cards on all pages but the library.
//!
//! Only cards that are on the screen, or nearly, have their image. The UI reports
//! which ones those are ([`show_range`]), and [`fill`] loads and frees images to
//! match.

use std::{collections::HashMap, ops::Range};

use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{
    Ctx, cards,
    images::{self, Source},
};
use crate::jellyfin::{Item, ItemKind};
use crate::{App, AppState, Card, CardList, CardRow, DetailsState, HomeState, SearchState, memory};

/// Some pages have several lists of the same kind, below each other.
type Key = (CardList, usize);

#[derive(Default)]
pub struct Lists(Vec<(Key, List)>);

#[derive(Default)]
struct List {
    /// Empty for people, and for what isn't in the library.
    items: Vec<Item>,
    images: Vec<Option<Source>>,
    wide: bool,
    /// What the UI is showing.
    range: Range<usize>,
    loading: HashMap<usize, AbortHandle>,
}

impl Lists {
    fn get(&mut self, key: Key) -> &mut List {
        let position = self.0.iter().position(|(other, _)| *other == key);
        let position = position.unwrap_or_else(|| {
            self.0.push((key, List::default()));
            self.0.len() - 1
        });
        &mut self.0[position].1
    }

    /// Something that one of the lists has.
    pub fn item(&self, id: Uuid) -> Option<&Item> {
        let mut items = self.0.iter().flat_map(|(_, list)| &list.items);
        items.find(|item| item.id == id)
    }
}

impl Drop for List {
    fn drop(&mut self) {
        self.stop_loading();
    }
}

impl List {
    fn stop_loading(&mut self) {
        for (_, task) in self.loading.drain() {
            task.abort();
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    app.global::<AppState>().on_cards_visible({
        let ctx = ctx.clone();
        move |list, row, start, end| {
            let range = start.max(0) as usize..end.max(0) as usize;
            let ctx = ctx.clone();
            // Later: this may be called while Slint is still creating the cards.
            let _ = ctx.0.app.clone().upgrade_in_event_loop(move |app| {
                show_range(&app, &ctx, (list, row as usize), range);
            });
        }
    });
}

/// Cards with a title above them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub title: String,
    pub wide: bool,
    pub items: Vec<Item>,
}

/// Fills a page that has nothing but rows. What didn't change stays as it is.
pub fn show_rows(app: &App, ctx: &Ctx, list: CardList, rows: &[Row]) {
    let old = rows_model(app, list);
    let same = old.row_count() == rows.len()
        && old
            .iter()
            .zip(rows)
            .all(|(old, new)| old.title == new.title.as_str() && old.wide == new.wide);
    if !same {
        // The images belong to other rows now.
        ctx.0
            .lists
            .lock()
            .unwrap()
            .0
            .retain(|(key, _)| key.0 != list);
        let rows = rows.iter().map(|row| CardRow {
            title: row.title.as_str().into(),
            wide: row.wide,
            cards: ModelRc::default(),
        });
        let rows = ModelRc::new(VecModel::from_iter(rows));
        match list {
            CardList::Search => app.global::<SearchState>().set_rows(rows),
            _ => app.global::<HomeState>().set_rows(rows),
        }
    }
    for (i, row) in rows.iter().enumerate() {
        let cards = row.items.iter().map(cards::card).collect();
        let images = cards::images(&row.items, row.wide);
        set(app, ctx, (list, i), cards, images, row.wide);
        ctx.0.lists.lock().unwrap().get((list, i)).items = row.items.clone();
    }
}

/// Fills one of the lists on the details page.
pub fn show_items(
    app: &App,
    ctx: &Ctx,
    list: CardList,
    items: &[Item],
    wide: bool,
    card: fn(&Item) -> Card,
) {
    let images = cards::images(items, wide);
    let cards = items.iter().map(card).collect();
    set(app, ctx, (list, 0), cards, images, wide);
    ctx.0.lists.lock().unwrap().get((list, 0)).items = items.to_vec();
}

/// Replaces the cards of a list. Those that stay the same keep their image.
pub fn set(
    app: &App,
    ctx: &Ctx,
    key: Key,
    mut cards: Vec<Card>,
    images: Vec<Option<Source>>,
    wide: bool,
) {
    let old = model(app, key);
    let mut lists = ctx.0.lists.lock().unwrap();
    let list = lists.get(key);
    list.stop_loading();
    if list.wide == wide {
        let posters: HashMap<_, _> = list
            .images
            .iter()
            .zip(old.iter())
            .filter_map(|(image, card)| Some((image.as_ref()?, card.poster)))
            .collect();
        for (card, image) in cards.iter_mut().zip(&images) {
            if let Some(poster) = image.as_ref().and_then(|image| posters.get(image)) {
                card.poster = poster.clone();
            }
        }
    }
    list.images = images;
    list.items.clear();
    list.wide = wide;
    drop(lists);

    if old.row_count() == cards.len() {
        for (row, card) in cards.into_iter().enumerate() {
            if old.row_data(row).as_ref() != Some(&card) {
                old.set_row_data(row, card);
            }
        }
    } else {
        set_model(app, key, ModelRc::new(VecModel::from(cards)));
    }
    fill(app, ctx, key);
}

/// Call when leaving a page.
pub fn release(app: &App, ctx: &Ctx, kinds: &[CardList]) {
    let mut lists = ctx.0.lists.lock().unwrap();
    lists.0.retain(|(key, _)| !kinds.contains(&key.0));
    drop(lists);
    for list in kinds {
        match list {
            CardList::Home => app.global::<HomeState>().set_rows(ModelRc::default()),
            CardList::Search => app.global::<SearchState>().set_rows(ModelRc::default()),
            list => set_model(app, (*list, 0), ModelRc::default()),
        }
    }
}

/// The image, if one of the cards has it. May be smaller than wanted.
pub fn loaded_image(app: &App, ctx: &Ctx, image: &Source) -> Option<slint::Image> {
    let lists = ctx.0.lists.lock().unwrap();
    lists.0.iter().find_map(|(key, list)| {
        let images = list.images.iter();
        let mut rows = images
            .enumerate()
            .filter(|(_, other)| other.as_ref() == Some(image));
        rows.find_map(|(row, _)| {
            let poster = model(app, *key).row_data(row)?.poster;
            (poster.size().width > 0).then_some(poster)
        })
    })
}

fn show_range(app: &App, ctx: &Ctx, key: Key, range: Range<usize>) {
    ctx.0.lists.lock().unwrap().get(key).range = range;
    fill(app, ctx, key);
}

/// Loads the images in the visible range, and frees the others.
fn fill(app: &App, ctx: &Ctx, key: Key) {
    let Some(client) = ctx.client() else { return };
    let cards = model(app, key);
    let mut lists = ctx.0.lists.lock().unwrap();
    let list = lists.get(key);
    let width = images::pixels(app, cards::width(list.wide));
    for (row, image) in list.images.iter().enumerate() {
        let Some(image) = image else { continue };
        let Some(mut card) = cards.row_data(row) else {
            break;
        };
        let loaded = card.poster.size().width > 0;
        if !list.range.contains(&row) {
            if let Some(task) = list.loading.remove(&row) {
                task.abort();
            }
            if loaded {
                card.poster = Default::default();
                cards.set_row_data(row, card);
                memory::free_soon(app);
            }
        } else if !loaded && !list.loading.contains_key(&row) {
            let (ctx, client, image) = (ctx.clone(), client.clone(), image.clone());
            let task = ctx.rt().clone().spawn(async move {
                let picture = ctx.0.images.load(&client, &image, width).await;
                if let Some(picture) = picture {
                    let app = ctx.0.app.clone();
                    let _ = app.upgrade_in_event_loop(move |app| {
                        show_image(&app, &ctx, key, row, &image, picture);
                    });
                }
            });
            list.loading.insert(row, task.abort_handle());
        }
    }
}

fn show_image(
    app: &App,
    ctx: &Ctx,
    key: Key,
    row: usize,
    image: &Source,
    picture: images::Picture,
) {
    let mut lists = ctx.0.lists.lock().unwrap();
    let list = lists.get(key);
    // Something else may be there by now.
    if !list.range.contains(&row) || list.images.get(row) != Some(&Some(image.clone())) {
        return;
    }
    list.loading.remove(&row);
    drop(lists);
    let cards = model(app, key);
    if let Some(mut card) = cards.row_data(row) {
        card.poster = picture.into_image();
        cards.set_row_data(row, card);
    }
}

fn rows_model(app: &App, list: CardList) -> ModelRc<CardRow> {
    match list {
        CardList::Search => app.global::<SearchState>().get_rows(),
        _ => app.global::<HomeState>().get_rows(),
    }
}

fn model(app: &App, (list, row): Key) -> ModelRc<Card> {
    let details = app.global::<DetailsState>();
    match list {
        CardList::Home | CardList::Search => {
            let row = rows_model(app, list).row_data(row);
            row.map(|row| row.cards).unwrap_or_default()
        }
        CardList::Requests => app.global::<SearchState>().get_requests(),
        CardList::Children => details.get_children(),
        CardList::MoreEpisodes => details.get_more_episodes(),
        CardList::Similar => details.get_similar(),
        CardList::Cast => details.get_cast(),
    }
}

fn set_model(app: &App, (list, row): Key, cards: ModelRc<Card>) {
    let details = app.global::<DetailsState>();
    match list {
        CardList::Home | CardList::Search => {
            let rows = rows_model(app, list);
            if let Some(data) = rows.row_data(row) {
                rows.set_row_data(row, CardRow { cards, ..data });
            }
        }
        CardList::Requests => app.global::<SearchState>().set_requests(cards),
        CardList::Children => details.set_children(cards),
        CardList::MoreEpisodes => details.set_more_episodes(cards),
        CardList::Similar => details.set_similar(cards),
        CardList::Cast => details.set_cast(cards),
    }
}

/// Whether opening it leads to a list instead of a details page.
pub fn is_container(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::CollectionFolder
            | ItemKind::UserView
            | ItemKind::Folder
            | ItemKind::BoxSet
            | ItemKind::Playlist
            | ItemKind::PlaylistsFolder
            | ItemKind::ManualPlaylistsFolder
            | ItemKind::PhotoAlbum
            | ItemKind::MusicArtist
            | ItemKind::MusicAlbum
    )
}
