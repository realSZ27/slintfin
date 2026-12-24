//! Fills the pages in `ui/pages/` with data, and moves between them.
//!
//! Every page works the same way: [`Ctx::run`] starts a task that asks the
//! Jellyfin client for data, then [`Load::ui`] puts it into that page's Slint
//! global. When the user moves on, the old task is stopped and its remaining
//! updates are ignored.

mod cards;
mod details;
mod home;
mod images;
mod library;
mod player;
mod preview;
pub mod profile;
mod settings;
mod tracks;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use libmpv2::Mpv;
use slint::{
    ComponentHandle,
    winit_030::{EventResult, WinitWindowAccessor, winit},
};
use tokio::{runtime::Handle, task::AbortHandle};
use uuid::Uuid;

use crate::jellyfin::{Client, Error, ItemKind, Result};
use crate::settings::Settings;
use crate::{App, AppState, Page, PlayerState, session, storage};

/// A place the back button can return to.
#[derive(Clone)]
pub enum Route {
    Home,
    /// Any Jellyfin item; its kind decides between library and details page.
    Item(Uuid),
    Play {
        id: Uuid,
        from_start: bool,
    },
    /// Whatever comes next in a series or season.
    PlayNext(Uuid),
    Settings,
    Profile,
}

/// What all pages share. Its methods must be called on the UI thread.
#[derive(Clone)]
pub struct Ctx(Arc<Shared>);

struct Shared {
    app: slint::Weak<App>,
    rt: Handle,
    mpv: &'static Mpv,
    client: Mutex<Option<Client>>,
    /// The last entry is the current page.
    history: Mutex<Vec<Route>>,
    /// Counts page loads, to recognize updates meant for an earlier page.
    generation: AtomicU64,
    task: Mutex<Option<AbortHandle>>,
    playing: Mutex<Option<player::Playing>>,
    preview: Mutex<preview::Preview>,
    library: Mutex<library::Library>,
    details: Mutex<Option<details::Shown>>,
    settings: Mutex<Settings>,
    /// The audio and subtitles the user picked: by item, and by show.
    picked: Mutex<HashMap<Uuid, tracks::Picked>>,
    remembered: Mutex<tracks::Remembered>,
    images: images::Images,
}

impl Ctx {
    pub fn new(app: &App, rt: &Handle, mpv: &'static Mpv) -> Self {
        let ctx = Ctx(Arc::new(Shared {
            app: app.as_weak(),
            rt: rt.clone(),
            mpv,
            client: Mutex::default(),
            history: Mutex::default(),
            generation: AtomicU64::new(0),
            task: Mutex::default(),
            playing: Mutex::default(),
            preview: Mutex::default(),
            library: Mutex::default(),
            details: Mutex::default(),
            settings: Mutex::new(storage::load(storage::SETTINGS).unwrap_or_default()),
            picked: Mutex::default(),
            remembered: Mutex::new(storage::load(storage::TRACKS).unwrap_or_default()),
            images: images::Images::default(),
        }));
        ctx.bind(app);
        library::bind(app, &ctx);
        details::bind(app, &ctx);
        player::bind(app, &ctx);
        preview::bind(app, &ctx);
        settings::bind(app, &ctx);
        ctx
    }

    fn bind(&self, app: &App) {
        let state = app.global::<AppState>();
        let ctx = self.clone();
        state.on_open(move |id| {
            if let Ok(id) = Uuid::parse_str(&id) {
                ctx.open(Route::Item(id));
            }
        });
        let ctx = self.clone();
        state.on_play(move |id, from_start| {
            if let Ok(id) = Uuid::parse_str(&id) {
                ctx.open(Route::Play { id, from_start });
            }
        });
        let ctx = self.clone();
        state.on_play_next(move |id| {
            if let Ok(id) = Uuid::parse_str(&id) {
                ctx.open(Route::PlayNext(id));
            }
        });
        let ctx = self.clone();
        state.on_back(move || ctx.back());
        let ctx = self.clone();
        state.on_home(move || ctx.reset(Route::Home));
        let ctx = self.clone();
        state.on_open_settings(move || ctx.open(Route::Settings));
        let ctx = self.clone();
        state.on_open_profile(move || ctx.open(Route::Profile));
        let ctx = self.clone();
        state.on_retry(move || ctx.show_current());

        // Slint gives mouse buttons only to the element below the pointer.
        let ctx = self.clone();
        app.window().on_winit_window_event(move |_, event| {
            use winit::event::{ElementState, MouseButton, WindowEvent};
            let WindowEvent::MouseInput {
                state,
                button: MouseButton::Back,
                ..
            } = event
            else {
                return EventResult::Propagate;
            };
            if *state == ElementState::Pressed && ctx.0.history.lock().unwrap().len() > 1 {
                ctx.back();
            }
            EventResult::PreventDefault
        });
    }

    pub fn app(&self) -> Option<App> {
        self.0.app.upgrade()
    }

    pub fn rt(&self) -> &Handle {
        &self.0.rt
    }

    pub fn set_page(&self, page: Page) {
        if let Some(app) = self.app() {
            if page != Page::Player {
                player::set_fullscreen(&app, false);
            }
            app.global::<AppState>().set_page(page);
        }
    }

    fn client(&self) -> Option<Client> {
        self.0.client.lock().unwrap().clone()
    }

    /// Returns the previous client.
    pub fn set_client(&self, client: Option<Client>) -> Option<Client> {
        std::mem::replace(&mut self.0.client.lock().unwrap(), client)
    }

