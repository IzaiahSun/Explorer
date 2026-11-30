//! Native macOS pieces: icons, pasteboard, trash, drag sessions.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApp, NSBitmapImageRep, NSDeviceRGBColorSpace, NSDragOperation, NSDraggingContext, NSDraggingItem,
    NSDraggingSession, NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSGraphicsContext, NSImage,
    NSImageInterpolation, NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString,
    NSPasteboardWriting, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSFileManager, NSMutableArray, NSPoint, NSRect, NSSize, NSString, NSURL};

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn ps(p: &Path) -> Retained<NSString> {
    ns(&p.to_string_lossy())
}

pub fn is_package(p: &Path) -> bool {
    NSWorkspace::sharedWorkspace().isFilePackageAtPath(&ps(p))
}

pub fn display_name(p: &Path) -> String {
    NSFileManager::defaultManager().displayNameAtPath(&ps(p)).to_string()
}

/// Renders the Finder icon of `path` into premultiplied RGBA pixels.
pub fn icon_rgba(path: &Path, px: usize) -> Option<Vec<u8>> {
    let img = NSWorkspace::sharedWorkspace().iconForFile(&ps(path));
    render_image(&img, px)
}

fn render_image(img: &NSImage, px: usize) -> Option<Vec<u8>> {
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px as isize,
            px as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (px * 4) as isize,
            32,
        )?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        ctx.setImageInterpolation(NSImageInterpolation::High);
        img.drawInRect(NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(px as f64, px as f64)));
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = rep.bitmapData();
        if data.is_null() {
            return None;
        }
        let bpr = rep.bytesPerRow() as usize;
        let mut out = Vec::with_capacity(px * px * 4);
        for y in 0..px {
            let row = std::slice::from_raw_parts(data.add(y * bpr), px * 4);
            out.extend_from_slice(row);
        }
        Some(out)
    }
}

// ---------------------------------------------------------------------------
// Pasteboard (shared with Finder)

pub fn write_files_to_pasteboard(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let mut items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let item = NSPasteboardItem::new();
        let url = NSURL::fileURLWithPath(&ps(p));
        if let Some(s) = url.absoluteString() {
            unsafe {
                item.setString_forType(&s, NSPasteboardTypeFileURL);
            }
        }
        if i == 0 {
            let text: Vec<String> = paths.iter().map(|p| p.to_string_lossy().to_string()).collect();
            unsafe {
                item.setString_forType(&ns(&text.join("\n")), NSPasteboardTypeString);
            }
        }
        items.push(ProtocolObject::from_retained(item));
    }
    pb.writeObjects(&NSArray::from_retained_slice(&items));
}

pub fn read_files_from_pasteboard() -> Vec<PathBuf> {
    files_from_pasteboard(&NSPasteboard::generalPasteboard())
}

/// File paths on a pasteboard (the clipboard, or the one a drag carries).
pub fn files_from_pasteboard(pb: &NSPasteboard) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(items) = pb.pasteboardItems() {
        for item in items.iter() {
            let s = unsafe { item.stringForType(NSPasteboardTypeFileURL) };
            if let Some(s) = s {
                if let Some(url) = NSURL::URLWithString(&s) {
                    let url = url.filePathURL().unwrap_or(url);
                    if let Some(p) = url.path() {
                        out.push(PathBuf::from(p.to_string()));
                    }
                }
            }
        }
    }
    out
}

pub fn pasteboard_change_count() -> isize {
    NSPasteboard::generalPasteboard().changeCount()
}

pub fn trash(p: &Path) -> Result<(), String> {
    let fm = NSFileManager::defaultManager();
    let url = NSURL::fileURLWithPath(&ps(p));
    fm.trashItemAtURL_resultingItemURL_error(&url, None)
        .map_err(|e| e.localizedDescription().to_string())
}

// ---------------------------------------------------------------------------
// Window helpers

/// Mouse position inside the content view, in points from the top-left.
pub fn mouse_in_view(view: usize) -> Option<(f32, f32)> {
    if view == 0 {
        return None;
    }
    let view: &NSView = unsafe { &*(view as *const NSView) };
    let window = view.window()?;
    let p = window.mouseLocationOutsideOfEventStream();
    let content = window.contentView()?;
    let h = content.frame().size.height;
    Some((p.x as f32, (h - p.y) as f32))
}

/// (Option held, Command held) right now, even during a drag session.
pub fn modifier_keys() -> (bool, bool) {
    let f = NSEvent::modifierFlags_class();
    (f.contains(NSEventModifierFlags::Option), f.contains(NSEventModifierFlags::Command))
}

