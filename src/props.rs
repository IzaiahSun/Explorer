//! A Windows-style Properties window: General (name, open with, sizes, times, hidden /
//! locked), Permissions (read / write / execute for owner, group, others) and Details
//! (what Spotlight knows: dimensions, duration, where it came from...).

use std::cell::RefCell;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::{MainThreadOnly, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSButton, NSControlStateValueOff, NSControlStateValueOn, NSFont, NSGridCellPlacement, NSGridRowAlignment,
    NSGridView, NSImageView, NSPopUpButton, NSStackView, NSTabView, NSTabViewItem, NSTextField, NSUserInterfaceLayoutOrientation,
    NSView, NSWindow, NSWindowStyleMask, NSWorkspace, NSLayoutAttribute,
};
use objc2_foundation::{NSArray, NSURL};

use crate::actions;
use crate::fsops;
use crate::kit::{self, mtm, ns, rect};

const UF_IMMUTABLE: u32 = 0x2;
const UF_HIDDEN: u32 = 0x8000;

struct Win {
    window: Retained<NSWindow>,
    paths: RefCell<Vec<PathBuf>>,
    name: Option<Retained<NSTextField>>,
    orig_name: RefCell<String>,
    app_popup: Option<Retained<NSPopUpButton>>,
    apps: RefCell<Vec<PathBuf>>,
    orig_app: RefCell<isize>,
    all_type: Option<Retained<NSButton>>,
    hidden: Retained<NSButton>,
    locked: Retained<NSButton>,
    orig_flags: RefCell<(bool, bool)>,
    perms: Vec<Retained<NSButton>>,
    orig_mode: RefCell<u32>,
    recursive: Option<Retained<NSButton>>,
    octal: Retained<NSTextField>,
    size: Retained<NSTextField>,
    alloc: Retained<NSTextField>,
    count: Retained<NSTextField>,
    result: Arc<Mutex<Option<Totals>>>,
    shown: RefCell<bool>,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    bytes: u64,
    alloc: u64,
    files: u64,
    dirs: u64,
}

thread_local! {
    static WINS: RefCell<Vec<Rc<Win>>> = const { RefCell::new(Vec::new()) };
}

fn value(text: &str) -> Retained<NSTextField> {
    let l = kit::label(text);
    l.setSelectable(true);
    l
}

fn key(text: &str) -> Retained<NSTextField> {
    let l = kit::secondary_label(text, 13.0);
    l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    l
}

fn checkbox(title: &str, on: bool) -> Retained<NSButton> {
    let b = unsafe { NSButton::checkboxWithTitle_target_action(&ns(title), None, None, mtm()) };
    b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    b
}

fn is_on(b: &NSButton) -> bool {
    b.state() == NSControlStateValueOn
}

fn row(k: &str, v: &NSView) -> Vec<Retained<NSView>> {
    vec![Retained::into_super(Retained::into_super(key(k))), unsafe { Retained::retain(v as *const NSView as *mut NSView) }.unwrap()]
}

fn spacer() -> Vec<Retained<NSView>> {
    vec![objc2_app_kit::NSGridCell::emptyContentView(mtm()), objc2_app_kit::NSGridCell::emptyContentView(mtm())]
}

/// A label/value grid pinned to the top of `host`.
fn grid_in(host: &NSView, rows: Vec<Vec<Retained<NSView>>>, top: f64) -> Retained<NSGridView> {
    let arrays: Vec<Retained<NSArray<NSView>>> = rows.iter().map(|r| NSArray::from_retained_slice(r)).collect();
    let grid = NSGridView::gridViewWithViews(&NSArray::from_retained_slice(&arrays), mtm());
    grid.setRowSpacing(8.0);
    grid.setColumnSpacing(12.0);
    grid.setRowAlignment(NSGridRowAlignment::FirstBaseline);
    grid.columnAtIndex(0).setXPlacement(NSGridCellPlacement::Trailing);
    unsafe {
        let _: () = msg_send![&*grid, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    host.addSubview(&grid);
    grid.topAnchor().constraintEqualToAnchor_constant(&host.topAnchor(), top).setActive(true);
    grid.leadingAnchor().constraintEqualToAnchor_constant(&host.leadingAnchor(), 16.0).setActive(true);
    grid.trailingAnchor().constraintLessThanOrEqualToAnchor_constant(&host.trailingAnchor(), -16.0).setActive(true);
    let _ = &rows;
    grid
}

fn group_name(gid: u32) -> String {
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            return gid.to_string();
        }
        std::ffi::CStr::from_ptr((*gr).gr_name).to_string_lossy().to_string()
    }
}

