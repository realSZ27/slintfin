//! Posters, backdrops and logos.

use jellyfin_api::apis::urlencode;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Client, Error, ImageType, Result};

/// Points at an image that exists on the server. The tag changes whenever the
/// image does, so an `ImageRef` plus width works as a cache key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageRef {
    pub item_id: Uuid,
    pub kind: ImageType,
    pub tag: String,
}

impl Client {
    /// The server scales the image down to `max_width` pixels.
    pub fn image_url(&self, image: &ImageRef, max_width: u32) -> String {
        format!(
            "{}/Items/{}/Images/{}?maxWidth={max_width}&quality=90&tag={}",
            self.config.base_path,
            image.item_id,
            image.kind,
            urlencode(&image.tag),
        )
    }

    /// Downloads the encoded image (usually JPEG, PNG or WebP).
    pub async fn image(&self, image: &ImageRef, max_width: u32) -> Result<Vec<u8>> {
        self.download(self.image_url(image, max_width)).await
    }

    pub(super) async fn download(&self, url: String) -> Result<Vec<u8>> {
        let client = &self.config.client;
        let request = client.request(Method::GET, url).build()?;
        let response = client.execute(request).await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(Error::from_status(status, body));
        }
        Ok(response.bytes().await?.to_vec())
    }
}
