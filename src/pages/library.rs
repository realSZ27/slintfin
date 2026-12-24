//! A library can have thousands of items, so they are loaded in pages, when the
//! grid gets there. `LibraryState.cards` only holds the cards in or near the
//! visible part of the grid. The grid reports what it shows ([`show_range`]),
//! and [`fill`] adds and removes cards to match.

use std::{collections::HashMap, ops::Range};

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::task::AbortHandle;

use super::{Ctx, Load, cards, images};
use crate::jellyfin::{Client, Item, ItemQuery, ItemSortBy, Letter, Page as ItemPage, Result};
use crate::{App, AppState, Card, LibraryState, Page};

const PAGE_SIZE: usize = 100;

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
    /// Whether to start at the top instead of the last position.
    from_top: bool,
    /// Number of items, loaded or not.
    total: usize,
    /// By page number.
    pages: HashMap<usize, Slot>,
    /// The items the grid has room for, which may be more than there are.
    range: Range<usize>,
    /// Posters on their way, by position in the list.
    downloads: HashMap<usize, AbortHandle>,
}

enum Slot {
    Loading(AbortHandle),
    Loaded(Vec<Item>),
}

/// What is listed.
#[derive(Clone)]
struct List {
    parent: Item,
    search: String,
    sort: usize,
    /// "" for everything, "#" or a letter.
    letter: String,
}

impl List {
    async fn fetch(&self, client: &Client, page: usize) -> Result<ItemPage> {
        let (sort_by, descending) = SORTS[self.sort];
        let search = self.search.trim();
        let query = ItemQuery {
            start: (page * PAGE_SIZE) as i32,
            limit: PAGE_SIZE as i32,
            sort_by,
            descending,
            search: (!search.is_empty()).then(|| search.to_string()),
            letter: self.letter.chars().next().map(|letter| match letter {
                '#' => Letter::Other,
                letter => Letter::Letter(letter),
            }),
        };
        client.items(&self.parent, &query).await
    }
}

impl Library {
    /// Forgets the list, so that it opens unfiltered and at the top.
    pub fn close(&mut self) {
        self.release();
        self.list = None;
    }

    /// Frees what's only needed while the page is showing.
    fn release(&mut self) {
        for (_, slot) in self.pages.drain() {
            if let Slot::Loading(task) = slot {
                task.abort();
            }
        }
        for (_, download) in self.downloads.drain() {
            download.abort();
        }
    }

    fn item(&self, position: usize) -> Option<&Item> {
        match self.pages.get(&(position / PAGE_SIZE))? {
            Slot::Loaded(items) => items.get(position % PAGE_SIZE),
            Slot::Loading(_) => None,
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<LibraryState>();
    state.on_reload({
        let ctx = ctx.clone();
        move || reload(&ctx)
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
    let (list, from_top, mut number) = {
        let library = load.ctx.0.library.lock().unwrap();
        match &library.list {
            Some(list) if list.parent.id == parent.id => {
                let number = library.range.start / PAGE_SIZE;
                (list.clone(), library.from_top, number)
            }
            _ => {
                let list = List {
                    parent,
                    search: String::new(),
                    sort: 0,
                    letter: String::new(),
                };
                (list, true, 0)
            }
        }
    };
    if from_top {
        number = 0;
    }
    let page = list.fetch(&client, number).await?;

    let ctx = load.ctx.clone();
    load.ui(move |app| {
        let state = app.global::<LibraryState>();
        state.set_title(list.parent.name.as_str().into());
        state.set_search(list.search.as_str().into());
        state.set_sort_index(list.sort as i32);
        state.set_letter(list.letter.as_str().into());
        state.set_total(page.total);
        if from_top {
            state.set_scroll(0.0);
        }
        release(app, &ctx);
        {
            let mut library = ctx.0.library.lock().unwrap();
            library.list = Some(list);
            library.total = page.total.max(0) as usize;
            library.pages.insert(number, Slot::Loaded(page.items));
            if from_top {
                library.range = 0..library.range.len();
                library.from_top = false;
            }
        }
        app.global::<AppState>().set_page(Page::Library);
        fill(app, &ctx);
    });
    Ok(())
}

/// The search, sorting or letter changed.
fn reload(ctx: &Ctx) {
    let Some(app) = ctx.app() else { return };
    let state = app.global::<LibraryState>();
    let parent = {
        let mut library = ctx.0.library.lock().unwrap();
        library.from_top = true;
        let Some(list) = &mut library.list else {
            return;
        };
        list.search = state.get_search().into();
        list.sort = (state.get_sort_index().max(0) as usize).min(SORTS.len() - 1);
        list.letter = state.get_letter().into();
        list.parent.clone()
    };
    // No spinner: replacing the page would take the focus from the search box.
    ctx.run(false, move |load_, client| load(load_, client, parent));
}

fn show_range(ctx: &Ctx, range: Range<usize>) {
    ctx.0.library.lock().unwrap().range = range;
    if let Some(app) = ctx.app() {
        fill(&app, ctx);
    }
}

/// Loads the pages in `range`, and stops loading others that were scrolled past.
fn load_pages(ctx: &Ctx, client: &Client, library: &mut Library, range: &Range<usize>) {
    let needed = match range.is_empty() {
        true => 0..0,
        false => range.start / PAGE_SIZE..(range.end - 1) / PAGE_SIZE + 1,
    };
    library.pages.retain(|number, slot| match slot {
        Slot::Loading(task) if !needed.contains(number) => {
            task.abort();
            false
        }
        _ => true,
    });
    let Some(list) = library.list.clone() else {
        return;
    };
    for number in needed {
        if library.pages.contains_key(&number) {
            continue;
        }
        let (list, client) = (list.clone(), client.clone());
        let load = ctx.current_load();
        let task = ctx.rt().spawn(async move {
            let page = match list.fetch(&client, number).await {
                Ok(page) => page,
                Err(e) => return load.fail(e),
            };
            let ctx = load.ctx.clone();
            load.ui(move |app| {
                let slot = Slot::Loaded(page.items);
                ctx.0.library.lock().unwrap().pages.insert(number, slot);
                fill(app, &ctx);
            });
        });
        let slot = Slot::Loading(task.abort_handle());
        library.pages.insert(number, slot);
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
    let end = library.range.end.min(library.total);
    let range = library.range.start.min(end)..end;
    load_pages(ctx, &client, library, &range);

    let mut missing: Vec<usize> = range.clone().collect();
    for row in (0..cards.row_count()).rev() {
        let Some(card) = cards.row_data(row) else {
            continue;
        };
        let position = card.position as usize;
        // An empty card stands for an item that is still loading.
        let outdated = card.id.is_empty() && library.item(position).is_some();
        if range.contains(&position) && !outdated {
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
        let item = library.item(position);
        cards.push(Card {
            position: position as i32,
            ..item.map(cards::card).unwrap_or_default()
        });
        let Some(image) = item.and_then(|item| item.poster.clone()) else {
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
