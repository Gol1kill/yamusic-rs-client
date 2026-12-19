
use crate::config::log;
use reqwest::blocking::Client;
use sha2::{Digest, Sha256};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

const BUDGET: [usize; 2] = [32 << 20, 12 << 20];
const DISK_BUCKETS: u8 = 32;
const DISK_BYTES_PER_BUCKET: u64 = 4 << 20;
const DISK_FILES_PER_BUCKET: usize = 128;
const WORKERS: usize = 6;
const QUEUED: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ask {
    Playback,
    Viewport,
    Shown,
    Never,
    Page,
    Warm,
}

struct QueuedCover {
    key: String,
    size: u32,
    priority: Ask,
    warming: bool,
}

type Queue = Arc<(Mutex<Vec<QueuedCover>>, Condvar)>;
type Waiter = Box<dyn FnOnce(Option<&Image>)>;

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

#[derive(Default)]
struct Inner {
    cache: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    waiting: HashMap<String, Vec<Waiter>>,
    failed: HashMap<String, Instant>,
}

#[derive(Clone)]
pub struct Images {
    inner: Rc<RefCell<Inner>>,
    queue: Queue,
    lite: Rc<Cell<bool>>,
    screen: Rc<Cell<usize>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Images>> = const { RefCell::new(None) };
}

fn decode(bytes: &[u8], px: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let mut img = reader.decode().ok()?.to_rgba8();
    if img.width() > px || img.height() > px {
        let (w, h) = if img.width() >= img.height() {
            (px, (px as u64 * img.height() as u64 / img.width() as u64).max(1) as u32)
        } else {
            ((px as u64 * img.width() as u64 / img.height() as u64).max(1) as u32, px)
        };
        img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
    }
    Some(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

fn disk_path(dir: &Path, url: &str) -> PathBuf {
    let hash = Sha256::digest(url.as_bytes());
    dir.join(format!("{:02x}", hash[0] % DISK_BUCKETS)).join(format!("{hash:x}.img"))
}

fn read_cover(path: &Path, px: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    (&file).take(DISK_BYTES_PER_BUCKET + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > DISK_BYTES_PER_BUCKET {
        return None;
    }
    let image = decode(&bytes, px)?;
    let now = SystemTime::now();
    if file.metadata().and_then(|m| m.modified()).ok().and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age >= Duration::from_secs(3600)) {
        let _ = fs::OpenOptions::new().write(true).open(path).and_then(|f| f.set_modified(now));
    }
    Some(image)
}

fn store_cover(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if bytes.len() as u64 > DISK_BYTES_PER_BUCKET {
        return Ok(());
    }
    let dir = path.parent().expect("cover cache directory");
    fs::create_dir_all(dir)?;
    let lock = fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(".lock"))?;
    // A competing writer can populate this optional cache. Never occupy a
    // cover worker waiting for another process to release its bucket.
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
        Err(std::fs::TryLockError::Error(e)) => return Err(e),
    }
    let mut entries = Vec::new();
    let mut total = bytes.len() as u64;
    for entry in fs::read_dir(dir)?.filter_map(Result::ok) {
        let file = entry.path();
        if file == path || file.extension().is_none_or(|ext| ext != "img") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
            entries.push((meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), file, meta.len()));
        }
    }
    entries.sort_unstable_by_key(|(modified, _, _)| *modified);
    let mut count = entries.len() + 1;
    for (_, file, len) in entries {
        if total <= DISK_BYTES_PER_BUCKET && count <= DISK_FILES_PER_BUCKET {
            break;
        }
        if fs::remove_file(file).is_ok() {
            total -= len;
            count -= 1;
        }
    }
    if total > DISK_BYTES_PER_BUCKET || count > DISK_FILES_PER_BUCKET {
        return Ok(());
    }
    let tmp = dir.join("cover.tmp");
    if let Err(error) = fs::remove_file(&tmp) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let written = file.write_all(bytes);
    drop(file);
    let written = written.and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(tmp);
    }
    written
}

