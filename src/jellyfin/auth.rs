//! Finding a server, logging in and out, and user info.

use jellyfin_api::{
    apis::{
        authentication_api as api, configuration::Configuration, session_api, system_api,
        urlencode, user_api,
    },
    models as dto,
};

use super::{Client, Device, Error, Result, Session, User, client::configuration};

/// A server we can reach but are not logged in to.
#[derive(Clone, Debug)]
pub struct Server {
    config: Configuration,
    device: Device,
    /// Display name chosen by the server's admin.
    pub name: String,
    pub version: String,
}

/// A pending Quick Connect login. Show `code` to the user, who enters it in a
/// client that is already logged in.
#[derive(Clone)]
pub struct QuickConnect {
    pub code: String,
    secret: String,
}

impl Server {
    /// Checks that `address` is a Jellyfin server. Without `http(s)://`, https
    /// is tried first, then http; see [`Server::url`] for which one was used.
    pub async fn connect(address: &str, device: Device) -> Result<Self> {
        let mut result = Err(Error::InvalidUrl(address.to_string()));
        for url in candidate_urls(address) {
            result = Self::connect_url(&url, device.clone()).await;
            if result.is_ok() {
                break;
            }
        }
        result
    }

    async fn connect_url(url: &str, device: Device) -> Result<Self> {
        reqwest::Url::parse(url).map_err(|_| Error::InvalidUrl(url.to_string()))?;
        let config = configuration(url, &device, None)?;
        let info = system_api::get_public_system_info(&config).await?;
        Ok(Server {
            config,
            device,
            name: info.server_name.flatten().unwrap_or_default(),
            version: info.version.flatten().unwrap_or_default(),
        })
    }

    pub fn url(&self) -> &str {
        &self.config.base_path
    }

    /// Users the server lists on its login page. Often empty, since users can
    /// be hidden, so always offer a username field as well.
    pub async fn public_users(&self) -> Result<Vec<User>> {
        let users = user_api::get_public_users(&self.config).await?;
        users.into_iter().map(User::from_dto).collect()
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<Client> {
        let result = api::authenticate_user_by_name(
            &self.config,
            api::AuthenticateUserByNameParams {
                authenticate_user_by_name: dto::AuthenticateUserByName {
                    username: Some(Some(username.to_string())),
                    pw: Some(Some(password.to_string())),
                },
            },
        )
        .await?;
        self.finish_login(result)
    }

    pub async fn quick_connect_enabled(&self) -> Result<bool> {
        Ok(api::get_quick_connect_enabled(&self.config).await?)
    }

    pub async fn quick_connect(&self) -> Result<QuickConnect> {
        let result = api::initiate_quick_connect(&self.config).await?;
        Ok(QuickConnect {
            code: result.code.ok_or_else(|| Error::missing("Code"))?,
            secret: result.secret.ok_or_else(|| Error::missing("Secret"))?,
        })
    }

    /// `None` while the user has not approved the code yet. Call this every few
    /// seconds; it fails once the code has expired.
    pub async fn poll_quick_connect(&self, pending: &QuickConnect) -> Result<Option<Client>> {
        let state = api::get_quick_connect_state(
            &self.config,
            api::GetQuickConnectStateParams {
                secret: pending.secret.clone(),
            },
        )
        .await?;
        if state.authenticated != Some(true) {
            return Ok(None);
        }
        let result = api::authenticate_with_quick_connect(
            &self.config,
            api::AuthenticateWithQuickConnectParams {
                quick_connect_dto: dto::QuickConnectDto::new(pending.secret.clone()),
            },
        )
        .await?;
        self.finish_login(result).map(Some)
    }

    fn finish_login(&self, result: dto::AuthenticationResult) -> Result<Client> {
        let user = result
            .user
            .flatten()
            .ok_or_else(|| Error::missing("User"))?;
        let user = User::from_dto(*user)?;
        Client::from_session(Session {
            server_url: self.config.base_path.clone(),
            user_id: user.id,
            user_name: user.name,
            access_token: result
                .access_token
                .flatten()
                .ok_or_else(|| Error::missing("AccessToken"))?,
            device: self.device.clone(),
        })
    }
}

impl Client {
    /// Also the way to check a restored session: a revoked token gives
    /// [`Error::Unauthorized`].
    pub async fn current_user(&self) -> Result<User> {
        User::from_dto(user_api::get_current_user(&self.config).await?)
    }

    /// Lets the device or service that shows `code` sign in as this user.
    pub async fn approve_quick_connect(&self, code: &str) -> Result<()> {
        let params = api::AuthorizeQuickConnectParams {
            code: code.to_string(),
            user_id: self.user_id(),
        };
        match api::authorize_quick_connect(&self.config, params).await? {
            true => Ok(()),
            false => Err(Error::Decode("the code was not accepted".to_string())),
        }
    }

    /// The profile picture, if there is one.
    pub async fn user_image(&self) -> Result<Option<Vec<u8>>> {
        let user = self.user().await?;
        let Some(tag) = &user.image_tag else {
            return Ok(None);
        };
        let base = &self.config.base_path;
        let url = format!("{base}/UserImage?userId={}&tag={}", user.id, urlencode(tag));
        self.download(url).await.map(Some)
    }

    /// The name and version of the server.
    pub async fn server_info(&self) -> Result<(String, String)> {
        let info = system_api::get_public_system_info(&self.config).await?;
        Ok((
            info.server_name.flatten().unwrap_or_default(),
            info.version.flatten().unwrap_or_default(),
        ))
    }

    /// Revokes the token on the server. Delete the stored [`Session`] too.
    pub async fn logout(self) -> Result<()> {
        Ok(session_api::report_session_ended(&self.config).await?)
    }
}

pub(crate) fn candidate_urls(address: &str) -> Vec<String> {
    let address = address.trim().trim_end_matches('/');
    if address.is_empty() {
        vec![]
    } else if address.contains("://") {
        vec![address.to_string()]
    } else {
        vec![format!("https://{address}"), format!("http://{address}")]
    }
}
