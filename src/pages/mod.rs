//! Fills the pages in `ui/pages/` with data, and moves between them.
//!
//! Every page works the same way: [`Ctx::run`] first shows what is known already,
//! from an earlier visit or from the list that the user clicked in. Then it starts
//! a task that asks the Jellyfin client for data, and [`Load::ui`] puts it into that
//! page's Slint global. When the user moves on, the old task is stopped and its
//! remaining updates are ignored.

mod cards;
mod details;
pub mod home;
mod images;
mod library;
mod lists;
mod player;
mod preview;
pub mod profile;
pub mod request;
mod search;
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

use crate::jellyfin::{Client, Error, Item, Result};
use crate::settings::Settings;
use crate::{App, AppState, Page, PlayerState, logging, memory, seerr, session, storage};

/// How long the mouse has to be on a card to load its page.
const HOVER_TIME: Duration = Duration::from_millis(60);

/// A place the back button can return to.
#[derive(Clone, Debug)]
pub enum Route {
    Home,
    /// Any Jellyfin item; its kind decides between library and details page.
    Item(Uuid),
    /// Something that can be requested with Seerr.
    Request(seerr::Id),
    Play {
        id: Uuid,
        from_start: bool,
    },
    /// Whatever comes next in a series or season.
    PlayNext(Uuid),
    Search,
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
    home: Mutex<Option<home::Home>>,
    search: Mutex<search::Search>,
    requests: Mutex<request::Requests>,
    library: Mutex<library::Library>,
    lists: Mutex<lists::Lists>,
    details: Mutex<Option<details::Shown>>,
    /// Details pages that were open before.
    pages: Mutex<details::Pages>,
    /// Loads the page of the item below the mouse.
    prefetch: Mutex<Option<AbortHandle>>,
    settings: Mutex<Settings>,
    /// The audio and subtitles the user picked: by item, and by show.
    picked: Mutex<HashMap<Uuid, tracks::Picked>>,
    remembered: Mutex<tracks::Remembered>,
    images: images::Images,
}