/// Apps that can open a file, for the "Open with" menu.
pub fn apps_for(p: &Path) -> Vec<(String, PathBuf)> {
    let ws = NSWorkspace::sharedWorkspace();
    let url = NSURL::fileURLWithPath(&ps(p));
    let default = ws.URLForApplicationToOpenURL(&url).and_then(|u| u.path()).map(|s| s.to_string());
    let mut out: Vec<(String, PathBuf)> = Vec::new();
    for u in ws.URLsForApplicationsToOpenURL(&url).iter() {
        if let Some(path) = u.path() {
            let pb = PathBuf::from(path.to_string());
            let mut name = display_name(&pb);
            if let Some(stripped) = name.strip_suffix(".app") {
                name = stripped.to_string();
            }
            if Some(path.to_string()) == default {
                name = format!("{name}（默认）");
                out.insert(0, (name, pb));
            } else if !out.iter().any(|(n, _)| *n == name) {
                out.push((name, pb));
            }
        }
    }
    out.truncate(15);
    out
}

// ---------------------------------------------------------------------------
// Dragging files out of the window (to Finder, the Desktop, other apps)

pub struct DragIvars {
    ended: Arc<AtomicBool>,
    op: Arc<AtomicUsize>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXFileDragSource"]
    #[ivars = DragIvars]
    struct DragSource;

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_mask(&self, _session: &NSDraggingSession, _context: NSDraggingContext) -> NSDragOperation {
            // Like Finder: let the destination pick move (same disk), copy (other disk / ⌥) or alias (⌘⌥).
            NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Link | NSDragOperation::Generic
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _session: &NSDraggingSession, _point: NSPoint, op: NSDragOperation) {
            self.ivars().op.store(op.0, Ordering::SeqCst);
            self.ivars().ended.store(true, Ordering::SeqCst);
        }
    }
);

