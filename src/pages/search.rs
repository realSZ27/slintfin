//! Searches in all libraries at once, while the user is typing.

use std::time::Duration;

use slint::ComponentHandle;

use super::{
    Ctx, Load,
    lists::{self, Row},
    request,
};
use crate::jellyfin::{Client, ItemKind, Result};
use crate::seerr::Summary;
use crate::{App, CardList, Page, SearchState};

/// How long to wait for the next letter.
const TYPING: Duration = Duration::from_millis(150);
/// The same for Seerr, which has to ask another server itself.
const TYPING_REQUESTS: Duration = Duration::from_millis(400);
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
    /// What isn't in the library, from Seerr.
    requests: Vec<Summary>,
    /// Seerr hasn't answered yet; until then, `requests` are from the text before.
    is_waiting: bool,
}

pub fn bind(app: &App, ctx: &Ctx) {
    app.global::<SearchState>().on_edited({
        let ctx = ctx.clone();
        move |text| {
            let text = text.trim().to_string();
            let search = ctx.0.search.lock().unwrap();
            let is_done = search.text == text && !search.is_waiting;
            drop(search);
            if is_done {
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
    lists::release(app, ctx, &[CardList::Search, CardList::Requests]);
}

/// Forgets the last search.
pub fn clear(app: &App, ctx: &Ctx) {
    *ctx.0.search.lock().unwrap() = Search::default();
    let state = app.global::<SearchState>();
    state.set_text(Default::default());
    state.set_nothing_found(false);
    state.set_requests_error(Default::default());
    state.set_scroll(0.0);
}

/// Something about a title from Seerr has changed.
pub fn update(ctx: &Ctx, title: &Summary) {
    let mut search = ctx.0.search.lock().unwrap();
    let old = search.requests.iter_mut().find(|old| old.id == title.id);
    if let Some(old) = old {
        old.state = title.state;
    }
}

pub fn show(app: &App, ctx: &Ctx) -> bool {
    let search = ctx.0.search.lock().unwrap();
    lists::show_rows(app, ctx, CardList::Search, &search.rows);
    request::show_cards(app, ctx, CardList::Requests, &search.requests);
    let found = !search.rows.is_empty() || !search.requests.is_empty();
    let nothing = !found && !search.is_waiting && !search.text.is_empty();
    app.global::<SearchState>().set_nothing_found(nothing);
    ctx.set_page(Page::Search);
    true
}

async fn find(load: Load, client: Client, text: String) -> Result<()> {
    let ctx = load.ctx.clone();
    let ask_seerr = !text.is_empty() && request::is_connected(&ctx);
    // The library comes first on the page, so it has to be there first, too.
    let (shown, wait) = tokio::sync::oneshot::channel();
    let library = async {
        let rows = find_items(&client, &text).await?;
        let (ctx, text) = (ctx.clone(), text.clone());
        load.ui(move |app| {
            let mut search = ctx.0.search.lock().unwrap();
            search.text = text;
            search.rows = rows;
            search.is_waiting = ask_seerr;
            if !ask_seerr {
                search.requests.clear();
            }
            drop(search);
            let state = app.global::<SearchState>();
            state.set_requests_error(Default::default());
            state.set_scroll(0.0);
            show(app, &ctx);
        });
        let _ = shown.send(());
        Ok(())
    };
    let requests = async {
        if !ask_seerr {
            return;
        }
        tokio::time::sleep(TYPING_REQUESTS).await;
        let text = &text;
        let find = |seerr: crate::seerr::Client| async move { seerr.search(text).await };
        let found = request::ask(&ctx, &client, find).await;
        if wait.await.is_err() {
            return;
        }
        let ctx = ctx.clone();
        load.ui(move |app| {
            if let Err(e) = &found {
                log::warn!("could not search with Seerr: {e}");
                let message = format!("Seerr can't be searched: {e}.");
                let state = app.global::<SearchState>();
                state.set_requests_error(message.into());
            }
            let mut search = ctx.0.search.lock().unwrap();
            search.requests = found.unwrap_or_default();
            search.is_waiting = false;
            drop(search);
            show(app, &ctx);
        });
    };
    tokio::join!(library, requests).0
}

/// What is in the library.
async fn find_items(client: &Client, text: &str) -> Result<Vec<Row>> {
    if text.is_empty() {
        return Ok(vec![]);
    }
    tokio::time::sleep(TYPING).await;
    let find = |i: usize| client.search(text, GROUPS[i].2, MAX_RESULTS);
    let found = tokio::try_join!(find(0), find(1), find(2), find(3), find(4), find(5))?;
    let found = [found.0, found.1, found.2, found.3, found.4, found.5];
    let rows = GROUPS.into_iter().zip(found);
    let rows = rows.filter(|(_, items)| !items.is_empty());
    let rows = rows.map(|((title, wide, _), items)| Row {
        title: title.to_string(),
        wide,
        items,
    });
    Ok(rows.collect())
}
