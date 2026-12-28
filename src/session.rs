//! Who is logged in: restoring the saved session, logging in and out.

use slint::ComponentHandle;

use crate::jellyfin::{Client, Device, Result, Server};
use crate::pages::{Ctx, Route, home, profile, request};
use crate::{App, AppState, LoginState, Page, storage};

/// Shows the home page if there is a saved session, or else the login page.
/// If the token no longer works, loading the home page ends up at the login.
pub fn restore(ctx: &Ctx) {
    match storage::load_session().map(Client::from_session) {
        Some(Ok(client)) => enter(ctx, client),
        Some(Err(e)) => {
            log::error!("could not use the saved session: {e}");
            ctx.set_page(Page::Login);
        }
        None => ctx.set_page(Page::Login),
    }
}

pub fn bind(app: &App, ctx: &Ctx) {
    app.global::<LoginState>().on_login({
        let ctx = ctx.clone();
        move |server, username, password| {
            // 1. On the UI thread: show the spinner.
            let Some(app) = ctx.app() else { return };
            app.global::<LoginState>().set_loading(true);
            app.global::<LoginState>().set_error("".into());

            let weak = app.as_weak();
            let ctx = ctx.clone();
            ctx.rt().clone().spawn(async move {
                // 2. On a tokio thread: talk to the server.
                let result = log_in(&server, &username, &password).await;

                // 3. Back on the UI thread: show what happened.
                let _ = weak.upgrade_in_event_loop(move |app| {
                    app.global::<LoginState>().set_loading(false);
                    match result {
                        Ok(client) => {
                            storage::save_session(client.session());
                            enter(&ctx, client);
                        }
                        Err(e) => {
                            log::error!("could not sign in: {e}");
                            app.global::<LoginState>().set_error(e.to_string().into());
                        }
                    }
                });
            });
        }
    });

    app.global::<AppState>().on_log_out({
        let ctx = ctx.clone();
        move || {
            if let Some(client) = leave(&ctx, "") {
                // Best effort: the server may be unreachable.
                ctx.rt().spawn(client.logout());
            }
        }
    });
}

fn enter(ctx: &Ctx, client: Client) {
    if let Some(app) = ctx.app() {
        profile::show_name(&app, &client.session().user_name);
    }
    home::restore(ctx, &client);
    ctx.set_client(Some(client));
    ctx.reset(Route::Home);
}

/// Forgets the user and shows the login page with `message`.
pub fn leave(ctx: &Ctx, message: &str) -> Option<Client> {
    storage::delete_session();
    if let Some(app) = ctx.app() {
        app.global::<LoginState>().set_error(message.into());
    }
    let client = ctx.set_client(None);
    request::forget(ctx);
    ctx.close_all();
    ctx.set_page(Page::Login);
    client
}

async fn log_in(server: &str, username: &str, password: &str) -> Result<Client> {
    let server = Server::connect(server, Device::new()).await?;
    server.login(username, password).await
}