impl DragSource {
    fn new(ivars: DragIvars, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

pub struct DragHandle {
    pub ended: Arc<AtomicBool>,
    pub op: Arc<AtomicUsize>,
}

impl DragHandle {
    pub fn operation_was_move(&self) -> bool {
        self.op.load(Ordering::SeqCst) & NSDragOperation::Move.0 != 0
    }
}

pub fn start_drag(view: usize, paths: &[PathBuf]) -> Option<DragHandle> {
    if view == 0 || paths.is_empty() {
        return None;
    }
    let mtm = MainThreadMarker::new()?;
    let ns_view: &NSView = unsafe { &*(view as *const NSView) };
    let window = ns_view.window()?;
    let content = window.contentView()?;
    let pos = window.mouseLocationOutsideOfEventStream();
    let local = content.convertPoint_fromView(pos, None);

    let items = NSMutableArray::<NSDraggingItem>::new();
    for (i, p) in paths.iter().take(64).enumerate() {
        let url = NSURL::fileURLWithPath(&ps(p));
        let item = NSDraggingItem::initWithPasteboardWriter(NSDraggingItem::alloc(), &ProtocolObject::from_retained(url));
        let icon = NSWorkspace::sharedWorkspace().iconForFile(&ps(p));
        let s = 48.0;
        icon.setSize(NSSize::new(s, s));
        let off = (i.min(6) as f64) * 6.0;
        let frame = NSRect::new(NSPoint::new(local.x - s / 2.0 + off, local.y - s / 2.0 - off), NSSize::new(s, s));
        unsafe {
            item.setDraggingFrame_contents(frame, Some(&icon));
        }
        items.addObject(&item);
    }

    let timestamp = NSApp(mtm).currentEvent().map(|e| e.timestamp()).unwrap_or(0.0);
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDragged,
        pos,
        NSEventModifierFlags::empty(),
        timestamp,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )?;

    let ended = Arc::new(AtomicBool::new(false));
    let op = Arc::new(AtomicUsize::new(0));
    let source = DragSource::new(DragIvars { ended: ended.clone(), op: op.clone() }, mtm);
    let session = content.beginDraggingSessionWithItems_event_source(
        &items,
        &event,
        &ProtocolObject::<dyn NSDraggingSource>::from_retained(source),
    );
    session.setAnimatesToStartingPositionsOnCancelOrFail(true);
    Some(DragHandle { ended, op })
}

// ---------------------------------------------------------------------------
// Permissions

/// True when the process can read files that need Full Disk Access.
pub fn has_full_disk_access() -> bool {
    let home = crate::config::home();
    let probes = [
        home.join("Library/Application Support/com.apple.TCC/TCC.db"),
        home.join("Library/Safari/Bookmarks.plist"),
        home.join("Library/Mail"),
    ];
    let mut any_exists = false;
    for p in &probes {
        if std::fs::symlink_metadata(p).is_ok() {
            any_exists = true;
            let ok = if p.is_dir() { std::fs::read_dir(p).is_ok() } else { std::fs::File::open(p).is_ok() };
            if ok {
                return true;
            }
        }
    }
    !any_exists && std::fs::read_dir("/Library/Application Support/com.apple.TCC").is_ok()
}

pub fn can_read(p: &Path) -> bool {
    std::fs::read_dir(p).is_ok()
}

pub fn open_settings(pane: &str) {
    let url = match pane {
        "fda" => "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles",
        "files" => "x-apple.systempreferences:com.apple.preference.security?Privacy_FilesAndFolders",
        "automation" => "x-apple.systempreferences:com.apple.preference.security?Privacy_Automation",
        "spotlight" => "x-apple.systempreferences:com.apple.Spotlight-Settings.extension",
        _ => "x-apple.systempreferences:com.apple.preference.security",
    };
    let _ = std::process::Command::new("open").arg(url).spawn();
}

// ---------------------------------------------------------------------------
// System look: accent color, SF Symbols, sidebar glass

/// The accent color chosen in System Settings, as sRGB bytes.
pub fn accent_color() -> Option<[u8; 3]> {
    let c = objc2_app_kit::NSColor::controlAccentColor();
    let c = c.colorUsingColorSpace(&objc2_app_kit::NSColorSpace::sRGBColorSpace())?;
    let f = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([f(c.redComponent()), f(c.greenComponent()), f(c.blueComponent())])
}

/// Renders an SF Symbol as white-with-alpha pixels (premultiplied), so egui can tint it.
pub fn symbol_rgba(name: &str, point_size: f64, px: usize) -> Option<Vec<u8>> {
    let img = NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)?;
    let cfg = objc2_app_kit::NSImageSymbolConfiguration::configurationWithPointSize_weight(point_size, 0.0);
    let img = img.imageWithSymbolConfiguration(&cfg).unwrap_or(img);
    let size = img.size();
    if size.width <= 0.0 || size.height <= 0.0 {
        return None;
    }
    // Fit the symbol's own shape into the square, keeping its proportions.
    let scale = (px as f64 / size.width).min(px as f64 / size.height);
    let (w, h) = (size.width * scale, size.height * scale);
    let rect = NSRect::new(NSPoint::new((px as f64 - w) / 2.0, (px as f64 - h) / 2.0), NSSize::new(w, h));
    let mut rgba = render_image_in(&img, px, rect)?;
    for p in rgba.chunks_exact_mut(4) {
        let a = p[3];
        p[0] = a;
        p[1] = a;
        p[2] = a;
    }
    Some(rgba)
}

fn render_image_in(img: &NSImage, px: usize, rect: NSRect) -> Option<Vec<u8>> {
    unsafe {
        let rep = NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            px as isize,
            px as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (px * 4) as isize,
            32,
        )?;
        let ctx = NSGraphicsContext::graphicsContextWithBitmapImageRep(&rep)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&ctx));
        ctx.setImageInterpolation(NSImageInterpolation::High);
        img.drawInRect(rect);
        ctx.flushGraphics();
        NSGraphicsContext::restoreGraphicsState_class();
        let data = rep.bitmapData();
        if data.is_null() {
            return None;
        }
        let bpr = rep.bytesPerRow() as usize;
        let mut out = Vec::with_capacity(px * px * 4);
        for y in 0..px {
            out.extend_from_slice(std::slice::from_raw_parts(data.add(y * bpr), px * 4));
        }
        Some(out)
    }
}

/// Puts the system's frosted "sidebar" material behind the (transparent) egui window.
pub fn install_vibrancy(view: usize) -> bool {
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindowOrderingMode};
    let Some(mtm) = MainThreadMarker::new() else { return false };
    if view == 0 {
        return false;
    }
    let content: &NSView = unsafe { &*(view as *const NSView) };
    let Some(window) = content.window() else { return false };
    let Some(frame_view) = (unsafe { content.superview() }) else { return false };
    let fx = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame_view.bounds());
    fx.setMaterial(NSVisualEffectMaterial::Sidebar);
    fx.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    fx.setState(NSVisualEffectState::FollowsWindowActiveState);
    fx.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    frame_view.addSubview_positioned_relativeTo(&fx, NSWindowOrderingMode::Below, Some(content));
    window.setOpaque(false);
    true
}

