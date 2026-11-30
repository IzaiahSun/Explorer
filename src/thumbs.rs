//! Thumbnails for pictures, videos, PDFs and documents, made inside the app by the system's
//! Quick Look framework (QLThumbnailGenerator), so no helper process is started.
//! Files that can't have a thumbnail are remembered and not asked again.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use block2::RcBlock;
use objc2::AnyThread;
use objc2::rc::Retained;
use objc2_app_kit::NSImage;
use objc2_foundation::{NSError, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes, QLThumbnailGenerator, QLThumbnailRepresentation,
};

use crate::kit::ns;

pub fn eligible(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "heic" | "heif" | "webp" | "tif" | "tiff" | "bmp" | "svg" | "psd" | "raw" | "cr2" | "nef" | "dng" | "arw"
            | "mp4" | "mov" | "m4v" | "avi" | "mkv" | "webm" | "pdf" | "key" | "pages" | "numbers" | "docx" | "xlsx" | "pptx" | "rtf" | "usdz"
    )
}

/// An image handed over from Quick Look's queue to the main thread.
struct Sent(Option<Retained<NSImage>>);
// SAFETY: the image is created by Quick Look and only read afterwards (on the main thread).
unsafe impl Send for Sent {}

static DONE: Mutex<Vec<(PathBuf, Sent)>> = Mutex::new(Vec::new());

thread_local! {
    static READY: RefCell<HashMap<PathBuf, Retained<NSImage>>> = RefCell::new(HashMap::new());
    static PENDING: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
    static FAILED: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

/// Asks Quick Look for thumbnails of these files (only the ones still needed).
pub fn request(paths: impl IntoIterator<Item = PathBuf>) {
    let generator = unsafe { QLThumbnailGenerator::sharedGenerator() };
    for p in paths {
        let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !eligible(&ext) {
            continue;
        }
        let known = READY.with(|r| r.borrow().contains_key(&p)) || PENDING.with(|s| s.borrow().contains(&p)) || FAILED.with(|s| s.borrow().contains(&p));
        if known {
            continue;
        }
        PENDING.with(|s| s.borrow_mut().insert(p.clone()));
        let url = NSURL::fileURLWithPath(&ns(&p.to_string_lossy()));
        let req = unsafe {
            QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
                QLThumbnailGenerationRequest::alloc(),
                &url,
                objc2_foundation::NSSize::new(256.0, 256.0),
                2.0,
                QLThumbnailGenerationRequestRepresentationTypes::Thumbnail,
            )
        };
        let path = p.clone();
        let block = RcBlock::new(move |rep: *mut QLThumbnailRepresentation, _err: *mut NSError| {
            let img = if rep.is_null() { None } else { Some(unsafe { (*rep).NSImage() }) };
            DONE.lock().unwrap().push((path.clone(), Sent(img)));
        });
        unsafe { generator.generateBestRepresentationForRequest_completionHandler(&req, &block) };
    }
}

/// Files whose thumbnails arrived since the last call (successful ones only).
pub fn take_done() -> Vec<PathBuf> {
    let done = std::mem::take(&mut *DONE.lock().unwrap());
    let mut ready = vec![];
    for (p, Sent(img)) in done {
        PENDING.with(|s| s.borrow_mut().remove(&p));
        match img {
            Some(i) => {
                READY.with(|r| r.borrow_mut().insert(p.clone(), i));
                ready.push(p);
            }
            None => {
                FAILED.with(|s| s.borrow_mut().insert(p));
            }
        }
    }
    ready
}

/// The thumbnail of `p`, if one is ready.
pub fn image(p: &Path) -> Option<Retained<NSImage>> {
    READY.with(|r| r.borrow().get(p).cloned())
}

/// Forgets a file's thumbnail (it changed on disk).
pub fn forget(p: &Path) {
    READY.with(|r| r.borrow_mut().remove(p));
    FAILED.with(|s| s.borrow_mut().remove(p));
}

/// Earlier versions kept thumbnails made by `qlmanage` on disk; they aren't used any more.
pub fn remove_old_cache() {
    let old = crate::config::home().join("Library/Caches/WinExplorer/thumbs");
    if old.is_dir() {
        let _ = std::fs::remove_dir_all(old);
    }
}