fn user_name(uid: u32) -> String {
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return uid.to_string();
        }
        std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().to_string()
    }
}

fn walk(p: &Path, t: &mut Totals) {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            t.dirs += 1;
            t.alloc += m.blocks() * 512;
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    walk(&e.path(), t);
                }
            }
        }
        Ok(m) => {
            t.files += 1;
            t.bytes += m.len();
            t.alloc += m.blocks() * 512;
        }
        Err(_) => {}
    }
}

fn bytes_text(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}（{} 字节）", fsops::human_size(n), out)
}

pub fn open(paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let m = mtm();
    let first = paths[0].clone();
    let single = paths.len() == 1;
    let entry = fsops::Entry::from_path(&first);
    let meta = std::fs::symlink_metadata(&first).ok();
    let is_dir = entry.as_ref().map(|e| e.is_dir).unwrap_or(false);
    let is_file = single && !is_dir;

    let (w, h) = (480.0, 620.0);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(m),
            rect(0.0, 0.0, w, h),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    let title = if single {
        format!("“{}”属性", first.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| first.display().to_string()))
    } else {
        format!("{} 个项目的属性", paths.len())
    };
    window.setTitle(&ns(&title));
    let root = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w, h));
    let tabs = NSTabView::initWithFrame(NSTabView::alloc(m), rect(12.0, 50.0, w - 24.0, h - 62.0));

    // ---------------- 常规
    let general = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w - 40.0, h - 100.0));
    let head = NSStackView::new(m);
    head.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    head.setSpacing(12.0);
    let icon = NSImageView::initWithFrame(NSImageView::alloc(m), rect(0.0, 0.0, 48.0, 48.0));
    icon.setImage(Some(&kit::file_icon(&first, &format!("p:{}", first.display()))));
    unsafe {
        let _: () = msg_send![&*icon, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    icon.widthAnchor().constraintEqualToConstant(48.0).setActive(true);
    icon.heightAnchor().constraintEqualToConstant(48.0).setActive(true);
    head.addArrangedSubview(&icon);
    let orig_name = first.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let name = if single {
        let f = NSTextField::textFieldWithString(&ns(&orig_name), m);
        f.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        f.widthAnchor().constraintEqualToConstant(320.0).setActive(true);
        head.addArrangedSubview(&f);
        Some(f)
    } else {
        head.addArrangedSubview(&kit::bold_label(&format!("{} 个项目", paths.len()), 15.0));
        None
    };
    unsafe {
        let _: () = msg_send![&*head, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    general.addSubview(&head);
    head.topAnchor().constraintEqualToAnchor_constant(&general.topAnchor(), 16.0).setActive(true);
    head.leadingAnchor().constraintEqualToAnchor_constant(&general.leadingAnchor(), 20.0).setActive(true);

    let mut rows: Vec<Vec<Retained<NSView>>> = vec![];
    let kind = if single { entry.as_ref().map(|e| e.kind.clone()).unwrap_or_default() } else { "多个项目".into() };
    rows.push(row("类型：", &value(&kind)));

    // Open with (a file's default app)
    let mut app_popup = None;
    let mut all_type = None;
    let mut apps: Vec<PathBuf> = vec![];
    if is_file {
        let list = crate::mac::apps_for(&first);
        let popup = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(m), rect(0.0, 0.0, 240.0, 26.0), false);
        for (n, p) in &list {
            popup.addItemWithTitle(&ns(n));
            if let Some(it) = popup.lastItem() {
                let img = NSWorkspace::sharedWorkspace().iconForFile(&ns(&p.to_string_lossy()));
                img.setSize(objc2_foundation::NSSize::new(16.0, 16.0));
                it.setImage(Some(&img));
            }
            apps.push(p.clone());
        }
        popup.menu().map(|mm| mm.addItem(&objc2_app_kit::NSMenuItem::separatorItem(m)));
        popup.addItemWithTitle(&ns("其他…"));
        popup.selectItemAtIndex(0);
        let col = NSStackView::new(m);
        col.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        col.setAlignment(NSLayoutAttribute::Leading);
        col.setSpacing(4.0);
        col.addArrangedSubview(&popup);
        let ext = first.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        let label = if ext.is_empty() { "同类文件都用它打开".to_string() } else { format!("所有 .{ext} 文件都用它打开") };
        let cb = checkbox(&label, true);
        col.addArrangedSubview(&cb);
        rows.push(row("打开方式：", &col));
        app_popup = Some(popup);
        all_type = Some(cb);
    }
    rows.push(spacer());
    let loc = first.parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "/".into());
    let locv = value(&loc);
    locv.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingMiddle);
    locv.widthAnchor().constraintLessThanOrEqualToConstant(320.0).setActive(true);
    rows.push(row("位置：", &locv));
    let size = value("正在计算…");
    let alloc = value("正在计算…");
    let count = value("正在计算…");
    rows.push(row("大小：", &size));
    rows.push(row("占用空间：", &alloc));
    if is_dir || !single {
        rows.push(row("包含：", &count));
    }
    rows.push(spacer());
    if single {
        if let Some(md) = &meta {
            rows.push(row("创建时间：", &value(&fsops::format_time(md.created().ok()))));
            rows.push(row("修改时间：", &value(&fsops::format_time(md.modified().ok()))));
            rows.push(row("访问时间：", &value(&fsops::format_time(md.accessed().ok()))));
            rows.push(spacer());
        }
    }
    let flags = meta.as_ref().map(|md| std::os::macos::fs::MetadataExt::st_flags(md)).unwrap_or(0);
    let (h0, l0) = (flags & UF_HIDDEN != 0, flags & UF_IMMUTABLE != 0);
    let hidden = checkbox("隐藏", h0);
    let locked = checkbox("锁定（不能修改或删除）", l0);
    let attrs = NSStackView::new(m);
    attrs.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    attrs.setSpacing(16.0);
    attrs.addArrangedSubview(&hidden);
    attrs.addArrangedSubview(&locked);
    rows.push(row("属性：", &attrs));
    let g1 = grid_in(&general, rows, 84.0);
    let _ = g1;
    let it = NSTabViewItem::new();
    it.setLabel(&ns("常规"));
    it.setView(Some(&general));
    tabs.addTabViewItem(&it);

    // ---------------- 权限
    let perm_view = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w - 40.0, h - 100.0));
    let mode = meta.as_ref().map(|md| md.mode()).unwrap_or(0);
    let mut prow: Vec<Vec<Retained<NSView>>> = vec![];
    if let Some(md) = &meta {
        prow.push(vec![Retained::into_super(Retained::into_super(key("所有者："))), Retained::into_super(Retained::into_super(value(&user_name(md.uid()))))]);
        prow.push(vec![Retained::into_super(Retained::into_super(key("组："))), Retained::into_super(Retained::into_super(value(&group_name(md.gid()))))]);
    }
    let pgrid_top = grid_in(&perm_view, prow, 20.0);
    let _ = pgrid_top;
    // Read / write / execute matrix
    let mut perms = vec![];
    let mut matrix: Vec<Vec<Retained<NSView>>> = vec![vec![
        objc2_app_kit::NSGridCell::emptyContentView(m),
        Retained::into_super(Retained::into_super(kit::bold_label("读取", 12.0))),
        Retained::into_super(Retained::into_super(kit::bold_label("写入", 12.0))),
        Retained::into_super(Retained::into_super(kit::bold_label(if is_dir { "进入" } else { "执行" }, 12.0))),
    ]];
    let octal = value(&format!("{:03o}", mode & 0o777));
    for (ri, who) in ["所有者", "组", "其他人"].iter().enumerate() {
        let mut r: Vec<Retained<NSView>> = vec![Retained::into_super(Retained::into_super(key(who)))];
        for bit in 0..3 {
            let shift = 6 - ri * 3 + (2 - bit);
            let cb = checkbox("", mode & (1 << shift) != 0);
            let oc = octal.clone();
            let id_hint = perms.len();
            let _ = id_hint;
            perms.push(cb.clone());
            r.push(Retained::into_super(Retained::into_super(cb)));
            let _ = oc;
        }
        matrix.push(r);
    }
    let arrays: Vec<Retained<NSArray<NSView>>> = matrix.iter().map(|r| NSArray::from_retained_slice(r)).collect();
    let mgrid = NSGridView::gridViewWithViews(&NSArray::from_retained_slice(&arrays), m);
    mgrid.setRowSpacing(10.0);
    mgrid.setColumnSpacing(28.0);
    mgrid.columnAtIndex(0).setXPlacement(NSGridCellPlacement::Trailing);
    for c in 1..4 {
        mgrid.columnAtIndex(c).setXPlacement(NSGridCellPlacement::Center);
    }
    unsafe {
        let _: () = msg_send![&*mgrid, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    perm_view.addSubview(&mgrid);
    mgrid.topAnchor().constraintEqualToAnchor_constant(&perm_view.topAnchor(), 100.0).setActive(true);
    mgrid.leadingAnchor().constraintEqualToAnchor_constant(&perm_view.leadingAnchor(), 40.0).setActive(true);
    let below = NSStackView::new(m);
    below.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    below.setAlignment(NSLayoutAttribute::Leading);
    below.setSpacing(10.0);
    let oct_row = NSStackView::new(m);
    oct_row.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    oct_row.addArrangedSubview(&kit::secondary_label("数字形式：", 13.0));
    octal.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(13.0, 0.0)));
    oct_row.addArrangedSubview(&octal);
    below.addArrangedSubview(&oct_row);
    let recursive = if is_dir {
        let cb = checkbox("同时应用到文件夹里的所有项目", false);
        below.addArrangedSubview(&cb);
        Some(cb)
    } else {
        None
    };
    let note = kit::wrapping_label("“执行”允许把文件当作程序运行；文件夹的“进入”允许打开它。修改所有者需要管理员权限（可在终端用 sudo chown）。", 11.5, true);
    note.setPreferredMaxLayoutWidth(380.0);
    below.addArrangedSubview(&note);
    unsafe {
        let _: () = msg_send![&*below, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    perm_view.addSubview(&below);
    below.topAnchor().constraintEqualToAnchor_constant(&mgrid.bottomAnchor(), 24.0).setActive(true);
    below.leadingAnchor().constraintEqualToAnchor_constant(&perm_view.leadingAnchor(), 20.0).setActive(true);
    below.trailingAnchor().constraintLessThanOrEqualToAnchor_constant(&perm_view.trailingAnchor(), -20.0).setActive(true);
    let it = NSTabViewItem::new();
    it.setLabel(&ns("权限"));
    it.setView(Some(&perm_view));
    tabs.addTabViewItem(&it);

    // ---------------- 详细信息
    if single {
        let det = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w - 40.0, h - 100.0));
        let mut drows: Vec<Vec<Retained<NSView>>> = vec![];
        for (k, v) in spotlight_details(&first) {
            let vl = kit::wrapping_label(&v, 13.0, false);
            vl.setPreferredMaxLayoutWidth(300.0);
            vl.setSelectable(true);
            drows.push(vec![Retained::into_super(Retained::into_super(key(&format!("{k}：")))), Retained::into_super(Retained::into_super(vl))]);
        }
        if drows.is_empty() {
            drows.push(vec![objc2_app_kit::NSGridCell::emptyContentView(m), Retained::into_super(Retained::into_super(kit::secondary_label("没有更多信息（Spotlight 还没有索引这个项目）", 12.0)))]);
        }
        grid_in(&det, drows, 20.0);
        let it = NSTabViewItem::new();
        it.setLabel(&ns("详细信息"));
        it.setView(Some(&det));
        tabs.addTabViewItem(&it);
    }
    root.addSubview(&tabs);

    // ---------------- Buttons (like Windows: OK / Cancel / Apply)
    let result = Arc::new(Mutex::new(None));
    let win = Rc::new(Win {
        window: window.clone(),
        paths: RefCell::new(paths.clone()),
        name,
        orig_name: RefCell::new(orig_name),
        app_popup,
        apps: RefCell::new(apps),
        orig_app: RefCell::new(0),
        all_type,
        hidden,
        locked,
        orig_flags: RefCell::new((h0, l0)),
        perms,
        orig_mode: RefCell::new(mode & 0o777),
        recursive,
        octal,
        size,
        alloc,
        count,
        result: result.clone(),
        shown: RefCell::new(false),
    });
    let wk = Rc::downgrade(&win);
    for cb in &win.perms {
        let wk = wk.clone();
        kit::on_action(cb, move || {
            if let Some(w) = wk.upgrade() {
                w.octal.setStringValue(&ns(&format!("{:03o}", mode_from(&w))));
            }
        });
    }
    if let Some(p) = &win.app_popup {
        let wk = wk.clone();
        kit::on_action(p, move || {
            if let Some(w) = wk.upgrade() {
                pick_other_app(&w);
            }
        });
    }
    let wk1 = wk.clone();
    let ok = kit::button("确定", move || {
        if let Some(w) = wk1.upgrade() {
            if apply(&w) {
                w.window.close();
            }
        }
    });
    ok.setKeyEquivalent(&ns("\r"));
    let wk2 = wk.clone();
    let cancel = kit::button("取消", move || {
        if let Some(w) = wk2.upgrade() {
            w.window.close();
        }
    });
    cancel.setKeyEquivalent(&ns("\u{1b}"));
    let wk3 = wk.clone();
    let apply_b = kit::button("应用", move || {
        if let Some(w) = wk3.upgrade() {
            apply(&w);
        }
    });
    let mut x = w - 12.0;
    for b in [&apply_b, &cancel, &ok] {
        let bw = 88.0;
        x -= bw;
        b.setFrame(rect(x, 12.0, bw, 30.0));
        root.addSubview(b);
        x -= 6.0;
    }
    let reveal = kit::button("在访达中显示", {
        let p = first.clone();
        move || actions::reveal(&p)
    });
    reveal.setFrame(rect(12.0, 12.0, 130.0, 30.0));
    root.addSubview(&reveal);
    window.setContentView(Some(&root));
    window.center();
    if actions::g(|g| g.shot.is_some()) {
        window.orderFront(None);
    } else {
        window.makeKeyAndOrderFront(None);
    }
    WINS.with(|ws| ws.borrow_mut().push(win));

    // Sizes are added up in the background (folders can be big).
    std::thread::spawn(move || {
        let mut t = Totals::default();
        for p in &paths {
            walk(p, &mut t);
        }
        *result.lock().unwrap() = Some(t);
    });
}

