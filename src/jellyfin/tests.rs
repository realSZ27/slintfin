use std::time::Duration;

use jellyfin_api::models as dto;
use uuid::Uuid;

use super::{
    auth::candidate_urls,
    client::auth_header,
    models::{from_ticks, to_ticks},
    playback::mpv_track,
    preview::segments_from_dto,
    *,
};

fn device() -> Device {
    Device {
        id: "dev-1".into(),
        name: "Jörg's \"PC\"".into(),
    }
}

fn client() -> Client {
    Client::from_session(Session {
        server_url: "http://host/jf".into(),
        user_id: Uuid::nil(),
        user_name: "me".into(),
        access_token: "secret".into(),
        device: device(),
    })
    .unwrap()
}

#[test]
fn server_addresses() {
    assert_eq!(candidate_urls(" http://a:8096/ "), ["http://a:8096"]);
    assert_eq!(candidate_urls("a/jf"), ["https://a/jf", "http://a/jf"]);
    assert!(candidate_urls("  ").is_empty());
}

#[test]
fn auth_header_is_escaped() {
    let header = auth_header(&device(), Some("tok"));
    assert!(header.starts_with("MediaBrowser Client=\"slint-jellyfin\""));
    assert!(header.contains("Device=\"J%C3%B6rg%27s%20%22PC%22\""));
    assert!(header.ends_with("Token=\"tok\""));
}

#[test]
fn debug_output_hides_token() {
    assert!(!format!("{:?}", client()).contains("secret"));
}

#[test]
fn ticks() {
    let time = Duration::from_millis(1500);
    assert_eq!(to_ticks(time), 15_000_000);
    assert_eq!(from_ticks(15_000_000), time);
    assert_eq!(from_ticks(-1), Duration::ZERO);
}

