//! Searches in all libraries at once, while the user is typing.

use std::time::Duration;

use slint::ComponentHandle;

use super::{
    Ctx, Load,
    lists::{self, Row},
};
use crate::jellyfin::{Client, ItemKind, Result};
use crate::{App, CardList, Page, SearchState};

/// How long to wait for the next letter.
const TYPING: Duration = Duration::from_millis(150);
const MAX_RESULTS: i32 = 24;

/// Title, whether the cards are wide, and what to look for.
const GROUPS: [(&str, bool, &[ItemKind]); 6] = [
    ("Movies", false, &[ItemKind::Movie]),
    ("Shows", false, &[ItemKind::Series]),
    ("Episodes", true, &[ItemKind::Episode]),
    ("Collections", false, &[ItemKind::BoxSet]),
    ("Playlists", false, &[ItemKind::Playlist]),
    ("Videos", true, &[ItemKind::Video, ItemKind::MusicVideo]),
];

/// The last search. Coming back to the page shows it again.
#[derive(Default)]
pub struct Search {
    text: String,
    rows: Vec<Row>,
}

pub fn bind(app: &App, ctx: &Ctx) {
    app.global::<SearchState>().on_edited({
        let ctx = ctx.clone();
        move |text| {
            let text = text.trim().to_string();
            if ctx.0.search.lock().unwrap().text == text {
                // Typed and deleted again: the results are still there.
                ctx.next_load();
                return;
            }
            let show = |_: &App, _: &Ctx| true;
            ctx.run(show, move |load, client| find(load, client, text));
        }
    });
}

pub fn release(app: &App, ctx: &Ctx) {
    lists::release(app, ctx, &[CardList::Search]);
}

/// Forgets the last search.
pub fn clear(app: &App, ctx: &Ctx) {
    *ctx.0.search.lock().unwrap() = Search::default();
    let state = app.global::<SearchState>();
    state.set_text(Default::default());
    state.set_nothing_found(false);
    state.set_scroll(0.0);
}

pub fn show(app: &App, ctx: &Ctx) -> bool {
    let search = ctx.0.search.lock().unwrap();
    lists::show_rows(app, ctx, CardList::Search, &search.rows);
    let nothing = search.rows.is_empty() && !search.text.is_empty();
    app.global::<SearchState>().set_nothing_found(nothing);
    ctx.set_page(Page::Search);
    true
}

async fn find(load: Load, client: Client, text: String) -> Result<()> {
    let mut rows = Vec::new();
    if !text.is_empty() {
        tokio::time::sleep(TYPING).await;
        let find = |i: usize| client.search(&text, GROUPS[i].2, MAX_RESULTS);
        let found = tokio::try_join!(find(0), find(1), find(2), find(3), find(4), find(5))?;
        let found = [found.0, found.1, found.2, found.3, found.4, found.5];
        for ((title, wide, _), items) in GROUPS.into_iter().zip(found) {
            if !items.is_empty() {
                rows.push(Row {
                    title: title.to_string(),
                    wide,
                    items,
                });
            }
        }
    }
    let ctx = load.ctx.clone();
    load.ui(move |app| {
        *ctx.0.search.lock().unwrap() = Search { text, rows };
        app.global::<SearchState>().set_scroll(0.0);
        show(app, &ctx);
    });
    Ok(())
}
