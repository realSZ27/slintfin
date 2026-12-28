//! Audio and subtitle selection.

use std::sync::Mutex;

use libmpv2::Mpv;

use super::describe;

#[derive(Clone, Debug, PartialEq)]
pub enum Subtitle {
    Off,
    /// The number mpv gives to one inside the video file.
    Track(usize),
    File(ExternalSubtitle),
}

/// A subtitle file next to the video.
#[derive(Clone, Debug, PartialEq)]
pub struct ExternalSubtitle {
    pub url: String,
    pub title: String,
    pub language: String,
}

/// What to play. Subtitle files take a while to load, so this may already have
/// changed when one is there.
static WANTED: Mutex<(Option<usize>, Subtitle)> = Mutex::new((None, Subtitle::Off));

/// For the file about to be loaded. Returns the options `aid` and `sid` for it.
pub(super) fn prepare(audio: Option<usize>, subtitle: &Subtitle) -> (String, String) {
    *WANTED.lock().unwrap() = (audio, subtitle.clone());
    let audio = audio.map(|number| number.to_string());
    (audio.unwrap_or_else(|| "auto".to_string()), sid(subtitle))
}

/// Call when a file has been opened. Once a track was switched during one file,
/// mpv picks the tracks of the next one itself, no matter what the options say.
pub(super) fn file_loaded(mpv: &Mpv) {
    let (audio, subtitle) = WANTED.lock().unwrap().clone();
    let correct = |property, wanted: String| {
        if mpv.get_property::<String>(property).ok().as_ref() != Some(&wanted) {
            set(mpv, property, &wanted);
        }
    };
    if let Some(audio) = audio {
        correct("aid", audio.to_string());
    }
    correct("sid", sid(&subtitle));
    load_subtitle(mpv);
}

/// Switches the tracks of what is playing. Without an audio number, that stays.
pub fn select_tracks(mpv: &Mpv, audio: Option<usize>, subtitle: &Subtitle) {
    let mut wanted = WANTED.lock().unwrap();
    if let Some(audio) = audio {
        wanted.0 = Some(audio);
        set(mpv, "aid", &audio.to_string());
    }
    wanted.1 = subtitle.clone();
    drop(wanted);
    set(mpv, "sid", &sid(subtitle));
    load_subtitle(mpv);
}

/// Loads the subtitle file, if one is wanted. mpv downloads it before `sub-add`
/// returns, so this has its own thread and client.
fn load_subtitle(mpv: &Mpv) {
    if !matches!(WANTED.lock().unwrap().1, Subtitle::File(_)) {
        return;
    }
    let client = match mpv.create_client(None) {
        Ok(client) => client,
        Err(e) => return log::error!("mpv: no client for subtitles: {}", describe(&e)),
    };
    std::thread::spawn(move || {
        loop {
            let wanted = WANTED.lock().unwrap().1.clone();
            match &wanted {
                Subtitle::File(file) => {
                    // "cached" selects it if it has been loaded before.
                    let args = [&file.url, "cached", &file.title, &file.language];
                    if let Err(e) = client.command("sub-add", &args) {
                        log::error!("could not load subtitle {}: {}", file.title, describe(&e));
                    }
                }
                other => set(&client, "sid", &sid(other)),
            }
            if WANTED.lock().unwrap().1 == wanted {
                return;
            }
        }
    });
}

fn sid(subtitle: &Subtitle) -> String {
    match subtitle {
        Subtitle::Track(number) => number.to_string(),
        Subtitle::Off | Subtitle::File(_) => "no".to_string(),
    }
}

fn set(mpv: &Mpv, property: &str, value: &str) {
    if let Err(e) = mpv.set_property(property, value) {
        log::error!("setting {property} failed: {}", describe(&e));
    }
}