#[test]
fn episode_title_and_fallback_images() {
    let (id, series) = (Uuid::new_v4(), Uuid::new_v4());
    let item = Item::from_dto(dto::BaseItemDto {
        id: Some(id),
        r#type: Some(ItemKind::Episode),
        name: Some(Some("Pilot".into())),
        series_id: Some(Some(series)),
        series_name: Some(Some("Show".into())),
        series_primary_image_tag: Some(Some("t".into())),
        index_number: Some(Some(2)),
        parent_index_number: Some(Some(1)),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(item.full_title(), "Show - S01E02 - Pilot");
    assert_eq!(item.poster.unwrap().item_id, series);
}

#[test]
fn stream_urls() {
    let mut source = dto::MediaSourceInfo {
        id: Some(Some("src".into())),
        supports_direct_play: Some(true),
        transcoding_url: Some(Some("/videos/x/master.m3u8?a=b".into())),
        ..Default::default()
    };
    let nil = Uuid::nil();
    let (method, url) = client().stream_url(nil, &source, Some("ps")).unwrap();
    assert_eq!(method, PlayMethod::DirectPlay);
    assert_eq!(
        url,
        format!(
            "http://host/jf/Videos/{nil}/stream?static=true&ApiKey=secret&mediaSourceId=src&playSessionId=ps"
        )
    );

    source.supports_direct_play = Some(false);
    let (method, url) = client().stream_url(nil, &source, None).unwrap();
    assert_eq!(method, PlayMethod::Transcode);
    assert_eq!(url, "http://host/jf/videos/x/master.m3u8?a=b");

    source.transcoding_url = None;
    assert!(matches!(
        client().stream_url(nil, &source, None),
        Err(Error::NotPlayable)
    ));
}

/// Runs the whole flow against Jellyfin's public demo server:
/// `cargo test -- --ignored --nocapture`
#[tokio::test]
#[ignore = "needs network"]
async fn demo_server() {
    let device = Device {
        id: Uuid::new_v4().to_string(),
        name: "test".into(),
    };
    let server = Server::connect("demo.jellyfin.org/stable", device)
        .await
        .unwrap();
    println!("{} {} at {}", server.name, server.version, server.url());
    println!("users: {:?}", server.public_users().await.unwrap());
    if server.quick_connect_enabled().await.unwrap() {
        let pending = server.quick_connect().await.unwrap();
        assert!(server.poll_quick_connect(&pending).await.unwrap().is_none());
    }
    assert!(matches!(
        server.login("demo", "wrong").await,
        Err(Error::Unauthorized)
    ));

    let client = server.login("demo", "").await.unwrap();
    let client = Client::from_session(client.session().clone()).unwrap();
    assert_eq!(client.current_user().await.unwrap().name, "demo");

    client.continue_watching(5).await.unwrap();
    client.next_up(None, 5).await.unwrap();
    let libraries = client.libraries().await.unwrap();
    let find = |kind| {
        libraries
            .iter()
            .find(|library| library.collection_type == Some(kind))
            .unwrap()
    };

    let movies = find(CollectionType::Movies);
    client.latest(movies.id, 5).await.unwrap();
    let query = ItemQuery {
        limit: 2,
        ..Default::default()
    };
    let page = client.items(movies, &query).await.unwrap();
    println!("{} movies", page.total);
    let with_letter = async |letter| {
        let letter = Some(letter);
        let query = ItemQuery {
            letter,
            ..Default::default()
        };
        client.items(movies, &query).await.unwrap()
    };
    for item in with_letter(Letter::Letter('B')).await.items {
        assert!(item.name.to_uppercase().contains('B'));
    }
    assert!(with_letter(Letter::Other).await.total < page.total);
    assert!(page.items.len() <= 2);
    assert!(page.items.iter().all(|item| item.kind == ItemKind::Movie));
    let movie = client.media_page(page.items[0].id, None).await.unwrap();
    println!("{} with {} cast", movie.item.name, movie.cast.len());
    let poster = movie.item.poster.as_ref().unwrap();
    assert!(!client.image(poster, 200).await.unwrap().is_empty());

    let found = client.search(&movie.item.name, &[ItemKind::Movie], 5).await;
    assert!(found.unwrap().iter().any(|item| item.id == movie.item.id));

    let source = &movie.details.sources[0];
    println!("{}, {:?}", source.streams[0].title, movie.details.directors);
    assert!(source.streams.iter().any(|s| s.kind == StreamKind::Video));
    client.similar(movie.item.id, 3).await.unwrap();
    let id = movie.item.id;
    assert!(client.set_favorite(id, true).await.unwrap().favorite);
    assert!(!client.set_favorite(id, false).await.unwrap().favorite);
    assert!(client.set_played(id, true).await.unwrap().played);
    assert!(!client.set_played(id, false).await.unwrap().played);

    let shows = find(CollectionType::Tvshows);
    let page = client.items(shows, &query).await.unwrap();
    let series = &page.items[0];
    let series = client.media_page(series.id, Some(series)).await.unwrap();
    let Children::Seasons { seasons, next_up } = series.children else {
        panic!("no seasons");
    };
    println!(
        "{}: {} seasons, next {:?}",
        series.item.name,
        seasons.len(),
        next_up.map(|e| e.full_title())
    );
    let season = client.media_page(seasons[0].id, None).await.unwrap();
    let Children::Episodes(episodes) = season.children else {
        panic!("no episodes");
    };
    let episode = client.media_page(episodes[0].id, None).await.unwrap().item;
    println!("{}", episode.full_title());
    let next = client.next_episode(&episode).await.unwrap();
    assert_eq!(next.map(|e| e.id), episodes.get(1).map(|e| e.id));

    for id in [movie.item.id, episode.id] {
        let playback = client.playback(id, None, None).await.unwrap();
        println!("{:?}", playback.method);
        let response = reqwest::Client::new()
            .get(&playback.url)
            .header("Range", "bytes=0-99")
            .send()
            .await
            .unwrap();
        println!(
            "{} {:?}",
            response.status(),
            response.headers().get("content-type")
        );
        assert!(response.status().is_success());
        println!("{:?}", client.segments(&playback).await.unwrap());
        if let Some(trickplay) = &playback.trickplay {
            let sheet = client.trickplay_sheet(trickplay, 0).await.unwrap();
            println!("{trickplay:?}, {} bytes", sheet.len());
        }

        let position = Duration::from_secs(60);
        playback.report_started(Duration::ZERO).await.unwrap();
        playback.report_progress(position, true).await.unwrap();
        playback.report_stopped(position).await.unwrap();
    }

    let after = client.clone();
    client.logout().await.unwrap();
    assert!(matches!(
        after.current_user().await,
        Err(Error::Unauthorized)
    ));
}

#[test]
fn html_errors_are_not_shown() {
    let error = |body: &str| {
        let body = body.to_string();
        Error::Http { status: 404, body }.to_string()
    };
    assert_eq!(error("<html>"), "server returned status 404");
    assert_eq!(error("{\"a\":1}"), "server returned status 404");
    assert_eq!(error("No item"), "server returned status 404: No item");
}

#[test]
fn external_subtitles() {
    let stream = |index, external| dto::MediaStream {
        r#type: Some(dto::MediaStreamType::Subtitle),
        index: Some(index),
        is_external: Some(external),
        delivery_url: Some(Some(format!("/sub/{index}?ApiKey=x"))),
        ..Default::default()
    };
    let source = dto::MediaSourceInfo {
        media_streams: Some(Some(vec![stream(0, true), stream(3, false)])),
        ..Default::default()
    };
    let direct = client().subtitle_files(&source, PlayMethod::DirectPlay);
    assert_eq!(direct.len(), 1);
    assert_eq!(direct[&0].url, "http://host/jf/sub/0?ApiKey=x");
    let transcode = client().subtitle_files(&source, PlayMethod::Transcode);
    assert_eq!(transcode.len(), 2);
}

#[test]
fn mpv_track_numbers() {
    use StreamKind::{Audio, Subtitle, Video};
    let stream = |index, kind, external| Stream {
        external,
        ..Stream::new(index, kind)
    };
    // The server puts external streams first.
    let source = MediaSource {
        streams: vec![
            stream(0, Subtitle, true),
            stream(1, Video, false),
            stream(2, Audio, false),
            stream(3, Audio, false),
            stream(4, Subtitle, false),
        ],
        ..Default::default()
    };
    assert_eq!(mpv_track(&source, 3, Audio), Some(2));
    assert_eq!(mpv_track(&source, 4, Subtitle), Some(1));
    assert_eq!(mpv_track(&source, 0, Subtitle), None);
    assert_eq!(mpv_track(&source, 9, Audio), None);
}

#[test]
fn details() {
    let person = |name: &str, kind| dto::BaseItemPerson {
        name: Some(Some(name.into())),
        r#type: Some(kind),
        ..Default::default()
    };
    let link = |url: &str| dto::ExternalUrl {
        name: Some(Some("X".into())),
        url: Some(Some(url.into())),
    };
    let mut item = dto::BaseItemDto {
        people: Some(Some(vec![
            person("A", dto::PersonKind::Director),
            person("B", dto::PersonKind::Actor),
            person("C", dto::PersonKind::Writer),
        ])),
        external_urls: Some(Some(vec![link("https://x"), link("file:///x")])),
        original_title: Some(Some("".into())),
        ..Default::default()
    };
    let details = Details::take_from(&mut item);
    assert_eq!(details.directors, ["A"]);
    assert_eq!(details.writers, ["C"]);
    assert_eq!(details.links.len(), 1);
    assert_eq!(details.original_title, None);
    // The cast list still needs them.
    assert_eq!(item.people.unwrap().unwrap().len(), 3);
}

#[test]
fn trickplay_thumbnails() {
    let info = |width| {
        let info = dto::TrickplayInfoDto {
            width: Some(width),
            height: Some(180),
            tile_width: Some(10),
            tile_height: Some(10),
            thumbnail_count: Some(150),
            interval: Some(10_000),
            ..Default::default()
        };
        (width.to_string(), info)
    };
    let get = |source: &str, widths: &[i32]| {
        let resolutions = widths.iter().map(|width| info(*width)).collect();
        Trickplay::from_dto(Uuid::nil(), source, [("a".into(), resolutions)].into())
    };
    assert_eq!(get("a", &[640, 160, 320]).unwrap().width, 320);
    assert_eq!(get("a", &[160, 240]).unwrap().width, 240);
    assert_eq!(get("a", &[]), None);
    assert_eq!(get("b", &[320]), None);

    let trickplay = get("a", &[320]).unwrap();
    let at = |seconds| {
        let thumbnail = trickplay.thumbnail(Duration::from_secs(seconds));
        (thumbnail.sheet, thumbnail.x, thumbnail.y)
    };
    assert_eq!(at(9), (0, 0, 0));
    assert_eq!(at(125), (0, 640, 180));
    assert_eq!(at(1000), (1, 0, 0));
    // Past the end: the last one.
    assert_eq!(at(99_999), (1, 2880, 720));
}

#[test]
fn unusable_segments_are_skipped() {
    let segment = |kind, start, end| dto::MediaSegmentDto {
        r#type: Some(kind),
        start_ticks: Some(start),
        end_ticks: Some(end),
        ..Default::default()
    };
    let segments = segments_from_dto(vec![
        segment(SegmentKind::Intro, 10_000_000, 20_000_000),
        segment(SegmentKind::Unknown, 0, 20_000_000),
        segment(SegmentKind::Outro, 20_000_000, 20_000_000),
    ]);
    assert_eq!(segments.len(), 1);
    assert_eq!(segments[0].start, Duration::from_secs(1));
}
