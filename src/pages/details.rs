//! The page of a movie, series, season or episode.

use chrono::{Datelike, NaiveDate};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use uuid::Uuid;

use super::{Ctx, Load, cards, images, load_item, tracks};
use crate::jellyfin::{
    Children, Client, Details, ImageRef, Item, ItemKind, MediaPage, MediaSource, Person, Result,
    Stream, StreamKind, Tracks,
};
use crate::{App, AppState, Card, DetailsState, Fact, Link, MediaInfo, Page, locale};

const MAX_CAST: usize = 30;
/// Length of the rows with other episodes and similar titles.
const MAX_MORE: usize = 24;

/// The item on the page.
pub struct Shown {
    item: Item,
    sources: Vec<MediaSource>,
    /// The selection.
    tracks: Tracks,
}

impl Ctx {
    fn shown_id(&self) -> Option<Uuid> {
        let shown = self.0.details.lock().unwrap();
        shown.as_ref().map(|shown| shown.item.id)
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
            ctx.run(false, move |load, client| async move {
                client.set_played(id, played).await?;
                load_item(load, client, id).await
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
                    Ok(data) => load.ui(move |app| {
                        app.global::<DetailsState>().set_favorite(data.favorite);
                    }),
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
            if let Some(source) = shown.sources.get(version as usize) {
                let tracks = tracks::initial(&ctx, &shown.item, source);
                show_version(&app, source, &tracks);
                tracks::pick(&ctx, &shown.item, source, &tracks, &tracks);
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

pub fn release(app: &App) {
    let state = app.global::<DetailsState>();
    state.set_poster(Default::default());
    state.set_backdrop(Default::default());
    state.set_children(ModelRc::default());
    state.set_more_episodes(ModelRc::default());
    state.set_similar(ModelRc::default());
    state.set_cast(ModelRc::default());
}

pub async fn load(load: Load, client: Client, page: MediaPage) -> Result<()> {
    let MediaPage {
        item,
        details,
        mut cast,
        children,
    } = page;
    cast.truncate(MAX_CAST);

    let target = play_target(&client, &item, &children).await?;
    let (children_title, children_wide, children) = match children {
        Children::Seasons { seasons, .. } => ("Seasons", false, seasons),
        Children::Episodes(episodes) => ("Episodes", true, episodes),
        Children::None => ("", false, vec![]),
    };

    let mut jobs = Vec::new();
    let mut single = |image: &Option<ImageRef>, width, show: fn(DetailsState, slint::Image)| {
        jobs.extend(image.clone().map(|image| images::Job {
            image,
            width,
            show: Box::new(move |app: &App, image| show(app.global::<DetailsState>(), image)),
        }));
    };
    single(&item.poster, 400, |state, image| state.set_poster(image));
    single(&item.backdrop, 1280, |state, image| {
        state.set_backdrop(image)
    });
    jobs.extend(cards::image_jobs(&children, children_wide, 0, |app| {
        Some(app.global::<DetailsState>().get_children())
    }));
    let photos = cast.iter().map(|person| person.photo.clone());
    jobs.extend(cards::jobs(photos, 300, 0, |app| {
        Some(app.global::<DetailsState>().get_cast())
    }));

    let ctx = load.ctx.clone();
    let shown = item.clone();
    load.ui(move |app| {
        let item = shown;
        show_text(app, &item, &details);
        show_play_button(app, &item, target.as_ref());
        show_versions(app, &ctx, item, details.sources);

        let state = app.global::<DetailsState>();
        state.set_children_title(children_title.into());
        state.set_children_wide(children_wide);
        state.set_children(if children_wide {
            model(children.iter().map(episode_card))
        } else {
            model(children.iter().map(season_card))
        });
        state.set_cast(model(cast.iter().map(person_card)));
        app.global::<AppState>().set_page(Page::Details);
    });
    tokio::join!(
        images::load_all(&load, &client, jobs),
        load_more_episodes(&load, &client, &item),
        load_similar(&load, &client, &item),
    );
    Ok(())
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
    let list = |one: &str, many: &str, names: &[String]| {
        let label = if names.len() == 1 { one } else { many };
        fact(label, (!names.is_empty()).then(|| names.join(", ")))
    };
    let info = [
        list("Genre", "Genres", &item.genres),
        list("Director", "Directors", &details.directors),
        list("Writer", "Writers", &details.writers),
        list("Studio", "Studios", &details.studios),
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
fn show_versions(app: &App, ctx: &Ctx, item: Item, sources: Vec<MediaSource>) {
    let state = app.global::<DetailsState>();
    let version = tracks::picked(ctx, item.id)
        .and_then(|tracks| sources.iter().position(|source| source.id == tracks.source));
    let names = sources.iter().map(|source| source.name.as_str().into());
    state.set_versions(model(names));
    state.set_version_index(version.unwrap_or(0) as i32);
    let tracks = match sources.get(version.unwrap_or(0)) {
        Some(source) => {
            let tracks = tracks::initial(ctx, &item, source);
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
    };
    *ctx.0.details.lock().unwrap() = Some(Shown {
        item,
        sources,
        tracks,
    });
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
    let Some(source) = shown.sources.get(state.get_version_index() as usize) else {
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
    tracks::pick(ctx, &shown.item, source, &shown.tracks, &tracks);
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
            fact("Bitrate", source.bitrate.map(bitrate)),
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
            fact("Codec", stream.codec.as_ref().map(|c| c.to_uppercase())),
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
            fact("Bitrate", stream.bitrate.map(bitrate)),
            fact("Flags", (!flags.is_empty()).then(|| flags.join(", "))),
        ];
        block(title, facts)
    });
    std::iter::once(file).chain(streams).collect()
}

/// The rest of the season, below an episode. The page works without it, so
/// errors only leave it out.
async fn load_more_episodes(load: &Load, client: &Client, item: &Item) {
    let (ItemKind::Episode, Some(series), Some(season)) =
        (item.kind, item.series_id, item.season_id)
    else {
        return;
    };
    let episodes = match client.episodes(series, season).await {
        Ok(episodes) => episodes,
        Err(e) => return eprintln!("could not load more episodes: {e}"),
    };
    let episodes = neighbors(episodes, item.id);
    let title = match &item.season_name {
        Some(name) => format!("More from {name}"),
        None => "More episodes".to_string(),
    };
    let jobs = cards::image_jobs(&episodes, true, 0, |app| {
        Some(app.global::<DetailsState>().get_more_episodes())
    });
    load.ui(move |app| {
        let state = app.global::<DetailsState>();
        state.set_more_episodes_title(title.into());
        state.set_more_episodes(model(episodes.iter().map(episode_card)));
    });
    images::load_all(load, client, jobs).await;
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

async fn load_similar(load: &Load, client: &Client, item: &Item) {
    if !matches!(item.kind, ItemKind::Movie | ItemKind::Series) {
        return;
    }
    let items = match client.similar(item.id, MAX_MORE as i32).await {
        Ok(items) => items,
        Err(e) => return eprintln!("could not load similar titles: {e}"),
    };
    let jobs = cards::image_jobs(&items, false, 0, |app| {
        Some(app.global::<DetailsState>().get_similar())
    });
    load.ui(move |app| {
        app.global::<DetailsState>()
            .set_similar(cards::model(&items));
    });
    images::load_all(load, client, jobs).await;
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

fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from_iter(items))
}

fn fact(label: &str, value: Option<String>) -> Option<Fact> {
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

fn bitrate(bits: i32) -> String {
    match bits as f64 / 1000.0 {
        kilobits if kilobits < 1000.0 => format!("{kilobits:.0} kbit/s"),
        kilobits => format!("{:.1} Mbit/s", kilobits / 1000.0),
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
        assert_eq!(bitrate(4_173_408), "4.2 Mbit/s");
        assert_eq!(bitrate(128_000), "128 kbit/s");
        assert_eq!(file_size(3_759_350_236), "3.8 GB");
        let date = NaiveDate::from_ymd_opt(2005, 10, 8).unwrap();
        assert_eq!(long_date(date), "8 October 2005");
    }
}
