use slint::{ComponentHandle, Model, ModelRc, VecModel};

use super::{Load, cards, images, profile};
use crate::jellyfin::{Client, CollectionType, Item, Result};
use crate::{App, AppState, CardRow, HomeState, Page};

const ROW_LENGTH: i32 = 20;

struct Row {
    title: String,
    wide: bool,
    items: Vec<Item>,
}

pub fn release(app: &App) {
    app.global::<HomeState>().set_rows(ModelRc::default());
}

pub async fn load(load: Load, client: Client) -> Result<()> {
    // Libraries opened from here start without the last one's search.
    load.ctx.0.library.lock().unwrap().close();

    let (libraries, watching, mut next_up) = tokio::try_join!(
        client.libraries(),
        client.continue_watching(ROW_LENGTH),
        client.next_up(None, ROW_LENGTH),
    )?;
    // Started episodes are in both.
    next_up.retain(|item| watching.iter().all(|other| other.id != item.id));

    let latest: Vec<_> = libraries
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
    for (title, items) in latest {
        rows.push(Row {
            title,
            wide: false,
            // The page is still useful without one of these rows.
            items: items.await.ok().and_then(Result::ok).unwrap_or_default(),
        });
    }
    rows.retain(|row| !row.items.is_empty());

    let jobs = rows
        .iter()
        .enumerate()
        .flat_map(|(i, row)| {
            cards::image_jobs(&row.items, row.wide, 0, move |app| {
                let rows = app.global::<HomeState>().get_rows();
                rows.row_data(i).map(|row| row.cards)
            })
        })
        .collect();

    load.ui(move |app| {
        let rows = rows.iter().map(|row| CardRow {
            title: row.title.as_str().into(),
            wide: row.wide,
            cards: cards::model(&row.items),
        });
        app.global::<HomeState>()
            .set_rows(ModelRc::new(VecModel::from_iter(rows)));
        app.global::<AppState>().set_page(Page::Home);
    });
    tokio::join!(
        images::load_all(&load, &client, jobs),
        profile::load_picture(&load, &client),
    );
    Ok(())
}
