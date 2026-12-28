//! The page of a movie, series, season or episode.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use chrono::{Datelike, NaiveDate};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use super::{Ctx, Load, cards, images, images::Source, lists, load_item, request, tracks};
use crate::jellyfin::{
    Children, Client, Details, ImageRef, Item, ItemKind, MediaPage, MediaSource, Person, Result,
    Stream, StreamKind, Tracks,
};
use crate::{App, Card, CardList, DetailsState, Fact, Link, MediaInfo, Page, locale, units};

/// Same as in `ui/pages/details.slint`.
pub const POSTER_WIDTH: f32 = 180.0;
/// It's behind a dark gradient, so it doesn't have to be sharp.
pub const BACKDROP_WIDTH: f32 = 720.0;
const MAX_CAST: usize = 30;
/// Length of the rows with other episodes and similar titles.
const MAX_MORE: usize = 24;

/// A page that was just loaded, for example because the mouse was on its card,
/// doesn't have to load again.
const FRESH: Duration = Duration::from_secs(10);
const MAX_PAGES: usize = 50;

/// Everything on the page.
#[derive(Clone, PartialEq)]
pub struct Data {
    page: MediaPage,
    /// What the play button starts.
    target: Option<Item>,
    /// The rest of the season, for an episode.
    more: Vec<Item>,
    similar: Vec<Item>,
}

/// Pages that were open before. They show at once, and update once the server
/// has answered.
#[derive(Default)]
pub struct Pages(HashMap<Uuid, Entry>);

struct Entry {
    data: Arc<Data>,
    scroll: f32,
    used: Instant,
    /// `None` when something has changed since.
    loaded: Option<Instant>,
}

/// The item on the page.
pub struct Shown {
    data: Arc<Data>,
    /// The selection.
    tracks: Tracks,
}

impl Shown {
    fn item(&self) -> &Item {
        &self.data.page.item
    }

    fn sources(&self) -> &[MediaSource] {
        &self.data.page.details.sources
    }

    fn id(&self) -> Uuid {
        self.item().id
    }
}

impl Pages {
    pub fn item(&self, id: Uuid) -> Option<&Item> {
        Some(&self.0.get(&id)?.data.page.item)
    }

    pub fn sources(&self, id: Uuid) -> Option<&[MediaSource]> {
        Some(&self.0.get(&id)?.data.page.details.sources)
    }

    pub fn is_fresh(&self, id: Uuid) -> bool {
        let loaded = self.0.get(&id).and_then(|entry| entry.loaded);
        loaded.is_some_and(|loaded| loaded.elapsed() < FRESH)
    }

