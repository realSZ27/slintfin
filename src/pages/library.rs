//! A library can have thousands of items, so `LibraryState.cards` only holds
//! the cards in or near the visible part of the grid. The grid reports what it
//! shows ([`show_range`]), and [`fill`] adds and removes cards to match.

use std::{collections::HashMap, ops::Range};

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::task::AbortHandle;

use super::{Ctx, Load, cards, images};
use crate::jellyfin::{Client, Item, ItemQuery, ItemSortBy, Page as ItemPage, Result};
use crate::{App, AppState, Card, LibraryState, Page};

const PAGE_SIZE: i32 = 100;

/// Sort key and whether it's descending, in the order of the combo box in
/// `ui/pages/library.slint`.
const SORTS: [(ItemSortBy, bool); 4] = [
    (ItemSortBy::SortName, false),
    (ItemSortBy::DateCreated, true),
    (ItemSortBy::PremiereDate, true),
    (ItemSortBy::CommunityRating, true),
];

/// The library last shown. Coming back to it restores the list and position.
#[derive(Default)]
pub struct Library {
    list: Option<List>,
    /// How many items to load again when coming back.
    loaded: i32,
    items: Vec<Item>,
    /// The items the grid has room for, which may be past the end of `items`.
    range: Range<usize>,
    /// Posters on their way, by position in `items`.
    downloads: HashMap<usize, AbortHandle>,
}

/// What is listed.
#[derive(Clone)]
struct List {
    parent: Item,
    search: String,
    sort: usize,
}

impl List {
    async fn fetch(&self, client: &Client, start: i32, limit: i32) -> Result<ItemPage> {
        let (sort_by, descending) = SORTS[self.sort];
        let search = self.search.trim();
        let query = ItemQuery {
            start,
            limit,
            sort_by,
            descending,
            search: (!search.is_empty()).then(|| search.to_string()),
        };
        client.items(&self.parent, &query).await
    }
}

impl Library {
    /// Forgets the list, so that it opens unfiltered and at the top.
    pub fn close(&mut self) {
        self.release();
        self.list = None;
        self.loaded = 0;
    }