/// For checking the window with --screenshot.
pub fn first_window() -> Option<Retained<NSWindow>> {
    WINS.with(|ws| ws.borrow().first().map(|w| w.window.clone()))
}

/// For checking the tabs with --screenshot.
pub fn select_tab(i: isize) {
    WINS.with(|ws| {
        if let Some(w) = ws.borrow().first() {
            if let Some(cv) = w.window.contentView() {
                for v in cv.subviews().iter() {
                    if let Ok(t) = v.downcast::<NSTabView>() {
                        t.selectTabViewItemAtIndex(i);
                    }
                }
            }
        }
    });
}

/// Fills in sizes when they are ready and forgets closed windows.
pub fn tick() {
    let wins = WINS.with(|ws| ws.borrow().clone());
    for w in &wins {
        if *w.shown.borrow() {
            continue;
        }
        let r = *w.result.lock().unwrap();
        if let Some(t) = r {
            w.size.setStringValue(&ns(&bytes_text(t.bytes)));
            w.alloc.setStringValue(&ns(&bytes_text(t.alloc)));
            let folders = t.dirs.saturating_sub(w.paths.borrow().iter().filter(|p| p.is_dir()).count() as u64);
            w.count.setStringValue(&ns(&format!("{} 个文件，{} 个文件夹", t.files, folders)));
            *w.shown.borrow_mut() = true;
        }
    }
    WINS.with(|ws| ws.borrow_mut().retain(|w| w.window.isVisible()));
}