    /// Call when the user has watched something, or changed anything.
    pub fn outdate(&mut self) {
        for entry in self.0.values_mut() {
            entry.loaded = None;
        }
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    fn insert(&mut self, data: Arc<Data>, loaded: Option<Instant>) {
        let (id, used) = (data.page.item.id, Instant::now());
        let scroll = self.0.get(&id).map_or(0.0, |entry| entry.scroll);
        let entry = Entry {
            data,
            scroll,
            used,
            loaded,
        };
        self.0.insert(id, entry);
        if self.0.len() > MAX_PAGES {
            let oldest = self.0.iter().min_by_key(|(_, entry)| entry.used);
            if let Some(id) = oldest.map(|(id, _)| *id) {
                self.0.remove(&id);
            }
        }
    }
}

impl Ctx {
    fn shown_id(&self) -> Option<Uuid> {
        self.0.details.lock().unwrap().as_ref().map(Shown::id)
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<DetailsState>();
    state.on_set_played({
        let ctx = ctx.clone();
        move |played| {
            let Some(id) = ctx.shown_id() else { return };
            // Loads the page again: this also changes the play button, and the
            // episodes of a series.
            let known = ctx.known_item(id);
            let show = |_: &App, _: &Ctx| true;
            ctx.run(show, move |load, client| async move {
                client.set_played(id, played).await?;
                load.ctx.0.pages.lock().unwrap().outdate();
                load_item(load, client, id, known).await
            });
        }
    });
    state.on_set_favorite({
        let ctx = ctx.clone();
        move |favorite| {
            let Some(client) = ctx.client() else { return };
            let Some(id) = ctx.shown_id() else { return };
            let load = ctx.current_load();
            ctx.rt().spawn(async move {
                match client.set_favorite(id, favorite).await {
                    Ok(new) => {
                        let ctx = load.ctx.clone();
                        ctx.0.pages.lock().unwrap().outdate();
                        load.ui(move |app| {
                            update(app, &ctx, id, |data| data.page.item.user_data = new);
                        });
                    }
                    Err(e) => load.fail(e),
                }
            });
        }
    });
    state.on_version_selected({
        let ctx = ctx.clone();
        move || {
            let Some(app) = ctx.app() else { return };
            let version = app.global::<DetailsState>().get_version_index();
            let mut shown = ctx.0.details.lock().unwrap();
            let Some(shown) = &mut *shown else { return };
            if let Some(source) = shown.sources().get(version as usize) {
                let tracks = tracks::initial(&ctx, shown.item(), source);
                show_version(&app, source, &tracks);
                tracks::pick(&ctx, shown.item(), source, &tracks, &tracks);
                shown.tracks = tracks;
            }
        }
    });
    state.on_track_selected({
        let ctx = ctx.clone();
        move || {
            if let Some(app) = ctx.app() {
                pick_tracks(&app, &ctx);
            }
        }
    });
}

/// Empties everything that the pages of titles from Seerr don't fill.
pub fn release(app: &App, ctx: &Ctx) {
    request::release(app, ctx);
    let state = app.global::<DetailsState>();
    state.set_play_id(Default::default());
    state.set_can_resume(false);
    state.set_can_mark_played(false);
    state.set_can_favorite(false);
    state.set_media_info(ModelRc::default());
    state.set_current(ModelRc::default());
    state.set_poster(Default::default());
    state.set_backdrop(Default::default());
    let lists = [
        CardList::Children,
        CardList::MoreEpisodes,
        CardList::Similar,
        CardList::Cast,
    ];
    lists::release(app, ctx, &lists);
    *ctx.0.details.lock().unwrap() = None;
}

/// Remembers where the page was scrolled to. Call before leaving it.
pub fn save_scroll(app: &App, ctx: &Ctx) {
    if let Some(id) = ctx.shown_id()
        && let Some(entry) = ctx.0.pages.lock().unwrap().0.get_mut(&id)
    {
        entry.scroll = app.global::<DetailsState>().get_scroll();
    }
}

/// Shows what is known already: the last version of the page, or what the card of
/// the item knew. Returns false if that's nothing.
pub fn show(app: &App, ctx: &Ctx, id: Uuid, known: Option<&Item>, back: bool) -> bool {
    let mut pages = ctx.0.pages.lock().unwrap();
    let (data, scroll) = if let Some(entry) = pages.0.get_mut(&id) {
        entry.used = Instant::now();
        (entry.data.clone(), if back { entry.scroll } else { 0.0 })
    } else if let Some(item) = known {
        (Arc::new(Data::preview(item)), 0.0)
    } else {
        return false;
    };
    drop(pages);
    fill(app, ctx, data, scroll);
    true
}

/// Everything on the page except for the rows that [`load_rows`] gets.
pub async fn fetch(client: &Client, mut page: MediaPage) -> Result<Data> {
    let target = play_target(client, &page.item, &page.children).await?;
    page.cast.truncate(MAX_CAST);
    Ok(Data {
        page,
        target,
        more: vec![],
        similar: vec![],
    })
}

/// Remembers what [`fetch`] got. Also shows it if that page is open.
pub fn store(app: &App, ctx: &Ctx, mut data: Data) {
    if let Some(old) = known(ctx, data.page.item.id) {
        data.more = old.more.clone();
        data.similar = old.similar.clone();
    }
    put(app, ctx, data, Some(Instant::now()));
}

/// Changes something about a page that is known already.
fn update(app: &App, ctx: &Ctx, id: Uuid, change: impl FnOnce(&mut Data)) {
    let Some(old) = known(ctx, id) else { return };
    let mut data = (*old).clone();
    change(&mut data);
    let pages = ctx.0.pages.lock().unwrap();
    let loaded = pages.0.get(&id).and_then(|entry| entry.loaded);
    drop(pages);
    put(app, ctx, data, loaded);
}

fn known(ctx: &Ctx, id: Uuid) -> Option<Arc<Data>> {
    if let Some(entry) = ctx.0.pages.lock().unwrap().0.get(&id) {
        return Some(entry.data.clone());
    }
    let shown = ctx.0.details.lock().unwrap();
    let shown = shown.as_ref().filter(|shown| shown.id() == id);
    shown.map(|shown| shown.data.clone())
}

fn put(app: &App, ctx: &Ctx, data: Data, loaded: Option<Instant>) {
    let (id, data) = (data.page.item.id, Arc::new(data));
    ctx.0.pages.lock().unwrap().insert(data.clone(), loaded);
    if ctx.shown_id() == Some(id) {
        fill(app, ctx, data, 0.0);
    }
}

pub async fn load(load: &Load, client: &Client, page: MediaPage) -> Result<()> {
    let data = fetch(client, page).await?;
    let ctx = load.ctx.clone();
    load.ui(move |app| {
        let id = data.page.item.id;
        store(app, &ctx, data);
        if ctx.shown_id() != Some(id) {
            show(app, &ctx, id, None, false);
        }
    });
    Ok(())
}

/// The rows below. The page works without them, so errors only leave them out.
pub async fn load_rows(load: &Load, client: &Client, item: &Item) {
    let (more, similar) = tokio::join!(more_episodes(client, item), similar(client, item));
    if more.is_none() && similar.is_none() {
        return;
    }
    let (ctx, id) = (load.ctx.clone(), item.id);
    load.ui(move |app| {
        update(app, &ctx, id, |data| {
            data.more = more.unwrap_or_else(|| std::mem::take(&mut data.more));
            data.similar = similar.unwrap_or_else(|| std::mem::take(&mut data.similar));
        });
    });
}

impl Data {
    /// The page as far as its card in a list knows it.
    fn preview(item: &Item) -> Self {
        Data {
            page: MediaPage {
                item: item.clone(),
                details: Details::default(),
                cast: vec![],
                children: Children::None,
            },
            target: cards::is_video(item.kind).then(|| item.clone()),
            more: vec![],
            similar: vec![],
        }
    }
}

/// Puts everything on the page that isn't there yet.
fn fill(app: &App, ctx: &Ctx, data: Arc<Data>, scroll: f32) {
    let old = ctx.0.details.lock().unwrap().take();
    let item = &data.page.item;
    let old = old.filter(|old| old.id() == item.id);
    if let Some(old) = &old
        && old.data == data
    {
        *ctx.0.details.lock().unwrap() = Some(Shown {
            data,
            tracks: old.tracks.clone(),
        });
        return;
    }
    request::release(app, ctx);
    let state = app.global::<DetailsState>();
    show_text(app, item, &data.page.details);
    show_play_button(app, item, data.target.as_ref());
    let sources = &data.page.details.sources;
    let tracks = match &old {
        Some(old) if old.sources() == sources => old.tracks.clone(),
        _ => show_versions(app, ctx, item, sources),
    };

    let old_item = old.as_ref().map(Shown::item);
    if old_item.map(|item| &item.poster) != Some(&item.poster) {
        // Reserves the space until the image is there.
        let ratio = match (&item.poster, item.kind) {
            (None, _) => 0.0,
            (_, ItemKind::Episode | ItemKind::Video) => 9.0 / 16.0,
            _ => 1.5,
        };
        state.set_poster_ratio(ratio);
        // The one on the card that was clicked will do for the moment.
        let small = item.poster.as_ref();
        let small = small.and_then(|image| lists::loaded_image(app, ctx, &image.into()));
        state.set_poster(small.unwrap_or_default());
        show_picture(
            app,
            ctx,
            &item.poster,
            POSTER_WIDTH,
            |item| &item.poster,
            |state, image| {
                let size = image.size();
                state.set_poster_ratio(size.height as f32 / size.width.max(1) as f32);
                state.set_poster(image);
            },
        );
    }
    if old_item.map(|item| &item.backdrop) != Some(&item.backdrop) {
        state.set_backdrop(Default::default());
        show_picture(
            app,
            ctx,
            &item.backdrop,
            BACKDROP_WIDTH,
            |item| &item.backdrop,
            |state, image| {
                state.set_backdrop(image);
            },
        );
    }

    let (title, wide, children): (_, _, &[Item]) = match &data.page.children {
        Children::Seasons { seasons, .. } => ("Seasons", false, seasons),
        Children::Episodes(episodes) => ("Episodes", true, episodes),
        Children::None => ("", false, &[]),
    };
    state.set_children_title(title.into());
    state.set_children_wide(wide);
    let card = if wide { episode_card } else { season_card };
    lists::show_items(app, ctx, CardList::Children, children, wide, card);
    let title = match &item.season_name {
        Some(name) => format!("More from {name}"),
        None => "More episodes".to_string(),
    };
    state.set_more_episodes_title(title.into());
    let more = CardList::MoreEpisodes;
    lists::show_items(app, ctx, more, &data.more, true, episode_card);
    lists::show_items(
        app,
        ctx,
        CardList::Similar,
        &data.similar,
        false,
        cards::card,
    );
    let cast = &data.page.cast;
    let photos = cast
        .iter()
        .map(|person| person.photo.as_ref().map(Source::from));
    let photos = photos.collect();
    let people = cast.iter().map(person_card).collect();
    lists::set(app, ctx, (CardList::Cast, 0), people, photos, false);

    if old.is_none() {
        state.set_scroll(scroll);
        // Creates the page anew, instead of changing the one of another item.
        state.set_current(model([SharedString::from(item.id.to_string())]));
    }
    *ctx.0.details.lock().unwrap() = Some(Shown { data, tracks });
    ctx.set_page(Page::Details);
}

/// Loads `image` and shows it, if by then `current` still gives the same one.
fn show_picture(
    app: &App,
    ctx: &Ctx,
    image: &Option<ImageRef>,
    width: f32,
    current: fn(&Item) -> &Option<ImageRef>,
    show: fn(DetailsState, slint::Image),
) {
    let (Some(image), Some(client)) = (image.clone(), ctx.client()) else {
        return;
    };
    let (ctx, width) = (ctx.clone(), images::pixels(app, width));
    ctx.rt().clone().spawn(async move {
        let picture = ctx.0.images.load(&client, &image, width).await;
        let Some(picture) = picture else { return };
        let app = ctx.0.app.clone();
        let _ = app.upgrade_in_event_loop(move |app| {
            let shown = ctx.0.details.lock().unwrap();
            let shown = shown.as_ref().map(|shown| current(shown.item()));
            if shown == Some(&Some(image)) {
                show(app.global::<DetailsState>(), picture.into_image());
            }
        });
    });
}

/// For [`fetch_pictures`]: how large those of a page are on this screen.
pub fn picture_widths(app: &App) -> [u32; 2] {
    [POSTER_WIDTH, BACKDROP_WIDTH].map(|width| images::pixels(app, width))
}

/// Downloads the large images of a page that will probably be opened.
pub async fn fetch_pictures(ctx: &Ctx, client: &Client, item: &Item, widths: [u32; 2]) {
    let fetch = async |image: &Option<ImageRef>, width| {
        if let Some(image) = image {
            ctx.0.images.fetch(client, image, width).await;
        }
    };
    tokio::join!(
        fetch(&item.poster, widths[0]),
        fetch(&item.backdrop, widths[1]),
    );
}

fn show_text(app: &App, item: &Item, details: &Details) {
    let state = app.global::<DetailsState>();
    state.set_title(item.name.as_str().into());
    let original = details.original_title.as_deref().unwrap_or_default();
    let differs = original.to_lowercase() != item.name.to_lowercase();
    state.set_original_title(if differs { original } else { "" }.into());
    state.set_tagline(details.tagline.clone().unwrap_or_default().into());
    state.set_overview(item.overview.clone().unwrap_or_default().into());

    let parent = |id: Option<Uuid>, name: &Option<String>| {
        Some(Link {
            label: name.as_ref()?.into(),
            target: id?.to_string().into(),
        })
    };
    let parents = [
        parent(item.series_id, &item.series_name),
        parent(item.season_id, &item.season_name),
    ];
    // A season may list itself as its season.
    let parents = parents.into_iter().flatten();
    let own_id = item.id.to_string();
    state.set_parents(model(parents.filter(|link| link.target != own_id.as_str())));

    let date = match item.kind {
        ItemKind::Episode => details.premiere.map(long_date),
        ItemKind::Series => years(item, details),
        _ => item.year.map(|year| year.to_string()),
    };
    let number = (item.kind == ItemKind::Episode)
        .then(|| cards::episode_number(item))
        .flatten();
    let facts = [
        number,
        date,
        item.runtime.map(cards::duration),
        item.official_rating.clone(),
        ends_at(item),
    ];
    let facts = facts.into_iter().flatten().map(SharedString::from);
    state.set_facts(model(facts));
    let rating = item.community_rating.map(|rating| format!("{rating:.1}"));
    state.set_rating(rating.unwrap_or_default().into());
    let critics = details.critic_rating.map(|r| format!("Critics {r:.0}%"));
    state.set_critic_rating(critics.unwrap_or_default().into());

    let released = (item.kind == ItemKind::Movie)
        .then_some(details.premiere)
        .flatten()
        .map(long_date);
    let info = [
        list_fact("Genre", "Genres", &item.genres),
        list_fact("Director", "Directors", &details.directors),
        list_fact("Writer", "Writers", &details.writers),
        list_fact("Studio", "Studios", &details.studios),
        fact("Released", released),
    ];
    state.set_info(model(info.into_iter().flatten()));
    state.set_links(model(details.links.iter().map(|link| Link {
        label: link.name.as_str().into(),
        target: link.url.as_str().into(),
    })));

    let has_played = matches!(item.kind, ItemKind::Series | ItemKind::Season);
    state.set_can_mark_played(has_played || cards::is_video(item.kind));
    state.set_played(item.user_data.played);
    state.set_can_favorite(true);
    state.set_favorite(item.user_data.favorite);
}

fn show_play_button(app: &App, item: &Item, target: Option<&Item>) {
    let (id, label, can_resume) = match target {
        Some(target) => {
            let started = !target.user_data.position.is_zero();
            let verb = if started { "Resume" } else { "Play" };
            // On a series or season, say which episode it will be.
            let number = (target.id != item.id)
                .then(|| cards::episode_number(target))
                .flatten();
            let label = match number {
                Some(number) => format!("{verb} {number}"),
                None => verb.to_string(),
            };
            (target.id.to_string(), label, started)
        }
        None => Default::default(),
    };
    let state = app.global::<DetailsState>();
    state.set_play_id(id.into());
    state.set_play_label(label.into());
    state.set_can_resume(can_resume);
}

/// Fills the track selection with what was picked last time, or the defaults.
fn show_versions(app: &App, ctx: &Ctx, item: &Item, sources: &[MediaSource]) -> Tracks {
    let state = app.global::<DetailsState>();
    let version = tracks::picked(ctx, item.id)
        .and_then(|tracks| sources.iter().position(|source| source.id == tracks.source));
    let names = sources.iter().map(|source| source.name.as_str().into());
    state.set_versions(model(names));
    state.set_version_index(version.unwrap_or(0) as i32);
    match sources.get(version.unwrap_or(0)) {
        Some(source) => {
            let tracks = tracks::initial(ctx, item, source);
            show_version(app, source, &tracks);
            tracks
        }
        None => {
            state.set_video(Default::default());
            state.set_audio_tracks(ModelRc::default());
            state.set_subtitle_tracks(ModelRc::default());
            state.set_media_info(ModelRc::default());
            Tracks::default()
        }
    }
}

fn show_version(app: &App, source: &MediaSource, tracks: &Tracks) {
    let state = app.global::<DetailsState>();
    let video = source.streams(StreamKind::Video).next();
    let video = video.map(|stream| stream.title.as_str());
    state.set_video(video.unwrap_or_default().into());

    let titles = |streams: &[&Stream]| -> Vec<SharedString> {
        let titles = streams.iter().map(|stream| stream.title.as_str().into());
        titles.collect()
    };
    let position = |streams: &[&Stream], index: Option<i32>| {
        streams
            .iter()
            .position(|stream| Some(stream.index) == index)
    };

    let audio = audio_choices(source);
    state.set_audio_tracks(model(titles(&audio)));
    state.set_audio_index(position(&audio, tracks.audio).unwrap_or(0) as i32);

    let subtitles: Vec<_> = source.streams(StreamKind::Subtitle).collect();
    let mut names = titles(&subtitles);
    if !names.is_empty() {
        names.insert(0, "Off".into());
    }
    state.set_subtitle_tracks(model(names));
    let index = position(&subtitles, tracks.subtitle).map_or(0, |i| i + 1);
    state.set_subtitle_index(index as i32);

    state.set_media_info(model(media_info(source)));
}

/// The player only knows the audio inside the file.
fn audio_choices(source: &MediaSource) -> Vec<&Stream> {
    let streams = source.streams(StreamKind::Audio);
    streams.filter(|stream| !stream.external).collect()
}

/// Keeps the selection for the player, and for coming back to the page.
fn pick_tracks(app: &App, ctx: &Ctx) {
    let state = app.global::<DetailsState>();
    let mut shown = ctx.0.details.lock().unwrap();
    let Some(shown) = &mut *shown else { return };
    let Some(source) = shown.sources().get(state.get_version_index() as usize) else {
        return;
    };
    let audio = audio_choices(source);
    let audio = audio.get(state.get_audio_index() as usize);
    // The first entry is "Off".
    let subtitle = usize::try_from(state.get_subtitle_index() - 1).ok();
    let subtitle = subtitle.and_then(|i| source.streams(StreamKind::Subtitle).nth(i));
    let tracks = Tracks {
        source: source.id.clone(),
        audio: audio.map(|stream| stream.index),
        subtitle: subtitle.map(|stream| stream.index),
    };
    tracks::pick(ctx, shown.item(), source, &shown.tracks, &tracks);
    shown.tracks = tracks;
}

fn media_info(source: &MediaSource) -> Vec<MediaInfo> {
    let block = |title: &str, facts: Vec<Option<Fact>>| MediaInfo {
        title: title.into(),
        facts: model(facts.into_iter().flatten()),
    };
    let file = block(
        "File",
        vec![
            fact("Container", source.container.clone()),
            fact("Size", source.size.map(file_size)),
            fact("Bitrate", source.bitrate.map(|b| units::bitrate(b.into()))),
        ],
    );
    let kinds = [StreamKind::Video, StreamKind::Audio, StreamKind::Subtitle];
    let streams = kinds.into_iter().flat_map(|kind| source.streams(kind));
    let streams = streams.map(|stream| {
        let title = match stream.kind {
            StreamKind::Video => "Video",
            StreamKind::Audio => "Audio",
            StreamKind::Subtitle => "Subtitles",
        };
        let flags = [
            stream.default.then_some("Default"),
            stream.forced.then_some("Forced"),
            stream.external.then_some("External"),
        ];
        let flags: Vec<_> = flags.into_iter().flatten().collect();
        let is_video = stream.kind == StreamKind::Video;
        let facts = vec![
            fact("Title", Some(stream.title.clone())),
            fact("Language", stream.language.clone()),
            fact("Codec", stream.codec.as_deref().map(units::codec)),
            fact("Profile", stream.profile.clone()),
            fact(
                "Resolution",
                stream
                    .size
                    .filter(|_| is_video)
                    .map(|(w, h)| format!("{w}×{h}")),
            ),
            fact("Frame rate", stream.frame_rate.map(frame_rate)),
            fact("Bit depth", stream.bit_depth.map(|b| format!("{b} bit"))),
            fact("Range", stream.range.clone().filter(|_| is_video)),
            fact("Channels", stream.layout.clone()),
            fact(
                "Sample rate",
                stream.sample_rate.map(|rate| format!("{rate} Hz")),
            ),
            fact("Bitrate", stream.bitrate.map(|b| units::bitrate(b.into()))),
            fact("Flags", (!flags.is_empty()).then(|| flags.join(", "))),
        ];
        block(title, facts)
    });
    std::iter::once(file).chain(streams).collect()
}

/// The rest of the season, below an episode.
async fn more_episodes(client: &Client, item: &Item) -> Option<Vec<Item>> {
    let (ItemKind::Episode, Some(series), Some(season)) =
        (item.kind, item.series_id, item.season_id)
    else {
        return None;
    };
    let episodes = client.episodes(series, season).await;
    let episodes = episodes.inspect_err(|e| log::warn!("could not load more episodes: {e}"));
    Some(neighbors(episodes.ok()?, item.id))
}

/// The episodes around `id`, mostly later ones. Some seasons have hundreds.
fn neighbors(mut episodes: Vec<Item>, id: Uuid) -> Vec<Item> {
    let Some(current) = episodes.iter().position(|episode| episode.id == id) else {
        episodes.truncate(MAX_MORE);
        return episodes;
    };
    episodes.remove(current);
    let last_start = episodes.len().saturating_sub(MAX_MORE);
    let start = current.saturating_sub(1).min(last_start);
    episodes.into_iter().skip(start).take(MAX_MORE).collect()
}

async fn similar(client: &Client, item: &Item) -> Option<Vec<Item>> {
    if !matches!(item.kind, ItemKind::Movie | ItemKind::Series) {
        return None;
    }
    let items = client.similar(item.id, MAX_MORE as i32).await;
    let items = items.inspect_err(|e| log::warn!("could not load similar titles: {e}"));
    items.ok()
}

/// What the play button on the page of `item` starts.
pub async fn play_target(
    client: &Client,
    item: &Item,
    children: &Children,
) -> Result<Option<Item>> {
    Ok(match children {
        Children::Seasons {
            next_up: Some(episode),
            ..
        } => Some(episode.clone()),
        Children::Seasons { seasons, .. } => first_episode(client, item.id, seasons).await?,
        Children::Episodes(episodes) => next_episode(episodes),
        Children::None => cards::is_video(item.kind).then(|| item.clone()),
    })
}

/// The episode in progress, or else the one after the last one watched.
fn next_episode(episodes: &[Item]) -> Option<Item> {
    let started = |episode: &&Item| !episode.user_data.position.is_zero();
    let unplayed = |episode: &&Item| !episode.user_data.played;
    let last_played = episodes
        .iter()
        .rposition(|episode| episode.user_data.played);
    let rest = &episodes[last_played.map_or(0, |i| i + 1)..];
    let next = (episodes.iter().find(started))
        .or_else(|| rest.first())
        .or_else(|| episodes.iter().find(unplayed));
    next.or(episodes.first()).cloned()
}

/// For when the server doesn't suggest an episode.
async fn first_episode(
    client: &Client,
    series_id: uuid::Uuid,
    seasons: &[Item],
) -> Result<Option<Item>> {
    // Season 0 holds the specials.
    let season = seasons.iter().find(|season| season.index != Some(0));
    match season.or(seasons.first()) {
        Some(season) => Ok(next_episode(&client.episodes(series_id, season.id).await?)),
        None => Ok(None),
    }
}

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from_iter(items))
}