impl Ctx {
    pub fn new(app: &App, rt: &Handle, mpv: &'static Mpv, settings: Settings) -> Self {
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
            home: Mutex::default(),
            search: Mutex::default(),
            requests: Mutex::default(),
            library: Mutex::default(),
            lists: Mutex::default(),
            details: Mutex::default(),
            pages: Mutex::default(),
            prefetch: Mutex::default(),
            settings: Mutex::new(settings),
            picked: Mutex::default(),
            remembered: Mutex::new(storage::load(storage::TRACKS).unwrap_or_default()),
            images: images::Images::default(),
        }));
        ctx.bind(app);
        lists::bind(app, &ctx);
        search::bind(app, &ctx);
        request::bind(app, &ctx);
        library::bind(app, &ctx);
        details::bind(app, &ctx);
        player::bind(app, &ctx);
        preview::bind(app, &ctx);
        settings::bind(app, &ctx);
        ctx.rt().spawn_blocking({
            let ctx = ctx.clone();
            move || ctx.0.images.trim()
        });
        ctx
    }

    fn bind(&self, app: &App) {
        let state = app.global::<AppState>();
        let ctx = self.clone();
        state.on_open(move |id| {
            if let Ok(id) = Uuid::parse_str(&id) {
                ctx.open(Route::Item(id));
            } else if let Ok(id) = id.parse() {
                ctx.open(Route::Request(id));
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
        state.on_hovered(move |id| {
            if let Ok(id) = Uuid::parse_str(&id) {
                ctx.prefetch(id);
            }
        });
        let ctx = self.clone();
        state.on_back(move || ctx.back());
        let ctx = self.clone();
        state.on_home(move || ctx.reset(Route::Home));
        let ctx = self.clone();
        state.on_open_search(move || {
            if let Some(app) = ctx.app() {
                search::clear(&app, &ctx);
            }
            ctx.open(Route::Search);
        });
        state.on_open_log(logging::show_file);
        let ctx = self.clone();
        state.on_open_settings(move || ctx.open(Route::Settings));
        let ctx = self.clone();
        state.on_open_profile(move || ctx.open(Route::Profile));
        let ctx = self.clone();
        state.on_retry(move || ctx.show_current(false));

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
        let Some(app) = self.app() else { return };
        let state = app.global::<AppState>();
        state.set_loading(false);
        let old = state.get_page();
        if old == page {
            return;
        }
        if page != Page::Player {
            player::set_fullscreen(&app, false);
        }
        state.set_page(page);
        // Frees the images of the old page. They are on disk if it opens again.
        match old {
            Page::Home => home::release(&app, self),
            Page::Search => search::release(&app, self),
            Page::Library => library::release(&app, self),
            Page::Details => details::release(&app, self),
            Page::Player => player::release(&app),
            _ => {}
        }
        memory::free_soon(&app);
    }

    fn client(&self) -> Option<Client> {
        self.0.client.lock().unwrap().clone()
    }

    /// Returns the previous client.
    pub fn set_client(&self, client: Option<Client>) -> Option<Client> {
        std::mem::replace(&mut self.0.client.lock().unwrap(), client)
    }

    pub fn open(&self, route: Route) {
        self.save_scroll();
        self.0.history.lock().unwrap().push(route);
        self.show_current(false);
    }

    /// Makes `route` the only page in the history.
    pub fn reset(&self, route: Route) {
        self.save_scroll();
        *self.0.history.lock().unwrap() = vec![route];
        if let Some(app) = self.app() {
            home::scroll_to_top(&app);
        }
        self.show_current(false);
    }

    fn save_scroll(&self) {
        if let Some(app) = self.app() {
            details::save_scroll(&app, self);
            request::save_scroll(&app, self);
        }
    }

    /// What some list or page already has about an item.
    fn known_item(&self, id: Uuid) -> Option<Item> {
        if let Some(item) = self.0.pages.lock().unwrap().item(id) {
            return Some(item.clone());
        }
        if let Some(item) = self.0.lists.lock().unwrap().item(id) {
            return Some(item.clone());
        }
        self.0.library.lock().unwrap().find(id).cloned()
    }

    /// Loads the page of an item that the user will probably click, because the
    /// mouse is on it.
    fn prefetch(&self, id: Uuid) {
        let (Some(app), Some(client)) = (self.app(), self.client()) else {
            return;
        };
        let known = self.known_item(id);
        let widths = details::picture_widths(&app);
        let ctx = self.clone();
        let task = self.0.rt.spawn(async move {
            // The mouse may only be passing by.
            tokio::time::sleep(HOVER_TIME).await;
            if let Some(item) = known.as_ref().filter(|item| lists::is_container(item.kind)) {
                library::prefetch(&ctx, &client, item).await;
                return;
            }
            if ctx.0.pages.lock().unwrap().is_fresh(id) {
                return;
            }
            let Ok(page) = client.media_page(id, known.as_ref()).await else {
                return;
            };
            if lists::is_container(page.item.kind) {
                return;
            }
            let item = page.item.clone();
            let Ok(data) = details::fetch(&client, page).await else {
                return;
            };
            let weak = ctx.0.app.clone();
            let _ = weak.upgrade_in_event_loop({
                let ctx = ctx.clone();
                move |app| details::store(&app, &ctx, data)
            });
            details::fetch_pictures(&ctx, &client, &item, widths).await;
        });
        self.stop_prefetch();
        *self.0.prefetch.lock().unwrap() = Some(task.abort_handle());
    }

    fn stop_prefetch(&self) {
        if let Some(task) = self.0.prefetch.lock().unwrap().take() {
            task.abort();
        }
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
        let show = |_: &App, _: &Ctx| true;
        self.run(show, move |load, client| {
            player::load(load, client, id, false)
        });
    }

    fn back(&self) {
        self.save_scroll();
        self.0.history.lock().unwrap().pop();
        self.show_current(true);
    }

    /// `back` returns to where the page was scrolled to.
    fn show_current(&self, back: bool) {
        let route = self.0.history.lock().unwrap().last().cloned();
        log::debug!("showing {route:?}");
        match route {
            Some(Route::Home) => {
                // Libraries opened from here start without the last one's search.
                self.0.library.lock().unwrap().close();
                self.run(home::show, home::load);
            }
            Some(Route::Item(id)) => {
                let known = self.known_item(id);
                let item = known.clone();
                let show = move |app: &App, ctx: &Ctx| match item {
                    Some(item) if lists::is_container(item.kind) => library::show(app, ctx, id),
                    item => {
                        library::show(app, ctx, id)
                            || details::show(app, ctx, id, item.as_ref(), back)
                    }
                };
                self.run(show, move |load, client| load_item(load, client, id, known));
            }
            Some(Route::Request(id)) => {
                let show = move |app: &App, ctx: &Ctx| request::show(app, ctx, id, back);
                self.run(show, move |load, client| request::load(load, client, id));
            }
            Some(Route::Play { id, from_start }) => {
                let known = self.known_item(id);
                let show = move |app: &App, ctx: &Ctx| player::show(app, ctx, known.as_ref());
                self.run(show, move |load, client| {
                    player::load(load, client, id, from_start)
                });
            }
            Some(Route::PlayNext(id)) => {
                let show = |app: &App, ctx: &Ctx| player::show(app, ctx, None);
                self.run(show, move |load, client| {
                    player::load_next(load, client, id)
                });
            }
            Some(Route::Search) => self.run(search::show, |_, _| async { Ok(()) }),
            Some(Route::Settings) => self.run(settings::show_page, settings::load),
            Some(Route::Profile) => self.run(profile::show_page, profile::load),
            // Backed out of the first page.
            None => session::restore(self),
        }
    }

    /// Stops whatever the current page is doing and forgets the history.
    pub fn close_all(&self) {
        self.stop_playback();
        self.next_load();
        self.0.history.lock().unwrap().clear();
        self.stop_prefetch();
        self.0.library.lock().unwrap().clear();
        self.0.pages.lock().unwrap().clear();
        self.0.picked.lock().unwrap().clear();
        if let Some(app) = self.app() {
            search::clear(&app, self);
        }
        home::forget(self);
        self.0.rt.spawn_blocking({
            let ctx = self.clone();
            move || ctx.0.images.clear()
        });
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

    /// Loads a page in the background. Before that, `show` can show what is known
    /// already. If it returns false, the old page stays until the new one is there.
    fn run<F>(&self, show: impl FnOnce(&App, &Ctx) -> bool, work: impl FnOnce(Load, Client) -> F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        // Reported before loading, so that the page shows the new progress.
        let stopped = self.stop_playback();
        let load = self.next_load();
        let Some(client) = self.client() else {
            return session::restore(self);
        };
        self.stop_prefetch();
        if let Some(app) = self.app() {
            let shown = show(&app, self);
            app.global::<AppState>().set_loading(!shown);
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

    fn show_error(&self, message: &str) {
        log::error!("error page: {message}");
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

/// `known` is what a list says about the item.
async fn load_item(load: Load, client: Client, id: Uuid, known: Option<Item>) -> Result<()> {
    let Some(item) = known else {
        let page = client.media_page(id, None).await?;
        let item = page.item.clone();
        if lists::is_container(item.kind) {
            return library::load(load, client, item).await;
        }
        details::load(&load, &client, page).await?;
        details::load_rows(&load, &client, &item).await;
        return Ok(());
    };
    if lists::is_container(item.kind) {
        return library::load(load, client, item).await;
    }
    let page = async {
        if load.ctx.0.pages.lock().unwrap().is_fresh(id) {
            return Ok(());
        }
        let page = client.media_page(id, Some(&item)).await?;
        details::load(&load, &client, page).await
    };
    let rows = details::load_rows(&load, &client, &item);
    tokio::join!(page, rows).0
}