    /// Frees what's only needed while the page is showing.
    fn release(&mut self) {
        self.items = Vec::new();
        for (_, download) in self.downloads.drain() {
            download.abort();
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<LibraryState>();
    state.on_reload({
        let ctx = ctx.clone();
        move || reload(&ctx)
    });
    state.on_load_more({
        let ctx = ctx.clone();
        move || load_more(&ctx)
    });
    state.on_show_range({
        let ctx = ctx.clone();
        move |start, end| show_range(&ctx, start.max(0) as usize..end.max(0) as usize)
    });
}

/// Call when leaving the page.
pub fn release(app: &App, ctx: &Ctx) {
    ctx.0.library.lock().unwrap().release();
    app.global::<LibraryState>().set_cards(ModelRc::default());
}

pub async fn load(load: Load, client: Client, parent: Item) -> Result<()> {
    let (list, loaded) = {
        let library = load.ctx.0.library.lock().unwrap();
        match &library.list {
            Some(list) if list.parent.id == parent.id => (list.clone(), library.loaded),
            _ => {
                let list = List {
                    parent,
                    search: String::new(),
                    sort: 0,
                };
                (list, 0)
            }
        }
    };
    let page = list.fetch(&client, 0, loaded.max(PAGE_SIZE)).await?;

    let ctx = load.ctx.clone();
    load.ui(move |app| {
        let state = app.global::<LibraryState>();
        state.set_title(list.parent.name.as_str().into());
        state.set_search(list.search.as_str().into());
        state.set_sort_index(list.sort as i32);
        state.set_total(page.total);
        state.set_loaded(page.items.len() as i32);
        state.set_loading_more(false);
        if loaded == 0 {
            state.set_scroll(0.0);
        }
        release(app, &ctx);
        {
            let mut library = ctx.0.library.lock().unwrap();
            library.list = Some(list);
            library.loaded = page.items.len() as i32;
            library.items = page.items;
        }
        app.global::<AppState>().set_page(Page::Library);
        fill(app, &ctx);
    });
    Ok(())
}

/// The search or sorting changed.
fn reload(ctx: &Ctx) {
    let Some(app) = ctx.app() else { return };
    let state = app.global::<LibraryState>();
    let parent = {
        let mut library = ctx.0.library.lock().unwrap();
        library.loaded = 0;
        let Some(list) = &mut library.list else {
            return;
        };
        list.search = state.get_search().into();
        list.sort = (state.get_sort_index().max(0) as usize).min(SORTS.len() - 1);
        list.parent.clone()
    };
    // No spinner: replacing the page would take the focus from the search box.
    ctx.run(false, move |load_, client| load(load_, client, parent));
}

fn load_more(ctx: &Ctx) {
    let Some(app) = ctx.app() else { return };
    let Some(client) = ctx.client() else { return };
    let (list, start) = {
        let library = ctx.0.library.lock().unwrap();
        let Some(list) = library.list.clone() else {
            return;
        };
        (list, library.loaded)
    };
    app.global::<LibraryState>().set_loading_more(true);
    let load = ctx.current_load();
    let ctx = ctx.clone();
    ctx.rt().clone().spawn(async move {
        let page = match list.fetch(&client, start, PAGE_SIZE).await {
            Ok(page) => page,
            Err(e) => return load.fail(e),
        };
        load.ui(move |app| {
            let loaded = {
                let mut library = ctx.0.library.lock().unwrap();
                library.items.extend(page.items);
                library.loaded = library.items.len() as i32;
                library.loaded
            };
            let state = app.global::<LibraryState>();
            state.set_loaded(loaded);
            state.set_loading_more(false);
            fill(app, &ctx);
        });
    });
}

fn show_range(ctx: &Ctx, range: Range<usize>) {
    ctx.0.library.lock().unwrap().range = range;
    if let Some(app) = ctx.app() {
        fill(&app, ctx);
    }
}

/// Makes the cards match the visible range.
fn fill(app: &App, ctx: &Ctx) {
    let Some(client) = ctx.client() else { return };
    let state = app.global::<LibraryState>();
    let model = state.get_cards();
    let Some(cards) = model.as_any().downcast_ref::<VecModel<Card>>() else {
        // Nothing showing yet: start with an empty list that can grow.
        state.set_cards(ModelRc::new(VecModel::<Card>::default()));
        return fill(app, ctx);
    };

    let mut library = ctx.0.library.lock().unwrap();
    let library = &mut *library;
    let end = library.range.end.min(library.items.len());
    let range = library.range.start.min(end)..end;

    let mut missing: Vec<usize> = range.clone().collect();
    for row in (0..cards.row_count()).rev() {
        let position = cards.row_data(row).map_or(0, |card| card.position as usize);
        if range.contains(&position) {
            missing.retain(|other| *other != position);
        } else {
            cards.remove(row);
            if let Some(download) = library.downloads.remove(&position) {
                download.abort();
            }
        }
    }

    let load = ctx.current_load();
    for position in missing {
        let item = &library.items[position];
        cards.push(Card {
            position: position as i32,
            ..cards::card(item)
        });
        let Some(image) = item.poster.clone() else {
            continue;
        };
        let job = images::Job {
            image,
            width: cards::POSTER_WIDTH,
            show: Box::new(move |app, image| show_poster(app, position, image)),
        };
        let (load, client) = (load.clone(), client.clone());
        let task = ctx
            .rt()
            .spawn(async move { images::load_one(&load, &client, job).await });
        library.downloads.insert(position, task.abort_handle());
    }
}

fn show_poster(app: &App, position: usize, image: slint::Image) {
    let cards = app.global::<LibraryState>().get_cards();
    for row in 0..cards.row_count() {
        if let Some(mut card) = cards.row_data(row)
            && card.position as usize == position
        {
            card.poster = image;
            cards.set_row_data(row, card);
            return;
        }
    }
}