fn mode_from(w: &Win) -> u32 {
    let mut mode = 0u32;
    for (i, cb) in w.perms.iter().enumerate() {
        if is_on(cb) {
            mode |= 1 << (8 - i);
        }
    }
    mode
}

fn pick_other_app(w: &Win) {
    let Some(p) = &w.app_popup else { return };
    let n = w.apps.borrow().len() as isize;
    let idx = p.indexOfSelectedItem();
    if idx <= n {
        return; // a listed app (or the separator)
    }
    let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm());
    panel.setDirectoryURL(Some(&NSURL::fileURLWithPath(&ns("/Applications"))));
    panel.setCanChooseDirectories(false);
    panel.setMessage(Some(&ns("选择用来打开这个文件的 App")));
    if panel.runModal() == 1 {
        if let Some(path) = panel.URL().and_then(|u| u.path()) {
            let pb = PathBuf::from(path.to_string());
            let name = crate::mac::display_name(&pb);
            let name = name.strip_suffix(".app").unwrap_or(&name).to_string();
            p.insertItemWithTitle_atIndex(&ns(&name), n);
            w.apps.borrow_mut().push(pb);
            p.selectItemAtIndex(n);
            return;
        }
    }
    p.selectItemAtIndex(*w.orig_app.borrow());
}

