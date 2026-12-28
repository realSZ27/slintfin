//! A client for Seerr (also called Jellyseerr before), where users request movies and
//! shows that the Jellyfin server doesn't have.
//!
//! The user only has to know its address: Seerr accepts Jellyfin's Quick Connect, and
//! the app can approve the code itself, because it is logged in to Jellyfin.
//!
//! * [`title`]: what Seerr knows about a movie or show

pub mod title;

use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};

use jellyfin_api::apis::configuration::Client as Http;
use reqwest::{Method, StatusCode, Url, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{jellyfin, logging};
use title::{Details, Results};
pub use title::{Id, Kind, State, Summary, Title};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// The session is over, or was never there.
    SignedOut,
    /// Quick Connect doesn't work with this server. The password might.
    NoQuickConnect(String),
    /// Something else that Seerr says, in its own words.
    Refused(String),
    Network(reqwest::Error),
    /// There is something else at this address.
    NotSeerr,
    Decode(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::SignedOut => write!(f, "please connect to it again in the settings"),
            Error::NoQuickConnect(reason) => write!(f, "Quick Connect doesn't work: {reason}"),
            Error::Refused(message) => write!(f, "{message}"),
            Error::Network(e) => write!(f, "could not reach it: {}", jellyfin::cause(e)),
            Error::NotSeerr => write!(f, "there is no Seerr server at this address"),
            Error::Decode(e) => write!(f, "unexpected response: {e}"),
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        Error::Network(e.without_url())
    }
}

/// What to keep to stay signed in. The cookies are a credential.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub url: String,
    user_id: i64,
    pub user_name: String,
    cookies: BTreeMap<String, String>,
}

/// Cheap to clone.
#[derive(Clone)]
pub struct Client {
    url: String,
    user_id: i64,
    pub user_name: String,
    cookies: Arc<Mutex<BTreeMap<String, String>>>,
}

/// Which seasons can be requested depends on this.
#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Rules {
    /// Single seasons, instead of whole shows.
    #[serde(default = "yes")]
    partial_requests_enabled: bool,
    #[serde(default)]
    enable_special_episodes: bool,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct User {
    id: i64,
    #[serde(default)]
    display_name: String,
}

/// Without the login of anything, so that images can be from anywhere.
static HTTP: LazyLock<Http> = LazyLock::new(|| {
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .user_agent(concat!("Slintfin/", env!("CARGO_PKG_VERSION")))
        .build();
    Http(client.unwrap_or_default())
});

impl Client {
    pub fn from_session(session: Session) -> Self {
        for value in session.cookies.values().filter(|value| value.len() >= 16) {
            logging::hide(value);
        }
        Client {
            url: session.url,
            user_id: session.user_id,
            user_name: session.user_name,
            cookies: Arc::new(Mutex::new(session.cookies)),
        }
    }