fn load_cover(dir: &Path, url: &str, px: u32, fetch: impl FnOnce() -> Result<Vec<u8>, String>) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let path = disk_path(dir, url);
    if let Some(image) = read_cover(&path, px) {
        return Some(image);
    }
    let bytes = match fetch() {
        Ok(bytes) => bytes,
        Err(e) => {
            log(format!("загрузка обложки: {e}"));
            return None;
        }
    };
    let image = decode(&bytes, px)?;
    let _ = store_cover(&path, &bytes);
    Some(image)
}

fn worker(http: Client, queue: Queue, dir: PathBuf) {
    loop {
        let (url, px) = {
            let (lock, cv) = &*queue;
            let mut q = lock.lock().unwrap();
            while q.is_empty() {
                q = cv.wait(q).unwrap();
            }
            // The currently visible screen wins over off-screen rows and warmup.
            // Newer pages win ties, so a quick navigation never drains the old page first.
            let next = q.iter().enumerate().rev().min_by_key(|(_, entry)| entry.priority)
                .map(|(i, _)| i).expect("non-empty image queue");
            let entry = q.remove(next);
            (entry.key, entry.size)
        };
        let src = url.rsplit_once('#').map_or(url.as_str(), |(u, _)| u);
        let buf = load_cover(&dir, src, px, || crate::client::download_cover(&http, src));
        let _ = slint::invoke_from_event_loop(move || {
            CURRENT.with(|c| {
                if let Some(images) = c.borrow().as_ref() {
                    images.done(url, buf);
                }
            })
        });
    }
}

impl Images {
    pub fn new(lite: bool) -> Images {
        let http = crate::client::media_client().timeout(Duration::from_secs(12)).build().expect("http client");
        let queue: Queue = Default::default();
        let dir = crate::config::cache_dir().join("covers-v1");
        for i in 0..WORKERS {
            let (http, queue, dir) = (http.clone(), queue.clone(), dir.clone());
            std::thread::Builder::new().name(format!("img{i}")).spawn(move || worker(http, queue, dir)).expect("img thread");
        }
        let images = Images { inner: Default::default(), queue, lite: Rc::new(Cell::new(lite)), screen: Default::default() };
        CURRENT.with(|c| *c.borrow_mut() = Some(images.clone()));
        images
    }

    pub fn cached(&self, url: &str, px: u32) -> Option<Image> {
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        let e = inner.cache.get_mut(&format!("{url}#{px}"))?;
        e.tick = tick;
        Some(e.image.clone())
    }

