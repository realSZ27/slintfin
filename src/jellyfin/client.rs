use std::{sync::Arc, time::Duration};

use jellyfin_api::apis::{
    configuration::{self, Configuration},
    urlencode,
};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde::{Deserialize, Serialize};
use tokio::sync::OnceCell;
use uuid::Uuid;

use super::{Error, Result, User};
use crate::logging;

const APP_NAME: &str = "slint-jellyfin";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How this installation identifies itself (Dashboard > Devices). The server
/// ties tokens to the id, so reuse the one from a stored [`Session`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
}

impl Device {
    /// A new random id, named after this computer.
    pub fn new() -> Self {
        let name = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| APP_NAME.to_string());
        Device {
            id: Uuid::new_v4().to_string(),
            name,
        }
    }
}

/// Everything needed to stay logged in across restarts.
/// `access_token` is a credential, so store it accordingly.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub server_url: String,
    pub user_id: Uuid,
    pub user_name: String,
    pub access_token: String,
    pub device: Device,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("server_url", &self.server_url)
            .field("user_id", &self.user_id)
            .field("user_name", &self.user_name)
            .field("access_token", &"[REDACTED]")
            .field("device", &self.device)
            .finish()
    }
}

/// A logged-in connection. Methods live in the modules for each area.
#[derive(Clone, Debug)]
pub struct Client {
    pub(super) config: Configuration,
    session: Session,
    user: Arc<OnceCell<User>>,
}

impl Client {
    /// Restores a stored session without contacting the server. Call
    /// [`Client::current_user`] to check that the token still works.
    pub fn from_session(session: Session) -> Result<Self> {
        let config = configuration(
            &session.server_url,
            &session.device,
            Some(&session.access_token),
        )?;
        Ok(Client {
            config,
            session,
            user: Arc::default(),
        })
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    /// Like [`Client::current_user`], but only asks the server once.
    pub async fn user(&self) -> Result<&User> {
        self.user.get_or_try_init(|| self.current_user()).await
    }

    /// The user id in the form the generated request params want.
    pub(super) fn user_id(&self) -> Option<String> {
        Some(self.session.user_id.to_string())
    }
}

/// The generated code only sends credentials on some endpoints, but Jellyfin
/// wants the device info on login too. Making the header a client default covers
/// every request.
pub(super) fn configuration(
    server_url: &str,
    device: &Device,
    token: Option<&str>,
) -> Result<Configuration> {
    if let Some(token) = token {
        logging::hide(token);
    }
    let mut auth = HeaderValue::from_str(&auth_header(device, token))
        .map_err(|e| Error::Decode(e.to_string()))?;
    auth.set_sensitive(true);

    let client = reqwest::Client::builder()
        .default_headers(HeaderMap::from_iter([(AUTHORIZATION, auth)]))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        // Connecting again would slow down the first click after a while.
        .pool_idle_timeout(Duration::from_secs(600))
        .http2_keep_alive_interval(Duration::from_secs(45))
        .http2_keep_alive_while_idle(true)
        .http2_adaptive_window(true)
        .build()?;

    Ok(Configuration {
        base_path: server_url.to_string(),
        user_agent: Some(format!("{APP_NAME}/{APP_VERSION}")),
        client: configuration::Client(client),
        ..Default::default()
    })
}

pub(super) fn auth_header(device: &Device, token: Option<&str>) -> String {
    // Values are percent-encoded; the server decodes them.
    let mut header = format!(
        r#"MediaBrowser Client="{APP_NAME}", Version="{APP_VERSION}", Device="{}", DeviceId="{}""#,
        urlencode(&device.name),
        urlencode(&device.id),
    );
    if let Some(token) = token {
        header += &format!(r#", Token="{}""#, urlencode(token));
    }
    header
}
