//! Remembers which audio and subtitles the user likes for a show.
//!
//! Episodes of one show rarely have the same tracks: the order changes, there
//! are more or fewer of them, and releases name them differently. So this keeps
//! what the picked track is like, and [`choose`] finds the most similar one.

use std::{cmp::Reverse, collections::HashMap, collections::HashSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Ctx;
use crate::jellyfin::{Client, Item, MediaSource, Result, Stream, StreamKind, Tracks};
use crate::{settings::RememberTracks, storage};

/// By user, then by series or season.
pub type Remembered = HashMap<Uuid, HashMap<Uuid, Preference>>;

/// What was picked. `None` leaves the choice to the server.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preference {
    audio: Option<Track>,
    subtitle: Option<Subtitle>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Subtitle {
    Off,
    Track(Track),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Track {
    language: String,
    role: Role,
    title: String,
    codec: Option<String>,
    external: bool,
    /// Among the tracks with the same language and role.
    position: usize,
}

/// What a track is for, as far as its title and flags tell.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Normal,
    /// Only translates signs, songs and foreign parts.
    Signs,
    /// Subtitles that follow the dub.
    Dub,
    /// For the hard of hearing, or audio for the blind.
    Accessible,
    Commentary,
}

/// The tracks picked for one item since the app started.
pub struct Picked {
    tracks: Tracks,
    /// Where the pick was remembered as well.
    group: Option<Uuid>,
}

/// The tracks to start `source` with, unless the user picks others.
pub fn initial(ctx: &Ctx, item: &Item, source: &MediaSource) -> Tracks {
    if let Some(picked) = picked(ctx, item.id)
        && picked.source == source.id
    {
        return picked;
    }
    match preference(ctx, item) {
        Some(preference) => choose(&preference, source),
        None => defaults(source),
    }
}

/// The tracks picked for this very item, including the version.
pub fn picked(ctx: &Ctx, id: Uuid) -> Option<Tracks> {
    let picked = ctx.0.picked.lock().unwrap();
    picked.get(&id).map(|picked| picked.tracks.clone())
}

/// The tracks to play an item with. `None` leaves the choice to the server.
pub async fn for_playback(ctx: &Ctx, client: &Client, id: Uuid) -> Result<Option<Tracks>> {
    if let Some(picked) = picked(ctx, id) {
        return Ok(Some(picked));
    }
    // Saves a request for those who never picked anything.
    if groups(ctx) == 0 {
        return Ok(None);
    }
    // The page of the video, where it was started, knows its tracks already.
    let known = {
        let pages = ctx.0.pages.lock().unwrap();
        let sources = pages.sources(id).filter(|sources| !sources.is_empty());
        pages.item(id).cloned().zip(sources.map(<[_]>::to_vec))
    };
    let (item, sources) = match known {
        Some(known) => known,
        None => client.item_with_sources(id).await?,
    };
    let preference = preference(ctx, &item);
    Ok(preference.and_then(|preference| Some(choose(&preference, sources.first()?))))
}

/// The user changed the tracks of `item` from `old` to `new`.
pub fn pick(ctx: &Ctx, item: &Item, source: &MediaSource, old: &Tracks, new: &Tracks) {
    let group = group(ctx, item);
    if let (Some(group), Some(client)) = (group, ctx.client()) {
        let user = client.session().user_id;
        let mut remembered = ctx.0.remembered.lock().unwrap();
        let shows = remembered.entry(user).or_default();
        let mut preference = shows.get(&group).cloned().unwrap_or_default();
        if update(&mut preference, source, old, new) {
            shows.insert(group, preference);
            storage::save(storage::TRACKS, &*remembered);
        }
    }
    let mut picked = ctx.0.picked.lock().unwrap();
    if group.is_some() {
        // The latest pick counts, not one made earlier for another episode.
        picked.retain(|_, picked| picked.group != group);
    }
    let tracks = new.clone();
    picked.insert(item.id, Picked { tracks, group });
}

/// The number of shows and seasons remembered for this user.
pub fn groups(ctx: &Ctx) -> usize {
    let Some(client) = ctx.client() else { return 0 };
    let remembered = ctx.0.remembered.lock().unwrap();
    remembered
        .get(&client.session().user_id)
        .map_or(0, HashMap::len)
}

pub fn forget(ctx: &Ctx) {
    let Some(client) = ctx.client() else { return };
    let mut remembered = ctx.0.remembered.lock().unwrap();
    remembered.remove(&client.session().user_id);
    storage::save(storage::TRACKS, &*remembered);
    ctx.0.picked.lock().unwrap().clear();
}

/// The series or season whose episodes share their tracks with `item`.
fn group(ctx: &Ctx, item: &Item) -> Option<Uuid> {
    match ctx.0.settings.lock().unwrap().remember_tracks {
        RememberTracks::Show => item.series_id,
        RememberTracks::Season => item.season_id,
        RememberTracks::Off => None,
    }
}

fn preference(ctx: &Ctx, item: &Item) -> Option<Preference> {
    let group = group(ctx, item)?;
    let user = ctx.client()?.session().user_id;
    let remembered = ctx.0.remembered.lock().unwrap();
    remembered.get(&user)?.get(&group).cloned()
}

fn defaults(source: &MediaSource) -> Tracks {
    Tracks {
        source: source.id.clone(),
        audio: source.default_audio,
        subtitle: source.default_subtitle,
    }
}

/// Keeps what differs between `old` and `new`. Returns whether anything does.
fn update(preference: &mut Preference, source: &MediaSource, old: &Tracks, new: &Tracks) -> bool {
    let describe = |kind, index: Option<i32>| {
        let streams = candidates(source, kind);
        let stream = streams.iter().find(|s| Some(s.index) == index)?;
        Some(Track::new(stream, &streams))
    };
    let before = preference.clone();
    if new.audio != old.audio {
        preference.audio = describe(StreamKind::Audio, new.audio);
    }
    if new.subtitle != old.subtitle {
        preference.subtitle = Some(match describe(StreamKind::Subtitle, new.subtitle) {
            Some(track) => Subtitle::Track(track),
            None => Subtitle::Off,
        });
    }
    *preference != before
}

fn choose(preference: &Preference, source: &MediaSource) -> Tracks {
    let find = |kind, wanted: &Track| best_match(&candidates(source, kind), wanted);
    let audio = preference.audio.as_ref();
    let audio = audio.and_then(|wanted| find(StreamKind::Audio, wanted));
    let subtitle = match &preference.subtitle {
        None => source.default_subtitle,
        Some(Subtitle::Off) => None,
        Some(Subtitle::Track(wanted)) => match find(StreamKind::Subtitle, wanted) {
            Some(index) => Some(index),
            // Who only wants signs would rather have nothing than everything.
            None if wanted.role == Role::Signs => None,
            None => source.default_subtitle,
        },
    };
    Tracks {
        source: source.id.clone(),
        audio: audio.or(source.default_audio),
        subtitle,
    }
}

/// The player can't play audio from another file.
fn candidates(source: &MediaSource, kind: StreamKind) -> Vec<&Stream> {
    let streams = source.streams(kind);
    streams
        .filter(|stream| kind != StreamKind::Audio || !stream.external)
        .collect()
}

fn best_match(streams: &[&Stream], wanted: &Track) -> Option<i32> {
    let is_special = |role| matches!(role, Role::Signs | Role::Commentary);
    streams
        .iter()
        .map(|stream| (stream.index, Track::new(stream, streams)))
        .filter(|(_, track)| track.language == wanted.language)
        // Nobody wants a commentary because the normal track is missing.
        .filter(|(_, track)| {
            track.role == wanted.role || !(is_special(track.role) || is_special(wanted.role))
        })
        // The first one of equals.
        .min_by_key(|(_, track)| {
            Reverse((
                track.role == wanted.role,
                track.role == Role::Normal,
                track.title == wanted.title,
                similarity(&track.title, &wanted.title),
                track.codec == wanted.codec,
                track.external == wanted.external,
                Reverse(track.position.abs_diff(wanted.position)),
            ))
        })
        .map(|(index, _)| index)
}

/// How many of the words are the same, in percent. Often it's the name of the
/// group that made the subtitles.
fn similarity(a: &str, b: &str) -> usize {
    let words = |text: &str| -> HashSet<String> {
        let words = text.split(|c: char| !c.is_alphanumeric());
        words
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let (a, b) = (words(a), words(b));
    let all = a.union(&b).count().max(1);
    a.intersection(&b).count() * 100 / all
}

impl Track {
    /// `streams` are all of the same kind in that file.
    fn new(stream: &Stream, streams: &[&Stream]) -> Self {
        let (language, role) = (language(stream), role(stream, streams));
        let same = |other: &&&Stream| self::language(other) == language;
        Track {
            position: streams
                .iter()
                .take_while(|other| other.index != stream.index)
                .filter(same)
                .filter(|other| self::role(other, streams) == role)
                .count(),
            title: stream.name.clone().unwrap_or_default(),
            codec: stream.codec.clone(),
            external: stream.external,
            language,
            role,
        }
    }
}

fn language(stream: &Stream) -> String {
    // Signs often have the language of the show, so that players select them
    // together with the dub.
    let title = stream.name.as_deref().unwrap_or_default();
    if stream.kind == StreamKind::Subtitle && title.to_lowercase().starts_with("english") {
        return "eng".to_string();
    }
    stream.language.clone().unwrap_or_default()
}

/// The title is more reliable than the flags.
fn role(stream: &Stream, streams: &[&Stream]) -> Role {
    if let Some(role) = titled_role(stream) {
        return role;
    }
    // Some files have the flag on the wrong track.
    let has_signs = || {
        streams.iter().any(|other| {
            language(other) == language(stream) && titled_role(other) == Some(Role::Signs)
        })
    };
    match () {
        _ if stream.hearing_impaired => Role::Accessible,
        _ if stream.forced && !has_signs() => Role::Signs,
        _ => Role::Normal,
    }
}

fn titled_role(stream: &Stream) -> Option<Role> {
    let title = stream.name.as_deref()?.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| title.contains(word));
    let is_audio = stream.kind == StreamKind::Audio;
    if has(&["comment", "director"]) {
        Some(Role::Commentary)
    } else if has(&["sdh", "[cc]", "(cc)", "descripti"]) {
        Some(Role::Accessible)
    } else if is_audio {
        None
    } else if has(&["full", "dialog"]) {
        Some(Role::Normal)
    } else if has(&["sign", "song", "s&s", "forced"]) {
        Some(Role::Signs)
    } else if has(&["dub", "for english audio"]) {
        Some(Role::Dub)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORCED: &str = "forced";

    /// Subtitles, given as language, title and flag.
    fn subtitles(streams: &[(&str, &str, &str)]) -> MediaSource {
        source(StreamKind::Subtitle, streams)
    }

    fn source(kind: StreamKind, streams: &[(&str, &str, &str)]) -> MediaSource {
        let streams = streams.iter().enumerate();
        let streams = streams.map(|(i, (language, name, flag))| Stream {
            language: Some(language.to_string()),
            name: Some(name.to_string()),
            forced: *flag == FORCED,
            ..Stream::new(i as i32 + 1, kind)
        });
        MediaSource {
            streams: streams.collect(),
            ..Default::default()
        }
    }

    /// Picks a subtitle in one episode, and returns the one for another.
    fn carry_over(
        from: &[(&str, &str, &str)],
        pick: i32,
        to: &[(&str, &str, &str)],
    ) -> Option<i32> {
        let mut preference = Preference::default();
        let picked = Tracks {
            subtitle: Some(pick),
            ..Default::default()
        };
        assert!(update(
            &mut preference,
            &subtitles(from),
            &Tracks::default(),
            &picked
        ));
        choose(&preference, &subtitles(to)).subtitle
    }

    // The titles are from real files.

    #[test]
    fn signs_stay_signs() {
        let full_first = [("eng", "English", ""), ("eng", "Signs/Songs", FORCED)];
        let signs_first = [("eng", "Signs/Songs", FORCED), ("eng", "English", "")];
        // The flag is on the wrong one.
        let wrong_flag = [("eng", "English", FORCED), ("eng", "Signs/Songs", "")];
        assert_eq!(carry_over(&full_first, 2, &signs_first), Some(1));
        assert_eq!(carry_over(&full_first, 1, &signs_first), Some(2));
        assert_eq!(carry_over(&full_first, 1, &wrong_flag), Some(1));
        assert_eq!(carry_over(&full_first, 2, &wrong_flag), Some(2));

        let other_group = [("eng", "S&S", FORCED), ("eng", "Dialog - ENG", "")];
        assert_eq!(carry_over(&full_first, 2, &other_group), Some(1));
        assert_eq!(carry_over(&full_first, 1, &other_group), Some(2));
        // Nothing instead of full subtitles.
        assert_eq!(carry_over(&full_first, 2, &[("eng", "", "")]), None);
    }

    #[test]
    fn wrong_language() {
        let wrong = [
            ("jpn", "English [Signs/Songs]", FORCED),
            ("eng", "English [Full] (Steins;Sub)", ""),
            ("eng", "English [Full] (Commie)", ""),
        ];
        let right = [("eng", "Signs/Songs", ""), ("eng", "English (WhyNot)", "")];
        assert_eq!(carry_over(&wrong, 1, &right), Some(1));
        assert_eq!(carry_over(&right, 1, &wrong), Some(1));
        assert_eq!(carry_over(&wrong, 3, &wrong), Some(3));
        assert_eq!(carry_over(&wrong, 3, &right), Some(2));
    }

    #[test]
    fn same_group() {
        let two = [
            ("eng", "(ToishY) Full Subs", ""),
            ("eng", "(ToishY) Signs & Songs", ""),
            ("eng", "(Tsundere) Full Subs", ""),
            ("eng", "(Tsundere) Signs & Songs", ""),
        ];
        let swapped = [
            ("eng", "Tsundere", ""),
            ("eng", "Signs [Tsundere]", ""),
            ("eng", "Signs [ToishY]", ""),
            ("eng", "ToishY", ""),
        ];
        assert_eq!(carry_over(&two, 1, &swapped), Some(4));
        assert_eq!(carry_over(&two, 4, &swapped), Some(2));
    }

    #[test]
    fn kinds_of_full_subtitles() {
        let all = [
            ("eng", "Forced", FORCED),
            ("eng", "", ""),
            ("eng", "Dubtitle", ""),
            ("eng", "SDH", ""),
        ];
        let fewer = [("eng", "SDH", ""), ("eng", "", "")];
        assert_eq!(carry_over(&all, 2, &fewer), Some(2));
        assert_eq!(carry_over(&all, 3, &fewer), Some(2));
        assert_eq!(carry_over(&all, 4, &fewer), Some(1));
        // Better than none.
        assert_eq!(carry_over(&all, 2, &[("eng", "SDH", "")]), Some(1));
        // Without titles, only the order is left.
        let untitled = [("eng", "", ""), ("eng", "", "")];
        assert_eq!(carry_over(&untitled, 2, &untitled), Some(2));
    }

    #[test]
    fn audio() {
        let first = source(
            StreamKind::Audio,
            &[
                ("eng", "", ""),
                ("jpn", "", ""),
                ("eng", "Commentary 2.0", ""),
            ],
        );
        let second = source(StreamKind::Audio, &[("jpn", "FLAC", ""), ("eng", "", "")]);
        let audio = |index| Tracks {
            audio: Some(index),
            ..Default::default()
        };
        let carry_over = |pick| {
            let mut preference = Preference::default();
            update(&mut preference, &first, &Tracks::default(), &audio(pick));
            choose(&preference, &second).audio
        };
        assert_eq!(carry_over(1), Some(2));
        assert_eq!(carry_over(2), Some(1));
        // There is no commentary: up to the server.
        assert_eq!(carry_over(3), None);
    }

    #[test]
    fn only_changes_are_kept() {
        let source = subtitles(&[("eng", "", ""), ("ger", "", "")]);
        let tracks = |subtitle| Tracks {
            subtitle,
            ..Default::default()
        };
        let mut preference = Preference::default();
        assert!(!update(
            &mut preference,
            &source,
            &tracks(Some(1)),
            &tracks(Some(1))
        ));
        assert_eq!(preference, Preference::default());
        assert!(update(
            &mut preference,
            &source,
            &tracks(Some(1)),
            &tracks(None)
        ));
        assert_eq!(preference.subtitle, Some(Subtitle::Off));
        assert_eq!(preference.audio, None);
        // It survives being saved.
        let json = serde_json::to_string(&preference).unwrap();
        assert_eq!(
            serde_json::from_str::<Preference>(&json).unwrap(),
            preference
        );
    }
}