    pub fn get(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Never, |image| {
            if let Some(image) = image { f(image); }
        })
    }

    pub fn get_result(&self, url: &str, px: u32, f: impl FnOnce(Option<&Image>) + 'static) {
        self.request(url, px, Ask::Playback, f)
    }

    pub fn get_cancellable(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Page, |image| {
            if let Some(image) = image { f(image); }
        })
    }

    pub fn get_shown(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, Ask::Shown, |image| {
            if let Some(image) = image { f(image); }
        })
    }

    pub fn warm(&self, url: &str, px: u32) {
        self.request(url, px, Ask::Warm, |_| {});
    }

    /// Count only uncached images for this viewport. Joining the existing
    /// request promotes it in the queue, without issuing another download.
    pub fn prepare(&self, covers: Vec<(String, u32)>) -> Rc<Cell<usize>> {
        let left = Rc::new(Cell::new(0usize));
        let mut seen = std::collections::HashSet::new();
        for (url, size) in covers.into_iter().rev() {
            if !seen.insert((url.clone(), size)) || self.cached(&url, size).is_some() { continue; }
            let pending = left.clone();
            pending.set(pending.get() + 1);
            self.request(&url, size, Ask::Viewport, move |_| pending.set(pending.get().saturating_sub(1)));
        }
        left
    }

    pub fn retry_failed(&self) {
        self.inner.borrow_mut().failed.clear();
    }

    pub fn warm_budget(&self) -> usize {
        self.budget() * 3 / 4
    }

    fn request(&self, url: &str, px: u32, ask: Ask, f: impl FnOnce(Option<&Image>) + 'static) {
        if url.trim_start_matches("https://").is_empty() {
            f(None);
            return;
        }
        let key = format!("{url}#{px}");
        let url = key.as_str();
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(e) = inner.cache.get_mut(url) {
            e.tick = tick;
            let image = e.image.clone();
            drop(inner);
            f(Some(&image));
            return;
        }
        if inner.failed.get(url).is_some_and(|at| at.elapsed() < Duration::from_secs(8)) {
            drop(inner);
            f(None);
            return;
        }
        inner.failed.remove(url);
        let first = !inner.waiting.contains_key(url);
        if !first && ask == Ask::Warm { return; }
        inner.waiting.entry(url.to_string()).or_default().push(Box::new(f));
        drop(inner);
        let (lock, cv) = &*self.queue;
        let mut q = lock.lock().unwrap();
        if !first {
            if let Some(entry) = q.iter_mut().find(|entry| entry.key == url) {
                entry.priority = entry.priority.min(ask);
                entry.warming |= ask == Ask::Warm;
            }
            return;
        }
        q.push(QueuedCover { key: url.to_string(), size: px, priority: ask, warming: ask == Ask::Warm });
        let is_evictable = |entry: &QueuedCover| matches!(entry.priority, Ask::Shown | Ask::Page) && !entry.warming;
        let full = q.iter().filter(|entry| is_evictable(entry)).count() > QUEUED;
        let old = if full {
            q.iter().position(|entry| entry.priority == Ask::Page && !entry.warming)
                .or_else(|| q.iter().position(is_evictable)).map(|i| q.remove(i).key)
        } else { None };
        drop(q);
        cv.notify_one();
        if let Some(old) = old {
            self.forget(&old);
        }
    }

    fn forget(&self, key: &str) {
        let waiters = self.inner.borrow_mut().waiting.remove(key);
        drop(waiters);
    }

    pub fn cancel_pending(&self) {
        self.cancel_queued(|entry| !entry.warming && matches!(entry.priority, Ask::Page | Ask::Shown));
    }

    pub fn cancel_warm(&self) {
        self.cancel_queued(|entry| {
            entry.warming = false;
            entry.priority == Ask::Warm
        });
    }

    fn cancel_queued(&self, mut should_drop: impl FnMut(&mut QueuedCover) -> bool) {
        let (lock, _) = &*self.queue;
        let mut q = lock.lock().unwrap();
        let mut dropped = Vec::new();
        q.retain_mut(|entry| {
            if should_drop(entry) {
                dropped.push(std::mem::take(&mut entry.key));
                false
            } else {
                true
            }
        });
        drop(q);
        for u in dropped {
            self.forget(&u);
        }
    }

    fn budget(&self) -> usize {
        if self.lite.get() {
            BUDGET[1]
        } else {
            BUDGET[0].max(self.screen.get().saturating_mul(3) / 2).min(32 << 20)
        }
    }

    pub fn set_screen(&self, width: u32, height: u32) {
        self.screen.set((width as usize).saturating_mul(height as usize).saturating_mul(4));
        Self::evict(&mut self.inner.borrow_mut(), self.budget());
    }

    pub fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.failed.clear();
        inner.bytes = 0;
    }

    pub fn set_lite(&self, lite: bool) {
        self.lite.set(lite);
        let mut inner = self.inner.borrow_mut();
        Self::evict(&mut inner, self.budget());
    }

    fn evict(inner: &mut Inner, limit: usize) {
        while inner.bytes > limit && inner.cache.len() > 1 {
            let oldest = inner.cache.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()).unwrap();
            let e = inner.cache.remove(&oldest).unwrap();
            inner.bytes -= e.bytes;
        }
    }

    fn done(&self, url: String, buf: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let mut inner = self.inner.borrow_mut();
        let waiters = inner.waiting.remove(&url).unwrap_or_default();
        if buf.is_none() {
            if inner.failed.len() >= 256 { inner.failed.clear(); }
            inner.failed.insert(url.clone(), Instant::now());
        }
        let image = buf.map(|buf| {
            let bytes = buf.as_bytes().len();
            let image = Image::from_rgba8(buf);
            inner.tick += 1;
            let tick = inner.tick;
            inner.bytes += bytes;
            inner.cache.insert(url, Entry { image: image.clone(), bytes, tick });
            Self::evict(&mut inner, self.budget());
            image
        });
        drop(inner);
        for w in waiters {
            w(image.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline_images() -> Images {
        Images {
            inner: Default::default(), queue: Default::default(),
            lite: Default::default(), screen: Default::default(),
        }
    }

    #[test]
    fn viewport_joins_warmup_and_finishes_on_both_success_and_failure() {
        let images = offline_images();
        images.warm("a", 32);
        let batch = images.prepare(vec![("a".into(), 32), ("a".into(), 32), ("b".into(), 48)]);
        let other = images.prepare(vec![("b".into(), 48), ("".into(), 32)]);
        assert_eq!(batch.get(), 2);
        assert_eq!(other.get(), 1);
        images.cancel_warm();
        images.cancel_pending();
        {
            let queue = images.queue.0.lock().unwrap();
            assert_eq!(queue.len(), 2);
            assert!(queue.iter().all(|e| e.priority == Ask::Viewport));
        }
        images.done("a#32".into(), Some(SharedPixelBuffer::new(1, 1)));
        assert_eq!(batch.get(), 1);
        assert_eq!(images.prepare(vec![("a".into(), 32)]).get(), 0);
        images.done("b#48".into(), None);
        assert_eq!(batch.get(), 0);
        assert_eq!(other.get(), 0);
        assert!(images.inner.borrow().waiting.is_empty());
    }

    #[test]
    fn retry_bypasses_the_negative_cache_for_a_missing_cover() {
        let images = offline_images();
        let request = || images.prepare(vec![("a".into(), 32)]);
        let batch = request();
        assert_eq!(batch.get(), 1);
        images.done("a#32".into(), None);
        assert_eq!(batch.get(), 0);
        assert_eq!(request().get(), 0);
        images.retry_failed();
        assert_eq!(request().get(), 1);
    }

    #[test]
    fn playback_promotes_a_visible_request_without_duplicating_it() {
        let images = offline_images();
        images.warm("next", 400);
        let pending = images.prepare(vec![("next".into(), 400)]);
        let result = Rc::new(Cell::new(false));
        let shown = result.clone();
        images.get_result("next", 400, move |image| shown.set(image.is_some()));
        {
            let queue = images.queue.0.lock().unwrap();
            assert_eq!(queue.len(), 1);
            assert!(queue[0].priority == Ask::Playback);
        }
        images.done("next#400".into(), Some(SharedPixelBuffer::new(1, 1)));
        assert!(result.get());
        assert_eq!(pending.get(), 0);
    }

    #[test]
    fn busy_cache_bucket_does_not_block_the_image_worker() {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("yamusic-busy-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cover.img");
        let lock = fs::File::create(dir.join(".lock")).unwrap();
        lock.lock().unwrap();
        store_cover(&path, b"example").unwrap();
        assert!(!path.exists());
        drop(lock);
        store_cover(&path, b"example").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"example");
        fs::remove_file(path).unwrap();
        fs::remove_file(dir.join(".lock")).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn reuse_downloaded_cover_offline_at_another_size() {
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("yamusic-cover-{}-{stamp}", std::process::id()));
        let url = "https://avatars.yandex.net/get-music-content/example/32x32";
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(32, 32).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let first = load_cover(&dir, url, 16, || Ok(png.into_inner()));
        let offline = load_cover(&dir, url, 24, || Err("offline".to_owned()));
        let cached = disk_path(&dir, url);
        let _ = fs::remove_file(&cached);
        let bucket = cached.parent().unwrap();
        let _ = fs::remove_file(bucket.join(".lock"));
        let _ = fs::remove_dir(bucket);
        let _ = fs::remove_dir(dir);
        assert_eq!(first.map(|image| (image.width(), image.height())), Some((16, 16)));
        assert_eq!(offline.map(|image| (image.width(), image.height())), Some((24, 24)));
    }
}