/// Applies every change; false when something failed (the window stays open).
fn apply(w: &Win) -> bool {
    let mut ok = true;
    let mut changed = false;
    let paths = w.paths.borrow().clone();

    // Default app
    if let Some(p) = &w.app_popup {
        let idx = p.indexOfSelectedItem();
        let apps = w.apps.borrow().clone();
        if idx >= 0 && (idx as usize) < apps.len() && (idx != *w.orig_app.borrow() || w.all_type.as_ref().map(|c| is_on(c)).unwrap_or(false) && idx != 0) {
            let app_url = NSURL::fileURLWithPath(&ns(&apps[idx as usize].to_string_lossy()));
            let file_url = NSURL::fileURLWithPath(&ns(&paths[0].to_string_lossy()));
            let ws = NSWorkspace::sharedWorkspace();
            if w.all_type.as_ref().map(|c| is_on(c)).unwrap_or(false) {
                ws.setDefaultApplicationAtURL_toOpenContentTypeOfFileAtURL_completionHandler(&app_url, &file_url, None);
            } else {
                ws.setDefaultApplicationAtURL_toOpenFileAtURL_completionHandler(&app_url, &file_url, None);
            }
            *w.orig_app.borrow_mut() = idx;
            changed = true;
        }
    }

    // Hidden / locked
    let want = (is_on(&w.hidden), is_on(&w.locked));
    if want != *w.orig_flags.borrow() {
        for p in &paths {
            let Ok(md) = std::fs::symlink_metadata(p) else { continue };
            let mut f = std::os::macos::fs::MetadataExt::st_flags(&md);
            f = if want.0 { f | UF_HIDDEN } else { f & !UF_HIDDEN };
            f = if want.1 { f | UF_IMMUTABLE } else { f & !UF_IMMUTABLE };
            let c = std::ffi::CString::new(p.to_string_lossy().as_bytes()).unwrap_or_default();
            if unsafe { libc::lchflags(c.as_ptr(), f) } != 0 {
                actions::toast_err(&format!("无法修改属性：{}", fsops::explain_io(&std::io::Error::last_os_error())));
                ok = false;
            }
        }
        *w.orig_flags.borrow_mut() = want;
        changed = true;
    }

    // Permissions
    let mode = mode_from(w);
    let recursive = w.recursive.as_ref().map(|c| is_on(c)).unwrap_or(false);
    if mode != *w.orig_mode.borrow() || recursive {
        for p in &paths {
            if let Err(e) = set_mode(p, mode, recursive) {
                actions::toast_err(&format!("无法修改权限：{}", fsops::explain_io(&e)));
                ok = false;
            }
        }
        *w.orig_mode.borrow_mut() = mode;
        if let Some(r) = &w.recursive {
            r.setState(NSControlStateValueOff);
        }
        changed = true;
    }

    // Name (last, because it changes the path)
    if let Some(f) = &w.name {
        let new = f.stringValue().to_string();
        if new.trim() != w.orig_name.borrow().as_str() && !new.trim().is_empty() {
            let old = paths[0].clone();
            actions::rename(&old, &new);
            let target = old.with_file_name(new.trim());
            if target.exists() {
                *w.orig_name.borrow_mut() = new.trim().to_string();
                *w.paths.borrow_mut() = vec![target];
                w.window.setTitle(&ns(&format!("“{}”属性", new.trim())));
                changed = true;
            } else {
                ok = false;
            }
        }
    }

    if changed {
        for b in crate::browser::all_browsers() {
            crate::browser::reload(&b);
        }
        if ok {
            actions::toast("属性已更新");
        }
    }
    ok
}