/// Names, after a label that depends on how many there are.
pub fn list_fact(one: &str, many: &str, names: &[String]) -> Option<Fact> {
    let label = if names.len() == 1 { one } else { many };
    fact(label, (!names.is_empty()).then(|| names.join(", ")))
}

pub fn fact(label: &str, value: Option<String>) -> Option<Fact> {
    Some(Fact {
        label: label.into(),
        value: value?.into(),
    })
}

/// "18 October 2005"
pub fn long_date(date: NaiveDate) -> String {
    date.format("%-d %B %Y").to_string()
}

/// "2005", "2005 – 2009" or "2005 – present"
fn years(item: &Item, details: &Details) -> Option<String> {
    let start = item.year?;
    let end = details.end.map(|date| date.year());
    Some(match end {
        _ if details.continuing => format!("{start} – present"),
        Some(end) if end > start => format!("{start} – {end}"),
        _ => start.to_string(),
    })
}

/// When a video would be over if it started now.
fn ends_at(item: &Item) -> Option<String> {
    let runtime = item.runtime.filter(|_| cards::is_video(item.kind))?;
    let end = chrono::Local::now() + runtime.saturating_sub(item.user_data.position);
    Some(format!("Ends at {}", locale::time_of_day(end)))
}

fn file_size(bytes: i64) -> String {
    match bytes as f64 / 1e6 {
        megabytes if megabytes < 1000.0 => format!("{megabytes:.0} MB"),
        megabytes => format!("{:.1} GB", megabytes / 1000.0),
    }
}

