//! Movies and shows. Everything about them comes from TMDB, through Seerr.

use chrono::NaiveDate;
use serde::Deserialize;
use uuid::Uuid;

use super::Rules;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Movie,
    Show,
}

impl Kind {
    /// What Seerr calls it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Movie => "movie",
            Kind::Show => "tv",
        }
    }
}

/// As text, it is "movie/603" or "tv/1399".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Id {
    pub kind: Kind,
    pub tmdb: i64,
}

impl Id {
    pub(super) fn path(self) -> String {
        format!("/{self}")
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.kind.name(), self.tmdb)
    }
}

impl std::str::FromStr for Id {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let (kind, tmdb) = text.split_once('/').ok_or(())?;
        let kind = match kind {
            "movie" => Kind::Movie,
            "tv" => Kind::Show,
            _ => return Err(()),
        };
        let tmdb = tmdb.parse().map_err(|_| ())?;
        Ok(Id { kind, tmdb })
    }
}

/// How far a request is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Missing,
    /// Waits for an admin.
    Pending,
    Requested,
    /// Some episodes, or some seasons, are in the library.
    Partial,
    Available,
    /// An admin doesn't want it.
    Blocked,
}

impl From<i32> for State {
    /// `MediaStatus` in Seerr.
    fn from(status: i32) -> Self {
        match status {
            2 => State::Pending,
            3 => State::Requested,
            4 => State::Partial,
            5 => State::Available,
            6 => State::Blocked,
            // Unknown, or deleted.
            _ => State::Missing,
        }
    }
}

