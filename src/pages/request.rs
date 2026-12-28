//! The page of a movie or show that isn't in the library, but can be requested with
//! Seerr. It is the details page with other buttons. Also connects to Seerr, from the
//! settings page.

use std::{collections::HashMap, sync::Arc};

use chrono::Datelike;
use slint::{ComponentHandle, ModelRc, SharedString};

use super::{
    Ctx, Load, cards,
    details::{self, fact, list_fact, long_date, model},
    images::{self, Source},
    lists,
};
use crate::jellyfin::{self, Client};
use crate::seerr::{self, Error, Id, Kind, State, Summary, Title};
use crate::{
    App, Card, CardList, DetailsState, Link, Page, RequestSeason, RequestState, SettingsState,
    storage,
};

const MAX_CAST: usize = 30;

/// Everything about Seerr that outlives a page.
pub struct Requests {
    /// `None` if the user has no Seerr, or isn't connected to it.
    client: Option<seerr::Client>,
    /// Titles from the search, and pages that were open before.
    known: HashMap<Id, Known>,
    shown: Option<Shown>,
}

struct Known {
    title: Arc<Title>,
    similar: Arc<Vec<Summary>>,
    scroll: f32,
}

/// What is on the page.
struct Shown {
    id: Id,
    title: Arc<Title>,
    /// Numbers of the seasons to request.
    seasons: Vec<i32>,
}