// ---------------------------------------------------------------------------
// Who macOS checks permissions for

fn pid_path(pid: i32) -> Option<PathBuf> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32) };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(PathBuf::from(String::from_utf8_lossy(&buf).to_string()))
}

fn parent_pid(pid: i32) -> Option<i32> {
    let o = std::process::Command::new("ps").args(["-o", "ppid=", "-p", &pid.to_string()]).output().ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

/// The `.app` bundle a path lives in, if any.
fn enclosing_app(p: &Path) -> Option<PathBuf> {
    let mut acc = PathBuf::new();
    for c in p.components() {
        acc.push(c);
        if acc.extension().map(|e| e == "app").unwrap_or(false) {
            return Some(acc);
        }
    }
    None
}

/// The app this program is inside, when it runs as a real app bundle.
pub fn own_bundle() -> Option<PathBuf> {
    enclosing_app(&std::env::current_exe().ok()?)
}

/// When another app started this program (Terminal, an editor, Craft Anything...), macOS
/// grants privacy permissions to that app instead: (its name, its bundle).
pub fn launching_app() -> Option<(String, PathBuf)> {
    if own_bundle().is_some() {
        return None;
    }
    let mut pid = unsafe { libc::getppid() };
    for _ in 0..12 {
        if pid <= 1 {
            return None;
        }
        if let Some(app) = pid_path(pid).and_then(|p| enclosing_app(&p)) {
            // The outermost app is the one macOS asks about.
            let outer = enclosing_app(&app).unwrap_or(app.clone());
            let name = display_name(&outer);
            let name = name.strip_suffix(".app").unwrap_or(&name).to_string();
            return Some((name, outer));
        }
        pid = parent_pid(pid)?;
    }
    None
}

/// The app icon for the installed bundle (made with `--make-iconset` and iconutil).
const APP_ICON: &[u8] = include_bytes!("../assets/AppIcon.icns");

pub const BUNDLE_ID: &str = "com.craftanything.winexplorer";

/// Writes a complete WinExplorer.app at `app` around the program `exe`.
pub fn write_bundle(app: &Path, exe: &Path) -> Result<(), String> {
    let macos = app.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(app.join("Contents/Resources")).map_err(|e| e.to_string())?;
    let target = macos.join("winexplorer");
    let _ = std::fs::remove_file(&target);
    std::fs::copy(exe, &target).map_err(|e| e.to_string())?;
    let version = env!("CARGO_PKG_VERSION");
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>WinExplorer</string>
<key>CFBundleDisplayName</key><string>WinExplorer</string>
<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
<key>CFBundleExecutable</key><string>winexplorer</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>LSMinimumSystemVersion</key><string>12.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>CFBundleDevelopmentRegion</key><string>zh_CN</string>
<key>NSDesktopFolderUsageDescription</key><string>用来浏览“桌面”里的文件。</string>
<key>NSDocumentsFolderUsageDescription</key><string>用来浏览“文稿”里的文件。</string>
<key>NSDownloadsFolderUsageDescription</key><string>用来浏览“下载”里的文件。</string>
<key>NSRemovableVolumesUsageDescription</key><string>用来浏览外置磁盘。</string>
<key>NSNetworkVolumesUsageDescription</key><string>用来浏览网络共享。</string>
<key>NSAppleEventsUsageDescription</key><string>用来连接服务器和运行你在右键菜单里设置的脚本。</string>
</dict></plist>
"#
    );
    std::fs::write(app.join("Contents/Info.plist"), plist).map_err(|e| e.to_string())?;
    let _ = std::fs::write(app.join("Contents/Resources/AppIcon.icns"), APP_ICON);
    // A local signature gives the app a stable identity for its permissions.
    let _ = std::process::Command::new("codesign").args(["--force", "--deep", "-s", "-"]).arg(app).output();
    Ok(())
}

/// Copies this program into ~/Applications/WinExplorer.app (a real app with its own
/// permissions), then opens that copy and quits this one.
pub fn install_and_relaunch() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let app = match own_bundle() {
        Some(b) => b,
        None => {
            let app = crate::config::home().join("Applications/WinExplorer.app");
            write_bundle(&app, &exe)?;
            app
        }
    };
    std::process::Command::new("open").arg("-n").arg(&app).spawn().map_err(|e| e.to_string())?;
    Ok(app)
}