/// What a list has about a title.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub id: Id,
    pub name: String,
    pub original_name: String,
    pub date: Option<NaiveDate>,
    pub overview: String,
    pub rating: Option<f64>,
    /// Paths on TMDB's image server.
    pub poster: Option<String>,
    pub backdrop: Option<String>,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Title {
    pub summary: Summary,
    pub tagline: String,
    /// In minutes.
    pub runtime: Option<i64>,
    pub ended: Option<NaiveDate>,
    pub continuing: bool,
    pub genres: Vec<String>,
    pub directors: Vec<String>,
    pub creators: Vec<String>,
    /// Or networks, for a show.
    pub studios: Vec<String>,
    /// Names and URLs.
    pub links: Vec<(&'static str, String)>,
    pub cast: Vec<Person>,
    pub seasons: Vec<Season>,
    /// Whether single seasons can be requested.
    pub choose_seasons: bool,
    /// The id in Jellyfin, if it is there.
    pub library_id: Option<Uuid>,
    /// Requests of this user that still wait for an admin.
    pub own_requests: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub name: String,
    pub role: String,
    pub photo: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Season {
    pub number: i32,
    pub name: String,
    pub episodes: i32,
    pub year: Option<String>,
    pub state: State,
}

impl Title {
    /// As far as a list knows it.
    pub fn preview(summary: Summary) -> Self {
        Title {
            summary,
            tagline: String::new(),
            runtime: None,
            ended: None,
            continuing: false,
            genres: vec![],
            directors: vec![],
            creators: vec![],
            studios: vec![],
            links: vec![],
            cast: vec![],
            seasons: vec![],
            choose_seasons: false,
            library_id: None,
            own_requests: vec![],
        }
    }

    pub(super) fn new(id: Id, details: Details, rules: Option<Rules>, user_id: i64) -> Self {
        let media = details.result.media_info.clone().unwrap_or_default();
        // Declined and completed ones don't count.
        let requests = media.requests.iter();
        let requests: Vec<_> = requests
            .filter(|request| !request.is_4k && !matches!(request.status, 3 | 5))
            .collect();
        let own_requests = requests.iter().filter(|request| {
            let user = request.requested_by.as_ref();
            request.status == 1 && user.is_some_and(|user| user.id == user_id)
        });
        let own_requests = own_requests.map(|request| request.id).collect();
        let specials = rules.is_some_and(|rules| rules.enable_special_episodes);
        let seasons = details.seasons.iter();
        let seasons = seasons
            .filter(|season| season.episode_count > 0 && (specials || season.season_number > 0));
        let seasons = seasons.map(|season| {
            let number = season.season_number;
            let known = media.seasons.iter();
            let known = known.filter(|other| other.season_number == number);
            let state = known.map(|other| other.status.into()).next();
            let request = requests.iter().find(|request| {
                let mut seasons = request.seasons.iter();
                seasons.any(|other| other.season_number == number)
            });
            Season {
                number,
                name: season.name.clone(),
                episodes: season.episode_count,
                year: season
                    .air_date
                    .as_deref()
                    .and_then(date)
                    .map(|date| date.format("%Y").to_string()),
                state: match (state.unwrap_or_default(), request) {
                    (State::Missing, Some(request)) if request.status == 1 => State::Pending,
                    (State::Missing, Some(_)) => State::Requested,
                    (state, _) => state,
                },
            }
        });
        let names = |list: Vec<Named>| list.into_iter().map(|named| named.name).collect();
        let imdb = details.external_ids.imdb_id.or(details.imdb_id);
        let imdb = imdb.filter(|id| !id.is_empty());
        let trailer = details.related_videos.into_iter();
        let mut trailer = trailer.filter(|video| video.kind.as_deref() == Some("Trailer"));
        let links = [
            trailer
                .find_map(|video| video.url)
                .filter(|url| url.starts_with("https://"))
                .map(|url| ("Trailer", url)),
            imdb.map(|imdb| ("IMDb", format!("https://www.imdb.com/title/{imdb}"))),
            Some(("TMDB", format!("https://www.themoviedb.org/{id}"))),
        ];
        let directors = details.credits.crew.into_iter();
        let directors = directors.filter(|person| person.job.as_deref() == Some("Director"));
        let studios = match id.kind {
            Kind::Movie => details.production_companies,
            Kind::Show => details.networks,
        };
        let runtime = details
            .runtime
            .or(details.episode_run_time.first().copied());
        Title {
            tagline: details.tagline.unwrap_or_default(),
            runtime: runtime.filter(|minutes| *minutes > 0),
            ended: details.last_air_date.as_deref().and_then(date),
            continuing: details.in_production,
            genres: names(details.genres),
            directors: directors.map(|person| person.name).collect::<Vec<String>>(),
            creators: names(details.created_by),
            studios: names(studios),
            links: links.into_iter().flatten().collect(),
            cast: details
                .credits
                .cast
                .into_iter()
                .map(|person| Person {
                    name: person.name,
                    role: person.character.unwrap_or_default(),
                    photo: person.profile_path,
                })
                .collect(),
            seasons: seasons.collect(),
            choose_seasons: rules.is_some_and(|rules| rules.partial_requests_enabled),
            library_id: media
                .jellyfin_media_id
                .and_then(|id| Uuid::parse_str(&id).ok()),
            own_requests,
            summary: details.result.summary(id),
        }
    }

    /// Numbers of the seasons that nobody has requested yet.
    pub fn missing_seasons(&self) -> Vec<i32> {
        let seasons = self.seasons.iter();
        let missing = seasons.filter(|season| season.state == State::Missing);
        missing.map(|season| season.number).collect()
    }

    pub fn can_request(&self) -> bool {
        match (self.summary.id.kind, self.summary.state) {
            (_, State::Blocked) => false,
            (Kind::Movie, state) => state == State::Missing,
            (Kind::Show, _) => !self.missing_seasons().is_empty(),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct Results {
    results: Vec<Listed>,
}

impl Results {
    /// What is in the library already, or blocked, is of no use here.
    pub fn missing(self) -> Vec<Summary> {
        let results = self.results.into_iter().filter_map(|listed| {
            let kind = match listed.media_type.as_deref()? {
                "movie" => Kind::Movie,
                "tv" => Kind::Show,
                // People and collections.
                _ => return None,
            };
            let tmdb = listed.result.id?;
            Some(listed.result.summary(Id { kind, tmdb }))
        });
        results
            .filter(|title| !matches!(title.state, State::Available | State::Blocked))
            .collect()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    media_type: Option<String>,
    #[serde(flatten)]
    result: MediaResult,
}

/// What movies and shows, in lists and on their own, have in common.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaResult {
    id: Option<i64>,
    #[serde(alias = "name")]
    title: Option<String>,
    #[serde(alias = "originalName")]
    original_title: Option<String>,
    #[serde(alias = "firstAirDate")]
    release_date: Option<String>,
    overview: Option<String>,
    vote_average: Option<f64>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    media_info: Option<MediaInfo>,
}

impl MediaResult {
    fn summary(self, id: Id) -> Summary {
        let state = self.media_info.map(|media| media.status.into());
        Summary {
            id,
            name: self.title.unwrap_or_default(),
            original_name: self.original_title.unwrap_or_default(),
            date: self.release_date.as_deref().and_then(date),
            overview: self.overview.unwrap_or_default(),
            // 0 means that nobody has voted.
            rating: self.vote_average.filter(|rating| *rating > 0.0),
            poster: self.poster_path,
            backdrop: self.backdrop_path,
            state: state.unwrap_or_default(),
        }
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MediaInfo {
    #[serde(default)]
    status: i32,
    jellyfin_media_id: Option<String>,
    #[serde(default)]
    seasons: Vec<SeasonStatus>,
    #[serde(default)]
    requests: Vec<Request>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeasonStatus {
    season_number: i32,
    status: i32,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: i64,
    /// `MediaRequestStatus` in Seerr: pending, approved, declined, failed, completed.
    status: i32,
    #[serde(default, rename = "is4k")]
    is_4k: bool,
    requested_by: Option<Requester>,
    #[serde(default)]
    seasons: Vec<SeasonStatus>,
}

#[derive(Clone, Deserialize)]
struct Requester {
    id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Details {
    #[serde(flatten)]
    result: MediaResult,
    tagline: Option<String>,
    runtime: Option<i64>,
    #[serde(default)]
    episode_run_time: Vec<i64>,
    last_air_date: Option<String>,
    #[serde(default)]
    in_production: bool,
    imdb_id: Option<String>,
    #[serde(default)]
    external_ids: ExternalIds,
    #[serde(default)]
    genres: Vec<Named>,
    #[serde(default)]
    created_by: Vec<Named>,
    #[serde(default)]
    production_companies: Vec<Named>,
    #[serde(default)]
    networks: Vec<Named>,
    #[serde(default)]
    credits: Credits,
    #[serde(default)]
    related_videos: Vec<Video>,
    #[serde(default)]
    seasons: Vec<SeasonDetails>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExternalIds {
    imdb_id: Option<String>,
}

#[derive(Deserialize)]
struct Named {
    name: String,
}

#[derive(Default, Deserialize)]
struct Credits {
    #[serde(default)]
    cast: Vec<Credit>,
    #[serde(default)]
    crew: Vec<Credit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Credit {
    name: String,
    character: Option<String>,
    job: Option<String>,
    profile_path: Option<String>,
}

#[derive(Deserialize)]
struct Video {
    url: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SeasonDetails {
    season_number: i32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    episode_count: i32,
    air_date: Option<String>,
}

/// Empty for what isn't released yet.
fn date(date: &str) -> Option<NaiveDate> {
    date.get(..10)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const SHOW: Id = Id {
        kind: Kind::Show,
        tmdb: 7,
    };

    #[test]
    fn ids() {
        assert_eq!("tv/7".parse(), Ok(SHOW));
        assert_eq!(SHOW.to_string(), "tv/7");
        for text in ["", "tv/", "person/7", "1b973cfe6708ac410e57be7c3d761cf6"] {
            assert_eq!(text.parse::<Id>(), Err(()));
        }
    }

    #[test]
    fn search_results() {
        let results: Results = serde_json::from_value(json!({ "results": [
            { "id": 1, "mediaType": "person", "name": "Somebody", "knownFor": [] },
            { "id": 2, "mediaType": "movie", "title": "A", "releaseDate": "", "voteAverage": 0 },
            { "id": 3, "mediaType": "movie", "title": "B", "mediaInfo": { "status": 5 } },
            { "id": 7, "mediaType": "tv", "name": "C", "originalName": "Ç",
              "firstAirDate": "2011-04-17", "mediaInfo": { "status": 3 } },
        ]}))
        .unwrap();
        let [movie, show] = &results.missing()[..] else {
            panic!("the person and the available movie should be missing")
        };
        assert_eq!(
            (movie.name.as_str(), movie.date, movie.rating),
            ("A", None, None)
        );
        assert_eq!((show.id, show.original_name.as_str()), (SHOW, "Ç"));
        assert_eq!(show.state, State::Requested);
    }

    #[test]
    fn seasons() {
        let season = |number: i32| json!({ "seasonNumber": number, "name": "", "episodeCount": 9 });
        let request = |id: i32, status: i32, user: i32, season: i32| {
            json!({ "id": id, "status": status, "is4k": false, "requestedBy": { "id": user },
                    "seasons": [{ "seasonNumber": season, "status": status }] })
        };
        let details = json!({
            "id": 7, "name": "C", "seasons": (0..=5).map(season).collect::<Vec<_>>(),
            "mediaInfo": {
                "status": 4,
                "jellyfinMediaId": "1b973cfe6708ac410e57be7c3d761cf6",
                "seasons": [{ "seasonNumber": 1, "status": 5 }, { "seasonNumber": 2, "status": 1 }],
                "requests": [request(1, 1, 42, 2), request(2, 2, 1, 3), request(3, 3, 42, 4)],
            },
        });
        let rules = Rules {
            partial_requests_enabled: true,
            enable_special_episodes: false,
        };
        let details = serde_json::from_value(details).unwrap();
        let title = Title::new(SHOW, details, Some(rules), 42);
        let states: Vec<_> = title.seasons.iter().map(|season| season.state).collect();
        assert_eq!(
            states,
            [
                State::Available,
                State::Pending,
                State::Requested,
                State::Missing,
                State::Missing
            ]
        );
        // The request for season 4 was declined.
        assert_eq!(title.missing_seasons(), [4, 5]);
        assert_eq!(title.own_requests, [1]);
        assert!(title.can_request() && title.library_id.is_some());
    }
}
