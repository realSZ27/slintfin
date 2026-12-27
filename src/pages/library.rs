//! A library can have thousands of items, so they are loaded in pages, when the
//! grid gets there. `LibraryState.cards` only holds the cards in or near the
//! visible part of the grid. The grid reports what it shows ([`show_range`]),
//! and [`fill`] adds and removes cards to match.

use std::{collections::HashMap, ops::Range};

use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::task::AbortHandle;
use uuid::Uuid;

use super::{Ctx, Load, cards, images};
use crate::jellyfin::{
    Client, ImageRef, Item, ItemQuery, ItemSortBy, Letter, Page as ItemPage, Result,
};
use crate::{App, Card, LibraryState, Page, memory};

const PAGE_SIZE: usize = 100;
/// How many libraries, folders and collections to remember the first page of.
const MAX_FIRST_PAGES: usize = 20;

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
    /// What other libraries start with, so that they show at once.
    first_pages: HashMap<Uuid, (Item, ItemPage)>,
}

enum Slot {
    Loading(AbortHandle),
    Loaded(Vec<Item>),
}

/// What is listed.
#[derive(Clone, PartialEq)]
struct List {
    parent: Item,
    search: String,
    sort: usize,
    /// "" for everything, "#" or a letter.
    letter: String,
}

impl List {
    /// Without any filter.
    fn new(parent: Item) -> Self {
        List {
            parent,
            search: String::new(),
            sort: 0,
            letter: String::new(),
        }
    }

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
        self.pages.clear();
        self.list = None;
    }

    /// For another user.
    pub fn clear(&mut self) {
        self.close();
        self.first_pages.clear();
    }

    /// Stops all downloads, and frees what isn't needed to show the page again.
    fn release(&mut self) {
        let range = self.range.clone();
        self.pages.retain(|number, slot| match slot {
            Slot::Loading(task) => {
                task.abort();
                false
            }
            Slot::Loaded(_) => page_numbers(&range).contains(number),
        });
        for (_, download) in self.downloads.drain() {
            download.abort();
        }
    }

    /// Something that is in the list, or was loaded for it.
    pub fn find(&self, id: Uuid) -> Option<&Item> {
        let pages = self.pages.values().filter_map(|slot| match slot {
            Slot::Loaded(items) => Some(items),
            Slot::Loading(_) => None,
        });
        pages.flatten().find(|item| item.id == id)
    }

    /// Whether the first page of this library is there.
    pub fn knows(&self, id: Uuid) -> bool {
        self.first_pages.contains_key(&id)
    }

    pub fn insert_first_page(&mut self, parent: Item, page: ItemPage) {
        if self.first_pages.len() >= MAX_FIRST_PAGES {
            self.first_pages.clear();
        }
        self.first_pages.insert(parent.id, (parent, page));
    }

    fn item(&self, position: usize) -> Option<&Item> {
        match self.pages.get(&(position / PAGE_SIZE))? {
            Slot::Loaded(items) => items.get(position % PAGE_SIZE),
            Slot::Loading(_) => None,
        }
    }
}