    pub fn session(&self) -> Session {
        Session {
            url: self.url.clone(),
            user_id: self.user_id,
            user_name: self.user_name.clone(),
            cookies: self.cookies.lock().unwrap().clone(),
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Signs in as the user of `jellyfin`. `password` is the one for Jellyfin, for
    /// servers without Quick Connect.
    pub async fn connect(
        address: &str,
        jellyfin: &jellyfin::Client,
        password: Option<&str>,
    ) -> Result<Self> {
        let mut client = Self::find(address).await?;
        let user: User = match password {
            Some(password) => {
                let name = &jellyfin.session().user_name;
                let login = json!({ "username": name, "password": password });
                let user = client.post("/auth/jellyfin", login).await;
                user.map_err(|e| match e {
                    Error::SignedOut => Error::Refused("wrong password".to_string()),
                    e => e,
                })?
            }
            None => {
                let secret = client.quick_connect(jellyfin).await?;
                let path = "/auth/jellyfin/quickconnect/authenticate";
                client.post(path, json!({ "secret": secret })).await?
            }
        };
        client.user_id = user.id;
        client.user_name = user.display_name;
        if client.user_name.is_empty() {
            // Seerr leaves it out the first time.
            client.user_name = jellyfin.session().user_name.clone();
        }
        Ok(client)
    }

    /// Finds the server at an address the way people write them.
    async fn find(address: &str) -> Result<Self> {
        let mut result = Err(Error::NotSeerr);
        for url in candidate_urls(address) {
            match Self::find_at(&url).await {
                Ok(client) => return Ok(client),
                // Says more than that the other ones could not be reached.
                Err(Error::NotSeerr) => result = Err(Error::NotSeerr),
                Err(e) if !matches!(result, Err(Error::Network(_))) => result = Err(e),
                Err(_) => {}
            }
        }
        result
    }

    async fn find_at(url: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Status {
            version: String,
        }
        const PATH: &str = "/api/v1/status";
        let request = HTTP
            .request(Method::GET, format!("{url}{PATH}"))
            .build()
            .map_err(|_| Error::NotSeerr)?;
        let response = HTTP.execute(request).await?;
        // After redirects, for example to https. Those would turn a POST into a GET.
        let url = response.url().as_str().strip_suffix(PATH);
        let url = url.ok_or(Error::NotSeerr)?.to_string();
        let client = Client {
            url,
            user_id: 0,
            user_name: String::new(),
            cookies: Arc::default(),
        };
        client.keep_cookies(&response);
        let status: Status = response.json().await.map_err(|_| Error::NotSeerr)?;
        log::info!("found Seerr {}", status.version);
        Ok(client)
    }

    /// Returns the secret of an approved request to sign in.
    async fn quick_connect(&self, jellyfin: &jellyfin::Client) -> Result<String> {
        #[derive(Deserialize)]
        struct Started {
            code: String,
            secret: String,
        }
        let path = "/auth/jellyfin/quickconnect/initiate";
        let started: Started = match self.post(path, json!({})).await {
            Ok(started) => started,
            Err(Error::Network(e)) => return Err(Error::Network(e)),
            // It is turned off in Jellyfin, or Seerr is too old, or uses Emby or Plex.
            Err(e) => return Err(Error::NoQuickConnect(e.to_string())),
        };
        logging::hide(&started.secret);
        let approved = jellyfin.approve_quick_connect(&started.code).await;
        // Fails if Seerr belongs to another Jellyfin server.
        approved.map_err(|e| Error::NoQuickConnect(e.to_string()))?;
        Ok(started.secret)
    }

    /// Best effort.
    pub async fn sign_out(self) {
        if let Err(e) = self.post::<Value>("/auth/logout", json!({})).await {
            log::warn!("could not sign out of Seerr: {e}");
        }
    }

    /// Movies and shows that are not completely in the library.
    pub async fn search(&self, text: &str) -> Result<Vec<Summary>> {
        // Seerr rejects a "+" for a space.
        let text = jellyfin_api::apis::urlencode(text);
        let results: Results = self.get(&format!("/search?query={text}&page=1")).await?;
        Ok(results.missing())
    }

    pub async fn title(&self, id: Id) -> Result<Title> {
        let details = async { self.get::<Details>(&id.path()).await };
        let rules = async {
            match id.kind {
                Kind::Movie => Ok(None),
                Kind::Show => self.get::<Rules>("/settings/public").await.map(Some),
            }
        };
        let (details, rules) = tokio::try_join!(details, rules)?;
        Ok(Title::new(id, details, rules, self.user_id))
    }

    pub async fn similar(&self, id: Id) -> Result<Vec<Summary>> {
        let path = format!("{}/recommendations?page=1", id.path());
        let results: Results = self.get(&path).await?;
        Ok(results.missing())
    }

    /// `seasons` are the numbers of those to request, for a show.
    pub async fn request(&self, id: Id, seasons: &[i32]) -> Result<()> {
        let mut request = json!({ "mediaType": id.kind.name(), "mediaId": id.tmdb, "is4k": false });
        if id.kind == Kind::Show {
            request["seasons"] = json!(seasons);
        }
        self.post::<Value>("/request", request).await.map(drop)
    }

    pub async fn cancel(&self, request: i64) -> Result<()> {
        let path = format!("/request/{request}");
        self.send(Method::DELETE, &path, None).await.map(drop)
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let body = self.send(Method::GET, path, None).await?;
        serde_json::from_str(&body).map_err(|e| Error::Decode(e.to_string()))
    }

    async fn post<T: DeserializeOwned>(&self, path: &str, body: Value) -> Result<T> {
        let body = self.send(Method::POST, path, Some(body)).await?;
        serde_json::from_str(&body).map_err(|e| Error::Decode(e.to_string()))
    }

    async fn send(&self, method: Method, path: &str, body: Option<Value>) -> Result<String> {
        let is_get = method == Method::GET;
        let url = format!("{}/api/v1{path}", self.url);
        let mut request = HTTP.request(method, url);
        let cookies = self.cookies.lock().unwrap().clone();
        if !cookies.is_empty() {
            let cookies = cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"));
            let cookies = cookies.collect::<Vec<_>>().join("; ");
            request = request.header(header::COOKIE, cookies);
        }
        // Only there if this protection is turned on in Seerr.
        if let Some(token) = cookies.get("XSRF-TOKEN") {
            request = request.header("X-XSRF-TOKEN", token);
        }
        if let Some(body) = body {
            request = request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string());
        }
        let response = HTTP.execute(request.build()?).await?;
        self.keep_cookies(&response);
        let status = response.status();
        let body = response.text().await?;
        // This one means that there was nothing left to request.
        if status.is_success() && status != StatusCode::ACCEPTED {
            return Ok(body);
        }
        Err(match status {
            StatusCode::UNAUTHORIZED => Error::SignedOut,
            // Everybody may read, but not everybody may request.
            StatusCode::FORBIDDEN if is_get => Error::SignedOut,
            status => Error::Refused(message(&body).unwrap_or_else(|| match status {
                StatusCode::NOT_FOUND => "it doesn't know this, maybe it is too old".to_string(),
                status => format!("the server returned status {status}"),
            })),
        })
    }

    fn keep_cookies(&self, response: &reqwest::Response) {
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let pair = cookie
                .to_str()
                .ok()
                .and_then(|cookie| cookie.split(';').next());
            if let Some((name, value)) = pair.and_then(|pair| pair.split_once('=')) {
                // Short ones are no secrets, and could be a part of anything.
                if value.len() >= 16 && name != "XSRF-TOKEN" {
                    logging::hide(value);
                }
                let mut cookies = self.cookies.lock().unwrap();
                cookies.insert(name.trim().to_string(), value.trim().to_string());
            }
        }
    }
}