fn set_mode(p: &Path, mode: u32, recursive: bool) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() {
        return Ok(());
    }
    let keep = md.mode() & !0o777;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(keep | mode))?;
    if recursive && md.is_dir() {
        for e in std::fs::read_dir(p)?.flatten() {
            set_mode(&e.path(), mode, true)?;
        }
    }
    Ok(())
}

/// What Spotlight knows about a file, in plain words.
fn spotlight_details(p: &Path) -> Vec<(String, String)> {
    let Ok(o) = std::process::Command::new("mdls").arg("-plist").arg("/dev/stdout").arg(p).output() else { return vec![] };
    let Ok(v) = plist::Value::from_reader_xml(&o.stdout[..]) else { return vec![] };
    let Some(d) = v.as_dictionary() else { return vec![] };
    let text = |k: &str| -> Option<String> {
        let v = d.get(k)?;
        match v {
            plist::Value::String(s) => Some(s.clone()),
            plist::Value::Integer(i) => Some(i.to_string()),
            plist::Value::Real(r) => Some(format!("{r:.2}")),
            plist::Value::Date(dt) => Some(fsops::format_time(Some(std::time::SystemTime::from(*dt)))),
            plist::Value::Array(a) => {
                let parts: Vec<String> = a.iter().filter_map(|x| x.as_string().map(|s| s.to_string())).collect();
                if parts.is_empty() { None } else { Some(parts.join("\n")) }
            }
            _ => None,
        }
    };
    let mut out = vec![];
    let mut add = |label: &str, val: Option<String>| {
        if let Some(v) = val.filter(|v| !v.trim().is_empty()) {
            out.push((label.to_string(), v));
        }
    };
    add("种类", text("kMDItemKind"));
    add("内容类型", text("kMDItemContentType"));
    add("标题", text("kMDItemTitle"));
    add("作者", text("kMDItemAuthors"));
    if let (Some(w), Some(h)) = (text("kMDItemPixelWidth"), text("kMDItemPixelHeight")) {
        add("尺寸", Some(format!("{w} × {h} 像素")));
    }
    if let Some(s) = d.get("kMDItemDurationSeconds").and_then(|x| x.as_real().or(x.as_signed_integer().map(|i| i as f64))) {
        let s = s as u64;
        add("时长", Some(format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)));
    }
    add("页数", text("kMDItemNumberOfPages"));
    add("编码", text("kMDItemCodecs"));
    if let (Some(a), Some(b)) = (text("kMDItemAcquisitionMake"), text("kMDItemAcquisitionModel")) {
        add("相机", Some(format!("{a} {b}")));
    }
    add("版本", text("kMDItemVersion"));
    add("Bundle ID", text("kMDItemCFBundleIdentifier"));
    add("来源", text("kMDItemWhereFroms"));
    add("添加日期", text("kMDItemDateAdded"));
    add("上次打开", text("kMDItemLastUsedDate"));
    add("打开次数", text("kMDItemUseCount"));
    out
}
