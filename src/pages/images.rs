//! Downloads images in the background and hands them to the UI one by one.
//!
//! A decoded poster takes about 0.5 MB, twice: once here and once on the GPU.
//! So pages only hold the images they are showing. What's kept beyond that is
//! the compressed file, which is about 20 times smaller.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use slint::SharedPixelBuffer;
use tokio::{sync::Semaphore, task::JoinSet};

use super::Load;
use crate::App;
use crate::jellyfin::{Client, ImageRef};

const MAX_DOWNLOADS: usize = 8;
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;

type Key = (ImageRef, u32);

pub struct Images {
    slots: Semaphore,
    cache: Mutex<Cache>,
}

/// Recently downloaded files. Makes scrolling and going back instant.
#[derive(Default)]
struct Cache {
    files: HashMap<Key, Arc<Vec<u8>>>,
    bytes: usize,
}

impl Default for Images {
    fn default() -> Self {
        Images {
            slots: Semaphore::new(MAX_DOWNLOADS),
            cache: Mutex::default(),
        }
    }
}

impl Images {
    pub fn clear(&self) {
        *self.cache.lock().unwrap() = Cache::default();
    }
}

impl Cache {
    fn insert(&mut self, key: Key, file: Arc<Vec<u8>>) {
        if self.bytes + file.len() > MAX_CACHED_BYTES {
            *self = Cache::default();
        }
        self.bytes += file.len();
        if let Some(old) = self.files.insert(key, file) {
            self.bytes -= old.len();
        }
    }
}

/// An image, and what to do with it once it's there.
pub struct Job {
    pub image: ImageRef,
    pub width: u32,
    pub show: Box<dyn FnOnce(&App, slint::Image) + Send>,
}

pub async fn load_all(load: &Load, client: &Client, jobs: Vec<Job>) {
    // Dropping the set, when the page is closed, cancels the downloads.
    let mut tasks = JoinSet::new();
    for job in jobs {
        let (load, client) = (load.clone(), client.clone());
        tasks.spawn(async move { load_one(&load, &client, job).await });
    }
    while tasks.join_next().await.is_some() {}
}

pub async fn load_one(load: &Load, client: &Client, job: Job) {
    let images = &load.ctx.0.images;
    let _slot = images.slots.acquire().await;
    // A missing image is not worth an error; the title stays visible.
    let Some(file) = fetch(images, client, (job.image, job.width)).await else {
        return;
    };
    show_file(load, &file, job.show);
}

/// Decodes an image file.
pub fn show_file(load: &Load, file: &[u8], show: impl FnOnce(&App, slint::Image) + Send + 'static) {
    let Ok(decoded) = image::load_from_memory(file) else {
        return;
    };
    // Posters rarely have transparency; without it they need a quarter less.
    if decoded.color().has_alpha() {
        let decoded = decoded.into_rgba8();
        let (width, height) = decoded.dimensions();
        let pixels = SharedPixelBuffer::clone_from_slice(decoded.as_raw(), width, height);
        load.ui(move |app| show(app, slint::Image::from_rgba8(pixels)));
    } else {
        let decoded = decoded.into_rgb8();
        let (width, height) = decoded.dimensions();
        let pixels = SharedPixelBuffer::clone_from_slice(decoded.as_raw(), width, height);
        load.ui(move |app| show(app, slint::Image::from_rgb8(pixels)));
    }
}

async fn fetch(images: &Images, client: &Client, key: Key) -> Option<Arc<Vec<u8>>> {
    let cached = images.cache.lock().unwrap().files.get(&key).cloned();
    if cached.is_some() {
        return cached;
    }
    let file = Arc::new(client.image(&key.0, key.1).await.ok()?);
    images.cache.lock().unwrap().insert(key, file.clone());
    Some(file)
}
