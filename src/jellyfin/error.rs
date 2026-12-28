use jellyfin_api::apis;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// Wrong credentials, or the saved token was revoked: show the login page.
    Unauthorized,
    /// The server answered with some other error status.
    Http {
        status: u16,
        body: String,
    },
    /// The server could not be reached.
    Network(reqwest::Error),
    /// The response did not look like what the bindings expect.
    Decode(String),
    /// The server has no way to play this item for us.
    NotPlayable,
    InvalidUrl(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unauthorized => write!(f, "not logged in, or wrong username or password"),
            // Proxies and the server itself may answer with a whole HTML page, or
            // with JSON.
            Error::Http { status, body }
                if body.is_empty() || body.len() > 200 || body.starts_with(['<', '{']) =>
            {
                write!(f, "server returned status {status}")
            }
            Error::Http { status, body } => write!(f, "server returned status {status}: {body}"),
            Error::Network(e) => write!(f, "could not reach the server: {}", cause(e)),
            Error::Decode(e) => write!(f, "unexpected response from the server: {e}"),
            Error::NotPlayable => write!(f, "this item cannot be played"),
            Error::InvalidUrl(url) => write!(f, "invalid server address: {url}"),
        }
    }
}

impl std::error::Error for Error {}

/// What reqwest says itself is only "error sending request".
pub(crate) fn cause(error: &reqwest::Error) -> String {
    let mut cause: &dyn std::error::Error = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Some URLs carry the access token; keep it out of error messages.
        Error::Network(e.without_url())
    }
}

impl<T> From<apis::Error<T>> for Error {
    fn from(e: apis::Error<T>) -> Self {
        match e {
            apis::Error::Reqwest(e) => e.into(),
            apis::Error::Serde(e) => Error::Decode(e.to_string()),
            apis::Error::Io(e) => Error::Decode(e.to_string()),
            apis::Error::ResponseError(r) => Error::from_status(r.status, r.content),
        }
    }
}

impl Error {
    pub(super) fn from_status(status: reqwest::StatusCode, body: String) -> Self {
        if !body.is_empty() {
            let start: String = body.chars().take(500).collect();
            log::warn!("the server says: {start}");
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            Error::Unauthorized
        } else {
            Error::Http {
                status: status.as_u16(),
                body,
            }
        }
    }

    pub(super) fn missing(field: &str) -> Self {
        Error::Decode(format!("missing field `{field}`"))
    }
}