fn page_numbers(range: &Range<usize>) -> Range<usize> {
    match range.is_empty() {
        true => 0..0,
        false => range.start / PAGE_SIZE..(range.end - 1) / PAGE_SIZE + 1,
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

/// Shows what is known already, from the last visit. Returns false if that's
/// nothing.
pub fn show(app: &App, ctx: &Ctx, id: Uuid) -> bool {
    let mut library = ctx.0.library.lock().unwrap();
    library.release();
    let number = library.range.start / PAGE_SIZE;
    let total = library.total as i32;
    match &library.list {
        Some(list) if list.parent.id == id && !library.from_top => {
            let list = list.clone();
            let Some(Slot::Loaded(items)) = library.pages.remove(&number) else {
                return false;
            };
            drop(library);
            show_list(app, ctx, list, number, ItemPage { items, total }, false);
        }
        _ => {
            let Some((parent, page)) = library.first_pages.get(&id).cloned() else {
                return false;
            };
            drop(library);
            show_list(app, ctx, List::new(parent), 0, page, true);
        }
    }
    true
}

pub async fn load(load: Load, client: Client, parent: Item) -> Result<()> {
    let (list, from_top, mut number) = {
        let library = load.ctx.0.library.lock().unwrap();
        match &library.list {
            Some(list) if list.parent.id == parent.id => {
                let number = library.range.start / PAGE_SIZE;
                (list.clone(), library.from_top, number)
            }
            _ => (List::new(parent), true, 0),
        }
    };
    if from_top {
        number = 0;
    }
    let page = list.fetch(&client, number).await?;

    let ctx = load.ctx.clone();
    load.ui(move |app| {
        if number == 0 && list == List::new(list.parent.clone()) {
            let mut library = ctx.0.library.lock().unwrap();
            library.insert_first_page(list.parent.clone(), page.clone());
        }
        let page = match from_top {
            true => Some(page),
            false => refresh(app, &ctx, &list, number, page),
        };
        if let Some(page) = page {
            show_list(app, &ctx, list, number, page, from_top);
        }
    });
    Ok(())
}

fn show_list(app: &App, ctx: &Ctx, list: List, number: usize, page: ItemPage, from_top: bool) {
    let state = app.global::<LibraryState>();
    state.set_title(list.parent.name.as_str().into());
    state.set_search(list.search.as_str().into());
    state.set_sort_index(list.sort as i32);
    state.set_letter(list.letter.as_str().into());
    state.set_total(page.total);
    if from_top {
        state.set_scroll(0.0);
    }
    state.set_cards(ModelRc::default());
    {
        let mut library = ctx.0.library.lock().unwrap();
        library.release();
        library.pages.clear();
        library.list = Some(list);
        library.total = page.total.max(0) as usize;
        library.pages.insert(number, Slot::Loaded(page.items));
        if from_top {
            library.range = 0..library.range.len();
            library.from_top = false;
        }
    }
    ctx.set_page(Page::Library);
    fill(app, ctx);
}

/// Updates the cards on the page. Gives `page` back if that's not enough, because
/// something was added or removed.
fn refresh(app: &App, ctx: &Ctx, list: &List, number: usize, page: ItemPage) -> Option<ItemPage> {
    let mut library = ctx.0.library.lock().unwrap();
    let same_items = match library.pages.get(&number) {
        Some(Slot::Loaded(old)) => {
            let ids = page.items.iter().map(|item| item.id);
            old.iter().map(|item| item.id).eq(ids)
        }
        _ => false,
    };
    if !same_items || library.list.as_ref() != Some(list) || library.total as i32 != page.total {
        return Some(page);
    }
    library.pages.insert(number, Slot::Loaded(page.items));
    let cards = app.global::<LibraryState>().get_cards();
    for row in 0..cards.row_count() {
        if let Some(old) = cards.row_data(row)
            && old.position as usize / PAGE_SIZE == number
            && let Some(item) = library.item(old.position as usize)
        {
            let card = Card {
                position: old.position,
                poster: old.poster.clone(),
                ..cards::card(item)
            };
            if card != old {
                cards.set_row_data(row, card);
            }
        }
    }
    None
}

/// Loads the first page of a library that isn't known yet.
pub async fn prefetch(ctx: &Ctx, client: &Client, parent: &Item) {
    if ctx.0.library.lock().unwrap().knows(parent.id) {
        return;
    }
    if let Ok(page) = List::new(parent.clone()).fetch(client, 0).await {
        let mut library = ctx.0.library.lock().unwrap();
        library.insert_first_page(parent.clone(), page);
    }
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
    let show = |_: &App, _: &Ctx| true;
    ctx.run(show, move |load_, client| load(load_, client, parent));
}

fn show_range(ctx: &Ctx, range: Range<usize>) {
    ctx.0.library.lock().unwrap().range = range;
    if let Some(app) = ctx.app() {
        fill(&app, ctx);
    }
}

/// Loads the pages in `range`, and stops loading others that were scrolled past.
fn load_pages(ctx: &Ctx, client: &Client, library: &mut Library, range: &Range<usize>) {
    let needed = page_numbers(range);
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
            memory::free_soon(app);
            if let Some(download) = library.downloads.remove(&position) {
                download.abort();
            }
        }
    }

    let width = images::pixels(app, cards::width(false));
    for position in missing {
        let item = library.item(position);
        cards.push(Card {
            position: position as i32,
            ..item.map(cards::card).unwrap_or_default()
        });
        let Some(image) = item.and_then(|item| item.poster.clone()) else {
            continue;
        };
        let (ctx_, client) = (ctx.clone(), client.clone());
        let task = ctx.rt().spawn(async move {
            let Some(picture) = ctx_.0.images.load(&client, &image, width).await else {
                return;
            };
            let app = ctx_.0.app.clone();
            let _ = app.upgrade_in_event_loop(move |app| {
                show_poster(&app, &ctx_, position, &image, picture);
            });
        });
        library.downloads.insert(position, task.abort_handle());
    }
}

fn show_poster(app: &App, ctx: &Ctx, position: usize, image: &ImageRef, picture: images::Picture) {
    let library = ctx.0.library.lock().unwrap();
    let item = library.item(position);
    // Another list may be there by now.
    if item.and_then(|item| item.poster.as_ref()) != Some(image) {
        return;
    }
    drop(library);
    let cards = app.global::<LibraryState>().get_cards();
    for row in 0..cards.row_count() {
        if let Some(mut card) = cards.row_data(row)
            && card.position as usize == position
        {
            card.poster = picture.into_image();
            cards.set_row_data(row, card);
            return;
        }
    }
}