    pub fn open(&self, route: Route) {
        self.0.history.lock().unwrap().push(route);
        self.show_current();
    }

    /// Makes `route` the only page in the history.
    pub fn reset(&self, route: Route) {
        *self.0.history.lock().unwrap() = vec![route];
        self.show_current();
    }

    /// Continues with another video. The player stays open, and in fullscreen.
    fn play_instead(&self, id: Uuid) {
        let mut history = self.0.history.lock().unwrap();
        // Going back should not lead to the previous video.
        history.pop();
        history.push(Route::Play {
            id,
            from_start: false,
        });
        drop(history);
        if let Some(app) = self.app() {
            app.global::<PlayerState>().set_loading(true);
        }
        self.run(false, move |load, client| {
            player::load(load, client, id, false)
        });
    }

    fn back(&self) {
        self.0.history.lock().unwrap().pop();
        self.show_current();
    }

    fn show_current(&self) {
        let route = self.0.history.lock().unwrap().last().cloned();
        match route {
            Some(Route::Home) => self.run(true, home::load),
            Some(Route::Item(id)) => {
                self.run(true, move |load, client| load_item(load, client, id));
            }
            Some(Route::Play { id, from_start }) => self.run(true, move |load, client| {
                player::load(load, client, id, from_start)
            }),
            Some(Route::PlayNext(id)) => self.run(true, move |load, client| {
                player::load_next(load, client, id)
            }),
            Some(Route::Settings) => self.run(true, settings::load),
            Some(Route::Profile) => self.run(true, profile::load),
            // Backed out of the first page.
            None => session::restore(self),
        }
    }

    /// Stops whatever the current page is doing and forgets the history.
    pub fn close_all(&self) {
        self.stop_playback();
        self.next_load();
        self.0.history.lock().unwrap().clear();
        self.release_pages();
        self.0.library.lock().unwrap().close();
        self.0.picked.lock().unwrap().clear();
        self.0.images.clear();
    }

    /// Cancels the previous page load, and gives the [`Load`] for a new one.
    fn next_load(&self) -> Load {
        if let Some(task) = self.0.task.lock().unwrap().take() {
            task.abort();
        }
        let generation = self.0.generation.fetch_add(1, Ordering::Relaxed) + 1;
        Load {
            ctx: self.clone(),
            generation,
        }
    }

    /// The [`Load`] of the page that is showing, for adding to it.
    fn current_load(&self) -> Load {
        Load {
            ctx: self.clone(),
            generation: self.0.generation.load(Ordering::Relaxed),
        }
    }

    /// Loads a page in the background, with a spinner if `spinner` is set.
    fn run<F>(&self, spinner: bool, work: impl FnOnce(Load, Client) -> F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        // Reported before loading, so that the page shows the new progress.
        let stopped = self.stop_playback();
        let load = self.next_load();
        let Some(client) = self.client() else {
            return session::restore(self);
        };
        if spinner {
            self.set_page(Page::Loading);
            self.release_pages();
        }
        let work = work(load.clone(), client);
        let task = self.0.rt.spawn(async move {
            // But don't keep the user waiting; the report goes on by itself.
            let _ = tokio::time::timeout(Duration::from_secs(1), stopped).await;
            if let Err(e) = work.await {
                load.fail(e);
            }
        });
        *self.0.task.lock().unwrap() = Some(task.abort_handle());
    }

    /// Frees the images of pages that are not showing. They load again anyway
    /// when the user comes back.
    fn release_pages(&self) {
        if let Some(app) = self.app() {
            home::release(&app);
            library::release(&app, self);
            details::release(&app);
        }
    }

    fn show_error(&self, message: &str) {
        log!("error page: {message}");
        if let Some(app) = self.app() {
            app.global::<AppState>().set_error(message.into());
        }
        self.set_page(Page::Error);
    }

    /// Call after the window closed, to tell the server where playback stopped.
    pub fn shutdown(&self) {
        let stopped = self.stop_playback();
        self.0.rt.block_on(async {
            let _ = tokio::time::timeout(Duration::from_secs(3), stopped).await;
        });
    }
}

/// One page being loaded.
#[derive(Clone)]
pub struct Load {
    ctx: Ctx,
    generation: u64,
}

impl Load {
    /// Runs `update` on the UI thread, unless the user has left the page.
    fn ui(&self, update: impl FnOnce(&App) + Send + 'static) {
        let load = self.clone();
        let _ = self.ctx.0.app.upgrade_in_event_loop(move |app| {
            if load.ctx.0.generation.load(Ordering::Relaxed) == load.generation {
                update(&app);
            }
        });
    }

    fn fail(&self, error: Error) {
        let ctx = self.ctx.clone();
        self.ui(move |_| match error {
            Error::Unauthorized => {
                session::leave(&ctx, "Your login has expired. Please sign in again.");
            }
            error => ctx.show_error(&error.to_string()),
        });
    }
}

async fn load_item(load: Load, client: Client, id: Uuid) -> Result<()> {
    let page = client.media_page(id).await?;
    match page.item.kind {
        ItemKind::CollectionFolder
        | ItemKind::UserView
        | ItemKind::Folder
        | ItemKind::BoxSet
        | ItemKind::Playlist
        | ItemKind::PlaylistsFolder
        | ItemKind::ManualPlaylistsFolder
        | ItemKind::PhotoAlbum
        | ItemKind::MusicArtist
        | ItemKind::MusicAlbum => library::load(load, client, page.item).await,
        _ => details::load(load, client, page).await,
    }
}