/// "23.976 fps", but "25 fps"
fn frame_rate(rate: f32) -> String {
    let rate = format!("{rate:.3}");
    format!("{} fps", rate.trim_end_matches('0').trim_end_matches('.'))
}

/// For lists of one season, where the series name would only repeat the page.
fn episode_card(item: &Item) -> Card {
    let title = match item.index {
        Some(index) => format!("{index}. {}", item.name),
        None => item.name.clone(),
    };
    Card {
        title: title.into(),
        subtitle: item.runtime.map(cards::duration).unwrap_or_default().into(),
        title_link: Default::default(),
        ..cards::card(item)
    }
}

fn season_card(item: &Item) -> Card {
    let year = item.year.map(|year| year.to_string());
    Card {
        subtitle: year.unwrap_or_default().into(),
        subtitle_link: Default::default(),
        ..cards::card(item)
    }
}

fn person_card(person: &Person) -> Card {
    Card {
        title: person.name.as_str().into(),
        subtitle: person.role.clone().unwrap_or_default().into(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting() {
        assert_eq!(frame_rate(23.976025), "23.976 fps");
        assert_eq!(frame_rate(25.0), "25 fps");
        assert_eq!(frame_rate(100.0), "100 fps");
        assert_eq!(file_size(3_759_350_236), "3.8 GB");
        let date = NaiveDate::from_ymd_opt(2005, 10, 8).unwrap();
        assert_eq!(long_date(date), "8 October 2005");
    }
}
