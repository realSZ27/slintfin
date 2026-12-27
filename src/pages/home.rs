use serde::{Deserialize, Serialize};
use slint::ComponentHandle;
use uuid::Uuid;

use super::{
    Ctx, Load,
    lists::{self, Row},
    profile,
};
use crate::jellyfin::{Client, CollectionType, Result};
use crate::{App, CardList, HomeState, Page, storage};

const ROW_LENGTH: i32 = 20;

/// What the page last showed. Also saved, so that the next start has something to
/// show right away.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Home {
    user: Uuid,
    rows: Vec<Row>,
}

/// Call after signing in.
pub fn restore(ctx: &Ctx, client: &Client) {
    let home = storage::load::<Home>(storage::HOME);
    let user = client.session().user_id;
    *ctx.0.home.lock().unwrap() = home.filter(|home| home.user == user);
}

pub fn forget(ctx: &Ctx) {
    *ctx.0.home.lock().unwrap() = None;
    storage::delete(storage::HOME);
}

pub fn release(app: &App, ctx: &Ctx) {
    lists::release(app, ctx, &[CardList::Home]);
}

/// Shows what is known already. Returns false if that's nothing.
pub fn show(app: &App, ctx: &Ctx) -> bool {
    let home = ctx.0.home.lock().unwrap();
    let Some(home) = &*home else { return false };
    lists::show_rows(app, ctx, CardList::Home, &home.rows);
    ctx.set_page(Page::Home);
    true
}

pub fn scroll_to_top(app: &App) {
    app.global::<HomeState>().set_scroll(0.0);
}

pub async fn load(load: Load, client: Client) -> Result<()> {
    let latest = async {
        let libraries = client.libraries().await?;
        let tasks: Vec<_> = libraries
            .iter()
            .filter(|library| {
                matches!(
                    library.collection_type,
                    Some(CollectionType::Movies | CollectionType::Tvshows)
                )
            })
            .map(|library| {
                let (client, id) = (client.clone(), library.id);
                let title = format!("Latest in {}", library.name);
                let items = tokio::spawn(async move { client.latest(id, ROW_LENGTH).await });
                (title, items)
            })
            .collect();
        let mut latest = Vec::new();
        for (title, items) in tasks {
            // The page is still useful without one of these rows.
            let items = items.await.ok().and_then(Result::ok).unwrap_or_default();
            latest.push((title, items));
        }
        Ok((libraries, latest))
    };
    let ((libraries, latest), watching, mut next_up) = tokio::try_join!(
        latest,
        client.continue_watching(ROW_LENGTH),
        client.next_up(None, ROW_LENGTH),
    )?;
    // Started episodes are in both.
    next_up.retain(|item| watching.iter().all(|other| other.id != item.id));

    let row = |title: &str, items| Row {
        title: title.to_string(),
        wide: true,
        items,
    };
    let mut rows = vec![
        row("Libraries", libraries),
        row("Continue watching", watching),
        row("Next up", next_up),
    ];
    rows.extend(latest.into_iter().map(|(title, items)| Row {
        title,
        wide: false,
        items,
    }));
    rows.retain(|row| !row.items.is_empty());

    let home = Home {
        user: client.session().user_id,
        rows,
    };
    let ctx = load.ctx.clone();
    load.ui(move |app| {
        let old = ctx.0.home.lock().unwrap().replace(home.clone());
        show(app, &ctx);
        if old.as_ref() != Some(&home) {
            ctx.rt()
                .spawn_blocking(move || storage::save(storage::HOME, &home));
        }
    });
    // The player needs to know the user, so this is one request less later.
    let _ = tokio::join!(profile::load_picture(&load, &client), client.user());
    Ok(())
}