impl Default for Requests {
    fn default() -> Self {
        Requests {
            client: storage::load(storage::SEERR).map(seerr::Client::from_session),
            known: HashMap::new(),
            shown: None,
        }
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<RequestState>();
    state.on_request({
        let ctx = ctx.clone();
        move || {
            let shown = ctx.0.requests.lock().unwrap();
            let Some(shown) = &shown.shown else { return };
            let (id, seasons) = (shown.id, shown.seasons.clone());
            change(&ctx, id, move |client| {
                let seasons = seasons.clone();
                async move { client.request(id, &seasons).await }
            });
        }
    });
    state.on_cancel({
        let ctx = ctx.clone();
        move || {
            let shown = ctx.0.requests.lock().unwrap();
            let Some(shown) = &shown.shown else { return };
            let requests = shown.title.own_requests.clone();
            change(&ctx, shown.id, move |client| {
                let requests = requests.clone();
                async move {
                    for request in requests {
                        client.cancel(request).await?;
                    }
                    Ok(())
                }
            });
        }
    });
    state.on_select({
        let ctx = ctx.clone();
        move |number, selected| {
            let Some(app) = ctx.app() else { return };
            let mut requests = ctx.0.requests.lock().unwrap();
            let Some(shown) = &mut requests.shown else {
                return;
            };
            shown.seasons.retain(|season| *season != number);
            if selected {
                shown.seasons.push(number);
                shown.seasons.sort_unstable();
            }
            show_seasons(&app, shown);
        }
    });

    let state = app.global::<SettingsState>();
    let address = ctx.0.settings.lock().unwrap().seerr_address.clone();
    state.set_seerr_address(address.into());
    show_connection(app, ctx);
    state.on_connect_seerr({
        let ctx = ctx.clone();
        move |address, password| connect(&ctx, &address, &password)
    });
    state.on_disconnect_seerr({
        let ctx = ctx.clone();
        move || forget(&ctx)
    });
}

fn show_connection(app: &App, ctx: &Ctx) {
    let state = app.global::<SettingsState>();
    let requests = ctx.0.requests.lock().unwrap();
    let client = requests.client.as_ref();
    state.set_seerr_connected(client.is_some());
    state.set_seerr_user(
        client
            .map(|client| client.user_name.as_str().into())
            .unwrap_or_default(),
    );
}

fn connect(ctx: &Ctx, address: &str, password: &str) {
    let (Some(app), Some(jellyfin)) = (ctx.app(), ctx.client()) else {
        return;
    };
    let state = app.global::<SettingsState>();
    state.set_seerr_connecting(true);
    state.set_seerr_error(Default::default());
    let address = address.trim().to_string();
    let password = (!password.is_empty()).then(|| password.to_string());
    let ctx = ctx.clone();
    // Goes on if the user leaves the page.
    ctx.rt().clone().spawn(async move {
        let result = seerr::Client::connect(&address, &jellyfin, password.as_deref()).await;
        let app = ctx.0.app.clone();
        let _ = app.upgrade_in_event_loop(move |app| {
            let state = app.global::<SettingsState>();
            state.set_seerr_connecting(false);
            match result {
                // The user may have logged out by now.
                Ok(client) if ctx.client().is_some() => {
                    super::settings::change(&ctx, |settings| {
                        settings.seerr_address = client.url().to_string();
                    });
                    state.set_seerr_address(client.url().into());
                    state.set_seerr_needs_password(false);
                    keep_client(&ctx, client);
                }
                Ok(_) => {}
                Err(e) => {
                    log::error!("could not connect to Seerr: {e}");
                    if let Error::NoQuickConnect(_) = e {
                        state.set_seerr_needs_password(true);
                    } else {
                        state.set_seerr_error(format!("Could not connect: {e}.").into());
                    }
                }
            }
            show_connection(&app, &ctx);
        });
    });
}

fn keep_client(ctx: &Ctx, client: seerr::Client) {
    storage::save(storage::SEERR, &client.session());
    ctx.0.requests.lock().unwrap().client = Some(client);
}

/// Signs out of Seerr.
pub fn forget(ctx: &Ctx) {
    storage::delete(storage::SEERR);
    let mut requests = ctx.0.requests.lock().unwrap();
    let client = requests.client.take();
    requests.known.clear();
    drop(requests);
    if let Some(client) = client {
        ctx.rt().spawn(client.sign_out());
    }
    if let Some(app) = ctx.app() {
        super::search::clear(&app, ctx);
        show_connection(&app, ctx);
    }
}

pub fn is_connected(ctx: &Ctx) -> bool {
    ctx.0.requests.lock().unwrap().client.is_some()
}

/// Asks Seerr something. Signs in again if the session is over.
pub async fn ask<T, F>(
    ctx: &Ctx,
    jellyfin: &Client,
    question: impl Fn(seerr::Client) -> F,
) -> seerr::Result<T>
where
    F: Future<Output = seerr::Result<T>>,
{
    let client = ctx.0.requests.lock().unwrap().client.clone();
    let client = client.ok_or(Error::SignedOut)?;
    match question(client.clone()).await {
        Err(Error::SignedOut) => {}
        answer => return answer,
    }
    log::info!("the session with Seerr is over, starting a new one");
    let client = seerr::Client::connect(client.url(), jellyfin, None).await;
    let client = client.map_err(|e| match e {
        Error::NoQuickConnect(reason) => {
            log::warn!("Quick Connect doesn't work: {reason}");
            Error::SignedOut
        }
        e => e,
    })?;
    // Unless the user has disconnected in the meantime.
    if is_connected(ctx) {
        keep_client(ctx, client.clone());
    }
    question(client).await
}

/// The cards for a list of titles.
pub fn show_cards(app: &App, ctx: &Ctx, list: CardList, titles: &[Summary]) {
    let mut requests = ctx.0.requests.lock().unwrap();
    for title in titles {
        // A page that was open knows more.
        requests.known.entry(title.id).or_insert_with(|| Known {
            title: Arc::new(Title::preview(title.clone())),
            similar: Arc::default(),
            scroll: 0.0,
        });
    }
    let cards = titles.iter().map(card).collect();
    drop(requests);
    let posters = titles.iter().map(|title| tmdb(&title.poster)).collect();
    lists::set(app, ctx, (list, 0), cards, posters, false);
}

fn card(title: &Summary) -> Card {
    let kind = match title.id.kind {
        Kind::Movie => "Movie",
        Kind::Show => "Show",
    };
    let state = match title.state {
        State::Pending | State::Requested => Some("Requested"),
        State::Partial => Some("Partly there"),
        State::Available => Some("In library"),
        State::Missing | State::Blocked => None,
    };
    let year = title.date.map(|date| date.year().to_string());
    let subtitle = cards::join([Some(kind.to_string()), year, state.map(String::from)]);
    Card {
        id: title.id.to_string().into(),
        title: title.name.as_str().into(),
        subtitle: subtitle.into(),
        ..Default::default()
    }
}

fn tmdb(path: &Option<String>) -> Option<Source> {
    path.clone().map(Source::Tmdb)
}

/// Shows what is known already. Returns false if that's nothing.
pub fn show(app: &App, ctx: &Ctx, id: Id, back: bool) -> bool {
    let requests = ctx.0.requests.lock().unwrap();
    let Some(known) = requests.known.get(&id) else {
        return false;
    };
    let scroll = if back { known.scroll } else { 0.0 };
    let (title, similar) = (known.title.clone(), known.similar.clone());
    drop(requests);
    fill(app, ctx, id, title, similar, scroll);
    true
}

pub async fn load(load: Load, client: Client, id: Id) -> jellyfin::Result<()> {
    let title = async {
        let title = ask(
            &load.ctx,
            &client,
            |seerr| async move { seerr.title(id).await },
        )
        .await;
        let ctx = load.ctx.clone();
        load.ui(move |app| match title {
            Ok(title) => update(app, &ctx, id, Some(title), None),
            Err(e) => ctx.show_error(&format!("Seerr: {e}")),
        });
    };
    let similar = async {
        let similar = ask(&load.ctx, &client, |seerr| async move {
            seerr.similar(id).await
        });
        let similar = similar.await;
        similar.inspect_err(|e| log::warn!("could not load similar titles: {e}"))
    };
    let (_, similar) = tokio::join!(title, similar);
    let ctx = load.ctx.clone();
    load.ui(move |app| update(app, &ctx, id, None, similar.ok()));
    Ok(())
}

/// Shows and remembers what Seerr has answered.
fn update(app: &App, ctx: &Ctx, id: Id, title: Option<Title>, similar: Option<Vec<Summary>>) {
    if let Some(title) = &title {
        // For when the user goes back.
        super::search::update(ctx, &title.summary);
    }
    let mut requests = ctx.0.requests.lock().unwrap();
    match (requests.known.get_mut(&id), title) {
        (Some(known), title) => {
            if let Some(title) = title {
                known.title = Arc::new(title);
            }
            if let Some(similar) = similar {
                known.similar = Arc::new(similar);
            }
        }
        (None, Some(title)) => {
            let known = Known {
                title: Arc::new(title),
                similar: Arc::new(similar.unwrap_or_default()),
                scroll: 0.0,
            };
            requests.known.insert(id, known);
        }
        // The title could not be loaded, so there is no page for these.
        (None, None) => return,
    }
    let known = &requests.known[&id];
    let (title, similar) = (known.title.clone(), known.similar.clone());
    drop(requests);
    fill(app, ctx, id, title, similar, 0.0);
}

/// Changes something in Seerr, and then shows what came out of it.
fn change<F>(ctx: &Ctx, id: Id, change: impl Fn(seerr::Client) -> F + Send + Sync + 'static)
where
    F: Future<Output = seerr::Result<()>> + Send,
{
    let (Some(app), Some(client)) = (ctx.app(), ctx.client()) else {
        return;
    };
    let state = app.global::<RequestState>();
    state.set_busy(true);
    state.set_error(Default::default());
    let load = ctx.current_load();
    ctx.rt().spawn(async move {
        let ctx = load.ctx.clone();
        let result = ask(&ctx, &client, change).await;
        // Even after an error: maybe somebody else was faster.
        let title = ask(&ctx, &client, |seerr| async move { seerr.title(id).await }).await;
        load.ui(move |app| {
            if let Ok(title) = title {
                update(app, &ctx, id, Some(title), None);
            }
            let state = app.global::<RequestState>();
            state.set_busy(false);
            if let Err(e) = result {
                log::error!("could not change the request: {e}");
                state.set_error(format!("Seerr: {e}.").into());
            }
        });
    });
}

/// Remembers where the page was scrolled to. Call before leaving it.
pub fn save_scroll(app: &App, ctx: &Ctx) {
    let mut requests = ctx.0.requests.lock().unwrap();
    let id = requests.shown.as_ref().map(|shown| shown.id);
    if let Some(known) = id.and_then(|id| requests.known.get_mut(&id)) {
        known.scroll = app.global::<DetailsState>().get_scroll();
    }
}

/// Leaves the details page to something else.
pub fn release(app: &App, ctx: &Ctx) {
    ctx.0.requests.lock().unwrap().shown = None;
    let state = app.global::<RequestState>();
    state.set_label(Default::default());
    state.set_status(Default::default());
    state.set_error(Default::default());
    state.set_library_id(Default::default());
    state.set_can_cancel(false);
    state.set_busy(false);
    state.set_seasons(ModelRc::default());
}

fn fill(app: &App, ctx: &Ctx, id: Id, title: Arc<Title>, similar: Arc<Vec<Summary>>, scroll: f32) {
    let old = ctx.0.requests.lock().unwrap().shown.take();
    let old = old.filter(|old| old.id == id);
    let state = app.global::<DetailsState>();
    if old.is_none() {
        // There may be another item, or another title, on the page.
        details::release(app, ctx);
        state.set_poster_ratio(if title.summary.poster.is_some() {
            1.5
        } else {
            0.0
        });
    }
    let summary = &title.summary;
    show_text(app, &title);
    let old_summary = old.as_ref().map(|old| &old.title.summary);
    if old_summary.map(|old| &old.poster) != Some(&summary.poster)
        && let Some(poster) = tmdb(&summary.poster)
    {
        // The one on the card that was clicked will do for the moment.
        let small = lists::loaded_image(app, ctx, &poster);
        state.set_poster(small.unwrap_or_default());
        state.set_poster_ratio(1.5);
        let show = |state: DetailsState, image| state.set_poster(image);
        show_picture(app, ctx, id, poster, details::POSTER_WIDTH, show);
    }
    if old_summary.map(|old| &old.backdrop) != Some(&summary.backdrop)
        && let Some(backdrop) = tmdb(&summary.backdrop)
    {
        let show = |state: DetailsState, image| state.set_backdrop(image);
        show_picture(app, ctx, id, backdrop, details::BACKDROP_WIDTH, show);
    }

    let cast = &title.cast[..title.cast.len().min(MAX_CAST)];
    let photos = cast.iter().map(|person| tmdb(&person.photo)).collect();
    let people = cast.iter().map(|person| Card {
        title: person.name.as_str().into(),
        subtitle: person.role.as_str().into(),
        ..Default::default()
    });
    lists::set(
        app,
        ctx,
        (CardList::Cast, 0),
        people.collect(),
        photos,
        false,
    );
    show_cards(app, ctx, CardList::Similar, &similar);

    // By default everything. But keep what the user has picked, so that the rest isn't
    // selected after a request for some of them.
    let mut seasons = title.missing_seasons();
    if let Some(old) = &old {
        let known = old.title.missing_seasons();
        seasons.retain(|season| old.seasons.contains(season) || !known.contains(season));
    }
    let is_new = old.is_none();
    let shown = Shown { id, title, seasons };
    show_request(app, &shown);
    ctx.0.requests.lock().unwrap().shown = Some(shown);
    if is_new {
        state.set_scroll(scroll);
        // Creates the page anew, instead of changing the one of another title.
        state.set_current(model([SharedString::from(id.to_string())]));
    }
    ctx.set_page(Page::Details);
}

/// Loads an image for the page of `id`.
fn show_picture(
    app: &App,
    ctx: &Ctx,
    id: Id,
    image: Source,
    width: f32,
    show: fn(DetailsState, slint::Image),
) {
    let Some(client) = ctx.client() else { return };
    let (ctx, width) = (ctx.clone(), images::pixels(app, width));
    ctx.rt().clone().spawn(async move {
        let picture = ctx.0.images.load(&client, &image, width).await;
        let Some(picture) = picture else { return };
        let app = ctx.0.app.clone();
        let _ = app.upgrade_in_event_loop(move |app| {
            let requests = ctx.0.requests.lock().unwrap();
            if requests.shown.as_ref().is_some_and(|shown| shown.id == id) {
                show(app.global::<DetailsState>(), picture.into_image());
            }
        });
    });
}

fn show_text(app: &App, title: &Title) {
    let state = app.global::<DetailsState>();
    let summary = &title.summary;
    state.set_title(summary.name.as_str().into());
    let original = summary.original_name.as_str();
    let differs = original.to_lowercase() != summary.name.to_lowercase();
    state.set_original_title(if differs { original } else { "" }.into());
    state.set_tagline(title.tagline.as_str().into());
    state.set_overview(summary.overview.as_str().into());
    state.set_parents(ModelRc::default());

    let runtime = title.runtime.map(|minutes| {
        let seconds = minutes.unsigned_abs() * 60;
        cards::duration(std::time::Duration::from_secs(seconds))
    });
    let facts = [years(title), runtime];
    state.set_facts(model(facts.into_iter().flatten().map(SharedString::from)));
    let rating = summary.rating.map(|rating| format!("{rating:.1}"));
    state.set_rating(rating.unwrap_or_default().into());
    state.set_critic_rating(Default::default());

    let is_movie = summary.id.kind == Kind::Movie;
    let released = summary.date.filter(|_| is_movie).map(long_date);
    let (studio, studios) = if is_movie {
        ("Studio", "Studios")
    } else {
        ("Network", "Networks")
    };
    let info = [
        list_fact("Genre", "Genres", &title.genres),
        list_fact("Director", "Directors", &title.directors),
        list_fact("Creator", "Creators", &title.creators),
        list_fact(studio, studios, &title.studios),
        fact("Released", released),
    ];
    state.set_info(model(info.into_iter().flatten()));
    state.set_links(model(title.links.iter().map(|(name, url)| Link {
        label: (*name).into(),
        target: url.as_str().into(),
    })));
}

/// "2005", "2005 – 2009" or "2005 – present"
fn years(title: &Title) -> Option<String> {
    let start = title.summary.date?.year();
    let end = title.ended.map(|date| date.year());
    Some(match end {
        _ if title.continuing => format!("{start} – present"),
        Some(end) if end > start => format!("{start} – {end}"),
        _ => start.to_string(),
    })
}

fn show_request(app: &App, shown: &Shown) {
    let title = &shown.title;
    let state = app.global::<RequestState>();
    let status = match title.summary.state {
        State::Missing => "",
        State::Pending => "Waiting for approval",
        State::Requested => "Requested",
        State::Partial => "Partly in your library",
        State::Available => "In your library",
        State::Blocked => "Blocked in Seerr",
    };
    state.set_status(status.into());
    let library_id = title.library_id.map(|id| id.to_string());
    state.set_library_id(library_id.unwrap_or_default().into());
    state.set_can_cancel(!title.own_requests.is_empty());
    show_seasons(app, shown);
}

fn show_seasons(app: &App, shown: &Shown) {
    let title = &shown.title;
    let state = app.global::<RequestState>();
    let label = if title.can_request() {
        request_label(title, &shown.seasons)
    } else {
        String::new()
    };
    state.set_label(label.into());
    let is_empty = title.summary.id.kind == Kind::Show && shown.seasons.is_empty();
    state.set_can_request(!is_empty);
    let seasons = title.seasons.iter().map(|season| {
        let episodes = match season.episodes {
            1 => "1 episode".to_string(),
            count => format!("{count} episodes"),
        };
        let status = match season.state {
            State::Missing => "",
            State::Pending => "Waiting for approval",
            State::Requested => "Requested",
            State::Partial => "Partly in your library",
            State::Available => "In your library",
            State::Blocked => "Blocked",
        };
        RequestSeason {
            number: season.number,
            name: season.name.as_str().into(),
            details: cards::join([season.year.clone(), Some(episodes)]).into(),
            status: status.into(),
            can_select: title.choose_seasons && season.state == State::Missing,
            selected: shown.seasons.contains(&season.number),
        }
    });
    state.set_seasons(model(seasons));
}

/// What the button will do.
fn request_label(title: &Title, seasons: &[i32]) -> String {
    match seasons {
        // Movies, and shows that only have one.
        _ if title.seasons.len() < 2 => "Request".to_string(),
        [] => "Request".to_string(),
        [season] => format!("Request season {season}"),
        seasons if seasons.len() == title.seasons.len() => {
            format!("Request all {} seasons", seasons.len())
        }
        seasons => format!("Request {} seasons", seasons.len()),
    }
}
