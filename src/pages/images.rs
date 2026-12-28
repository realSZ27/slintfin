//! Downloads images. The files are kept on disk, so that they are only downloaded
//! once. In memory there are only the images that the UI is showing: a decoded
//! poster takes about 0.3 MB, twice (once here and once on the GPU).

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

use slint::{ComponentHandle, Rgb8Pixel, Rgba8Pixel, SharedPixelBuffer};
use tokio::sync::Semaphore;

use crate::jellyfin::{Client, ImageRef};
use crate::{App, seerr, storage};

const MAX_DOWNLOADS: usize = 12;
const MAX_DECODERS: usize = 4;
/// What [`Images::trim`] leaves on disk, in bytes.
const MAX_DISK: u64 = 256 * 1024 * 1024;

/// Where an image is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Jellyfin(ImageRef),
    /// A path on TMDB's image server, for what isn't in the library.
    Tmdb(String),
}

impl From<ImageRef> for Source {
    fn from(image: ImageRef) -> Self {
        Source::Jellyfin(image)
    }
}

impl From<&ImageRef> for Source {
    fn from(image: &ImageRef) -> Self {
        Source::Jellyfin(image.clone())
    }
}

impl From<&Source> for Source {
    fn from(image: &Source) -> Self {
        image.clone()
    }
}

pub struct Images {
    downloads: Semaphore,
    decoders: Semaphore,
    /// `None` when there is no place for it; then nothing is kept.
    folder: Option<PathBuf>,
}

impl Default for Images {
    fn default() -> Self {
        let folder = storage::image_folder().and_then(|folder| {
            fs::create_dir_all(&folder)?;
            Ok(folder)
        });
        Images {
            downloads: Semaphore::new(MAX_DOWNLOADS),
            decoders: Semaphore::new(MAX_DECODERS),
            folder: folder
                .inspect_err(|e| log::warn!("images won't be kept: {e}"))
                .ok(),
        }
    }
}

impl Images {
    /// `width` is in physical pixels, see [`pixels`]. `None` if there is no such
    /// image; that's not worth an error, the UI shows a title or an icon instead.
    pub async fn load(
        &self,
        client: &Client,
        image: impl Into<Source>,
        width: u32,
    ) -> Option<Picture> {
        let image = image.into();
        let file = self.fetch(client, &image, width).await?;
        let picture = self.decode(file).await;
        if picture.is_none()
            && let Some(path) = self.path(&image, width)
        {
            let _ = tokio::fs::remove_file(path).await;
        }
        picture
    }

    /// The file, from disk or else from the server.
    pub async fn fetch(
        &self,
        client: &Client,
        image: impl Into<Source>,
        width: u32,
    ) -> Option<Vec<u8>> {
        let image = image.into();
        let path = self.path(&image, width);
        if let Some(path) = &path
            && let Ok(file) = tokio::fs::read(path).await
        {
            return Some(file);
        }
        let _slot = self.downloads.acquire().await;
        let file = match &image {
            Source::Jellyfin(image) => client.image(image, width).await.ok()?,
            Source::Tmdb(path) => seerr::image(path, width).await.ok()?,
        };
        if let Some(path) = &path
            && let Err(e) = write(path, &file).await
        {
            log::warn!("could not keep an image: {e}");
        }
        Some(file)
    }

    pub async fn decode(&self, file: Vec<u8>) -> Option<Picture> {
        let _slot = self.decoders.acquire().await;
        let picture = tokio::task::spawn_blocking(move || Picture::decode(&file));
        picture.await.ok()?
    }

    /// The tag changes whenever the image does, so files never get outdated.
    fn path(&self, image: &Source, width: u32) -> Option<PathBuf> {
        let safe = |text: &str| -> String {
            let text = text.chars();
            text.filter(char::is_ascii_alphanumeric).collect()
        };
        let name = match image {
            Source::Jellyfin(image) => {
                let (id, tag) = (image.item_id.simple(), safe(&image.tag));
                format!("{id}-{}-{tag}-{width}", image.kind)
            }
            Source::Tmdb(path) => format!("tmdb-{}-{width}", safe(path)),
        };
        Some(self.folder.as_ref()?.join(name))
    }