/// The error message in a response.
fn message(body: &str) -> Option<String> {
    let body: Value = serde_json::from_str(body).ok()?;
    let message = body["message"]
        .as_str()
        .or_else(|| body["error"].as_str())?;
    // Some are codes, meant for Seerr's own pages.
    let is_code = message.chars().all(|c| c.is_ascii_uppercase() || c == '_');
    Some(match message {
        "INVALID_CREDENTIALS" => "wrong password".to_string(),
        code if is_code => code.to_lowercase().replace('_', " "),
        message => message.trim_end_matches('.').to_string(),
    })
}

fn candidate_urls(address: &str) -> Vec<String> {
    let mut urls = jellyfin::candidate_urls(address);
    // Maybe copied from a browser, with some page behind the address.
    for url in urls.clone() {
        if let Ok(url) = Url::parse(&url) {
            let origin = url.origin().ascii_serialization();
            if url.has_host() && !urls.contains(&origin) {
                urls.push(origin);
            }
        }
    }
    urls
}

/// Downloads a poster, backdrop or photo, from where Seerr's own pages have them.
/// `width` is the least that it should have.
pub async fn image(path: &str, width: u32) -> Result<Vec<u8>> {
    let size = [185, 342, 500, 780].into_iter().find(|size| *size >= width);
    let url = format!("https://image.tmdb.org/t/p/w{}{path}", size.unwrap_or(1280));
    let response = HTTP
        .execute(HTTP.request(Method::GET, url).build()?)
        .await?;
    Ok(response.error_for_status()?.bytes().await?.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            candidate_urls("seerr.example.com"),
            ["https://seerr.example.com", "http://seerr.example.com"]
        );
        assert_eq!(
            candidate_urls(" http://10.0.0.2:5055/search?query=a "),
            [
                "http://10.0.0.2:5055/search?query=a",
                "http://10.0.0.2:5055"
            ]
        );
        assert!(candidate_urls("").is_empty());
    }

    #[test]
    fn messages() {
        let quota = r#"{"message":"Movie Quota exceeded."}"#;
        assert_eq!(message(quota).as_deref(), Some("Movie Quota exceeded"));
        let code = r#"{"message":"NO_ADMIN_USER"}"#;
        assert_eq!(message(code).as_deref(), Some("no admin user"));
        assert_eq!(message("<html>"), None);
    }
}
