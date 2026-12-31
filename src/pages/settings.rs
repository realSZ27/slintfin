//! The settings page. Changes apply, and are saved, right away.

use log::LevelFilter;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use super::{Ctx, Load, tracks};
use crate::jellyfin::{Client, Result};
use crate::settings::{Credits, QUALITIES, RememberTracks, Renderer, Settings, UpdateMode};
use crate::{App, Page, SettingsState, logging, mpv, storage, units};

/// In the order of the lists in `ui/pages/settings.slint`.
const CREDITS: [Credits; 3] = [Credits::Both, Credits::NextEpisode, Credits::Skip];
const REMEMBER: [RememberTracks; 3] = [
    RememberTracks::Show,
    RememberTracks::Season,
    RememberTracks::Off,
];
const RENDERERS: [Renderer; 2] = [Renderer::Gpu, Renderer::GpuNext];
const LOG_LEVELS: [LevelFilter; 5] = [
    LevelFilter::Error,
    LevelFilter::Warn,
    LevelFilter::Info,
    LevelFilter::Debug,
    LevelFilter::Trace,
];
const UPDATE_MODES: [UpdateMode; 3] = [UpdateMode::Auto, UpdateMode::Notify, UpdateMode::Disabled];
const BUFFERS: [i32; 6] = [32, 64, 128, 256, 512, 1024];

pub fn bind(app: &App, ctx: &Ctx) {
    let state = app.global::<SettingsState>();
    let names = QUALITIES.map(|limit| SharedString::from(units::bitrate(limit.into())));
    let names = std::iter::once("Original".into()).chain(names);
    state.set_qualities(ModelRc::new(VecModel::from_iter(names)));
    let sizes = BUFFERS.map(|size| match size {
        1024.. => SharedString::from(format!("{} GB", size / 1024)),
        size => format!("{size} MB").into(),
    });
    state.set_buffers(ModelRc::new(VecModel::from_iter(sizes)));
    state.set_updates_enabled(cfg!(feature = "auto-update"));

    let settings = ctx.0.settings.lock().unwrap().clone();
    mpv::set_buffer(ctx.0.mpv, settings.buffer);
    mpv::set_renderer(settings.renderer);
    state.set_can_choose_renderer(mpv::can_choose_renderer());
    if let Ok(path) = logging::path() {
        state.set_log_file(path.display().to_string().into());
    }
    show(app, &settings);

    state.on_changed({
        let ctx = ctx.clone();
        move || {
            let Some(app) = ctx.app() else { return };
            let state = app.global::<SettingsState>();
            change(&ctx, |settings| read(&state, settings));
        }
    });
    state.on_forget_tracks({
        let ctx = ctx.clone();
        move || {
            tracks::forget(&ctx);
            if let Some(app) = ctx.app() {
                app.global::<SettingsState>().set_remembered(0);
            }
        }
    });
}

/// Changes the settings from anywhere in the app.
pub fn change(ctx: &Ctx, change: impl FnOnce(&mut Settings)) {
    let mut settings = ctx.0.settings.lock().unwrap();
    let before = settings.clone();
    change(&mut settings);
    if *settings == before {
        return;
    }
    storage::save(storage::SETTINGS, &*settings);
    if settings.buffer != before.buffer {
        mpv::set_buffer(ctx.0.mpv, settings.buffer);
    }
    mpv::set_renderer(settings.renderer);
    if settings.log_level != before.log_level {
        log::set_max_level(settings.log_level);
        mpv::set_message_level(settings.log_level);
    }
    log::info!("changed: {settings:?}");
    #[cfg(feature = "auto-update")]
    let update_mode_changed = settings.update_mode != before.update_mode;
    #[cfg(feature = "auto-update")]
    let update_mode = settings.update_mode;
    if let Some(app) = ctx.app() {
        show(&app, &settings);
    }
    drop(settings);
    #[cfg(feature = "auto-update")]
    if update_mode_changed && let Some(app) = ctx.app() {
        crate::updates::check(&app, ctx.rt(), update_mode);
    }
}

fn show(app: &App, settings: &Settings) {
    let state = app.global::<SettingsState>();
    // The first one is "Original".
    let quality = match settings.max_bitrate {
        Some(limit) => index(&QUALITIES, &limit) + 1,
        None => 0,
    };
    state.set_autoplay(settings.autoplay);
    state.set_credits_index(index(&CREDITS, &settings.credits));
    state.set_remember_index(index(&REMEMBER, &settings.remember_tracks));
    state.set_quality_index(quality);
    state.set_buffer_index(index(&BUFFERS, &settings.buffer));
    state.set_renderer_index(index(&RENDERERS, &settings.renderer));
    state.set_log_level_index(index(&LOG_LEVELS, &settings.log_level));
    state.set_update_mode_index(index(&UPDATE_MODES, &settings.update_mode));
}

/// The lists always have a selection, so the indexes are valid.
fn read(state: &SettingsState, settings: &mut Settings) {
    settings.autoplay = state.get_autoplay();
    settings.credits = CREDITS[state.get_credits_index() as usize];
    settings.remember_tracks = REMEMBER[state.get_remember_index() as usize];
    let quality = state.get_quality_index() as usize;
    settings.max_bitrate = quality.checked_sub(1).map(|quality| QUALITIES[quality]);
    settings.renderer = RENDERERS[state.get_renderer_index() as usize];
    if let Some(level) = LOG_LEVELS.get(state.get_log_level_index() as usize) {
        settings.log_level = *level;
    }
    if let Some(mode) = UPDATE_MODES.get(state.get_update_mode_index() as usize) {
        settings.update_mode = *mode;
    }
    // A size that isn't in the list, from editing the file, shows as -1.
    if let Some(buffer) = BUFFERS.get(state.get_buffer_index() as usize) {
        settings.buffer = *buffer;
    }
}

fn index<T: PartialEq>(choices: &[T], value: &T) -> i32 {
    let position = choices.iter().position(|choice| choice == value);
    position.map_or(-1, |position| position as i32)
}

pub fn show_page(app: &App, ctx: &Ctx) -> bool {
    let remembered = tracks::groups(ctx) as i32;
    app.global::<SettingsState>().set_remembered(remembered);
    ctx.set_page(Page::Settings);
    true
}

pub async fn load(load: Load, client: Client) -> Result<()> {
    let can_transcode = client.user().await?.can_transcode;
    load.ui(move |app| {
        app.global::<SettingsState>()
            .set_can_transcode(can_transcode);
    });
    Ok(())
}
