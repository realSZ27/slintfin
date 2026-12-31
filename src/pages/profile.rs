//! The profile page, and the picture in the menu of the home page.

use slint::{ComponentHandle, ModelRc, VecModel};

use super::{Ctx, Load, details::long_date};
use crate::jellyfin::{Client, Result};
use crate::{App, Fact, Page, ProfileState, locale};

/// The user changed.
pub fn show_name(app: &App, name: &str) {
    let state = app.global::<ProfileState>();
    state.set_name(name.into());
    let initial: String = name.chars().take(1).flat_map(char::to_uppercase).collect();
    state.set_initial(initial.into());
    state.set_picture(Default::default());
    state.set_facts(ModelRc::default());
}

/// Until then, the page has the initial of the name.
pub async fn load_picture(load: &Load, client: &Client) {
    let file = match client.user_image().await {
        Ok(Some(file)) => file,
        Ok(None) => return,
        Err(e) => return log::warn!("could not load the profile picture: {e}"),
    };
    if let Some(picture) = load.ctx.0.images.decode(file).await {
        load.ui(move |app| {
            app.global::<ProfileState>()
                .set_picture(picture.into_image());
        });
    }
}

/// With the facts from the last visit, if there was one.
pub fn show_page(_: &App, ctx: &Ctx) -> bool {
    ctx.set_page(Page::Profile);
    true
}

pub async fn load(load: Load, client: Client) -> Result<()> {
    let (user, (server, version)) = tokio::try_join!(client.current_user(), client.server_info())?;
    let session = client.session();
    let last_login = user.last_login.map(|time| {
        let time = time.with_timezone(&chrono::Local);
        let date = long_date(time.date_naive());
        format!("{date}, {}", locale::time_of_day(time))
    });
    let facts = [
        (
            "Role",
            Some(
                if user.is_admin {
                    "Administrator"
                } else {
                    "User"
                }
                .to_string(),
            ),
        ),
        ("Last sign-in", last_login),
        ("Server", Some(server)),
        ("Address", Some(session.server_url.clone())),
        ("Jellyfin version", Some(version)),
        (
            "Slintfin version",
            Some(env!("CARGO_PKG_VERSION").to_string()),
        ),
        ("This device", Some(session.device.name.clone())),
    ];
    let facts = facts.into_iter().filter_map(|(label, value)| {
        Some(Fact {
            label: label.into(),
            value: value.filter(|value| !value.is_empty())?.into(),
        })
    });
    let facts: Vec<_> = facts.collect();
    load.ui(move |app| {
        app.global::<ProfileState>()
            .set_facts(ModelRc::new(VecModel::from(facts)));
    });
    load_picture(&load, &client).await;
    Ok(())
}