    /// Deletes all files.
    pub fn clear(&self) {
        self.delete_oldest(0);
    }

    /// Deletes the oldest files if there are too many.
    pub fn trim(&self) {
        self.delete_oldest(MAX_DISK);
    }

    fn delete_oldest(&self, keep: u64) {
        let Some(folder) = &self.folder else { return };
        if let Err(e) = delete_oldest(folder, keep) {
            log::warn!("could not clean up the images: {e}");
        }
    }
}

fn delete_oldest(folder: &Path, keep: u64) -> io::Result<()> {
    let mut files = Vec::new();
    for file in fs::read_dir(folder)? {
        let file = file?;
        let data = file.metadata()?;
        if data.is_file() {
            let modified = data.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            files.push((modified, data.len(), file.path()));
        }
    }
    let mut total: u64 = files.iter().map(|(_, size, _)| size).sum();
    files.sort();
    for (_, size, path) in files {
        if total <= keep {
            break;
        }
        fs::remove_file(path)?;
        total -= size;
    }
    Ok(())
}

/// Never leaves half a file at `path`.
async fn write(path: &Path, file: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let number = COUNTER.fetch_add(1, Ordering::Relaxed);
    let temporary = path.with_file_name(format!("{}-{number}.part", std::process::id()));
    tokio::fs::write(&temporary, file).await?;
    tokio::fs::rename(&temporary, path).await
}

/// A decoded image that, unlike Slint's, can move between threads.
pub enum Picture {
    Rgb(SharedPixelBuffer<Rgb8Pixel>),
    Rgba(SharedPixelBuffer<Rgba8Pixel>),
}

impl Picture {
    fn decode(file: &[u8]) -> Option<Self> {
        let decoded = image::load_from_memory(file).ok()?;
        // Posters rarely have transparency; without it they need a quarter less.
        Some(if decoded.color().has_alpha() {
            let decoded = decoded.into_rgba8();
            let (width, height) = decoded.dimensions();
            let pixels = SharedPixelBuffer::clone_from_slice(decoded.as_raw(), width, height);
            Picture::Rgba(pixels)
        } else {
            let decoded = decoded.into_rgb8();
            let (width, height) = decoded.dimensions();
            let pixels = SharedPixelBuffer::clone_from_slice(decoded.as_raw(), width, height);
            Picture::Rgb(pixels)
        })
    }

    pub fn into_image(self) -> slint::Image {
        match self {
            Picture::Rgb(pixels) => slint::Image::from_rgb8(pixels),
            Picture::Rgba(pixels) => slint::Image::from_rgba8(pixels),
        }
    }
}

/// How many pixels something with this width in the `.slint` files has on the
/// screen of the window. More than twice as many wouldn't look any better.
pub fn pixels(app: &App, width: f32) -> u32 {
    (width * app.window().scale_factor().clamp(1.0, 2.0)).ceil() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_the_oldest_files() {
        let folder = std::env::temp_dir().join(format!("slintfin-test-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for (age, name) in ["new", "old", "older"].into_iter().enumerate() {
            let file = fs::File::create(folder.join(name)).unwrap();
            file.set_len(10).unwrap();
            let time = SystemTime::now() - std::time::Duration::from_secs(age as u64 * 60);
            file.set_modified(time).unwrap();
        }
        delete_oldest(&folder, 30).unwrap();
        assert!(folder.join("older").exists());
        delete_oldest(&folder, 15).unwrap();
        assert!(folder.join("new").exists());
        assert!(!folder.join("old").exists() && !folder.join("older").exists());
        delete_oldest(&folder, 0).unwrap();
        fs::remove_dir(&folder).unwrap();
    }
}
