//! WinExplorer — a Windows-Explorer-style file manager for macOS, built with native AppKit.
#![allow(deprecated, dead_code)]

mod actions;
mod browser;
mod config;
mod connect;
mod dialogs;
mod fsops;
mod grid;
mod groups;
mod icon;
mod kit;
mod mac;
mod menus;
mod preview;
mod props;
mod search;
mod settings;
mod sshconfig;
mod terminal;
mod termimport;
mod thumbs;
mod update;
mod volumes;

use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSMenu, NSMenuItem};
use objc2_foundation::NSTimer;

use crate::browser::Loc;
use crate::kit::{mtm, ns};

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXAppDelegate"]
    struct AppDelegate;

    unsafe impl NSObjectProtocol for AppDelegate {}

    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn should_quit_after_last_window(&self, _app: &NSApplication) -> bool {
            true
        }
    }

    impl AppDelegate {
        /// The tab bar's "+" when no window handles it.
        #[unsafe(method(newWindowForTab:))]
        fn new_window_for_tab(&self, _s: Option<&AnyObject>) {
            browser::open_window(Loc::Dir(config::home()), None);
        }
    }
);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut screenshot: Option<PathBuf> = None;
    let mut onboarding = false;
    let mut start: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--screenshot" => {
                i += 1;
                screenshot = args.get(i).map(PathBuf::from);
            }
            "--onboarding" => onboarding = true,
            "--bundle" => {
                // Packs this program into an .app (used by scripts/release.sh).
                let out = args.get(i + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("WinExplorer.app"));
                match std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| mac::write_bundle(&out, &exe)) {
                    Ok(()) => println!("{}", out.display()),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--make-iconset" => {
                let dir = args.get(i + 1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("AppIcon.iconset"));
                let _ = NSApplication::sharedApplication(mtm());
                if let Err(e) = icon::write_iconset(&dir) {
                    eprintln!("{e}");
                }
                return;
            }
            "--list-volumes" => {
                for v in volumes::list_volumes(&volumes::image_devices()) {
                    println!("{:?} {:?} {} {} free={} total={}", v.kind, v.path, v.name, v.fs_type, v.free, v.total);
                }
                for u in volumes::unmounted_external() {
                    println!("unmounted {} {}", u.id, u.name);
                }
                return;
            }
            other if !other.starts_with("--") => start = Some(other.to_string()),
            _ => {}
        }
        i += 1;
    }
    let shot_mode = screenshot.is_some();
    let m = mtm();
    let app = NSApplication::sharedApplication(m);
    // In --screenshot mode: no Dock icon and never take focus from what the person is doing.
    app.setActivationPolicy(if shot_mode { NSApplicationActivationPolicy::Accessory } else { NSApplicationActivationPolicy::Regular });
    let delegate: Retained<AppDelegate> = {
        let this = AppDelegate::alloc(m).set_ivars(());
        unsafe { msg_send![super(this), init] }
    };
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    if let Some(img) = icon::image() {
        unsafe { app.setApplicationIconImage(Some(&img)) };
    }

    let cfg_err = actions::init(screenshot);
    thumbs::remove_old_cache();
    actions::g(|g| {
        let key = std::env::var("WX_GROUP_BY").unwrap_or_else(|_| g.state.group_by.clone());
        g.group = groups::GroupBy::from_key(&key);
    });
    build_main_menu(&app);

    let start_loc = match start.as_deref() {
        Some("此电脑") => Loc::ThisPc,
        Some(s) if config::expand_tilde(s).is_dir() => Loc::Dir(config::expand_tilde(s)),
        _ => Loc::Dir(actions::g(|g| g.cfg.start_dir())),
    };
    let first = browser::open_window(start_loc, None);
    // For checking background navigation with --screenshot.
    if let Ok(p) = std::env::var("WX_NAV") {
        browser::go(&first, Loc::Dir(PathBuf::from(p)));
    }
    // For checking split view and tabs with --screenshot.
    if let Ok(p) = std::env::var("WX_SPLIT") {
        browser::open_in_split(&first, Loc::Dir(PathBuf::from(p)));
    }
    if let Ok(v) = std::env::var("WX_CONNECT") {
        let (step, proto) = v.split_once(':').unwrap_or((v.as_str(), ""));
        connect::open_at(step.parse().unwrap_or(0), if proto.is_empty() { None } else { Some(proto) });
    }
    if let Some(page) = std::env::var("WX_SETTINGS").ok().and_then(|v| v.parse().ok()) {
        settings::open_page(page);
    }
    // For checking the built-in terminal with --screenshot: "1", or "split" for three terminals.
    if let Ok(v) = std::env::var("WX_TERM") {
        terminal::toggle(&first);
        if v == "split" {
            terminal::split_focused(true);
            terminal::split_focused(false);
        }
        // "stress": many splits both ways, then closing some, as clicking the buttons would.
        // "tabs": three tabs, the second split in two, the second one showing.
        if v == "tabs" {
            terminal::new_tab_focused();
            terminal::split_focused(true);
            terminal::new_tab_focused();
            terminal::select_tab_focused(1);
        }
        if v == "stress" {
            for vertical in [true, false, true, false, false, true] {
                terminal::split_focused(vertical);
            }
            terminal::close_some(2);
        }
        // Grow the window after splitting, to check every terminal follows the new size.
        if std::env::var("WX_RESIZE").is_ok() {
            let w = &first.v().window;
            let f = w.frame();
            w.setFrame_display(objc2_foundation::NSRect::new(f.origin, objc2_foundation::NSSize::new(f.size.width + 300.0, f.size.height + 120.0)), true);
        }
        if let Ok(cmd) = std::env::var("WX_TERM_CMD") {
            terminal::type_everywhere(&cmd);
        }
    }
    if std::env::var("WX_TABS").is_ok() {
        browser::new_tab(&first, Loc::Dir(config::home().join("Downloads")));
        first.v().window.makeKeyAndOrderFront(None);
        first.v().window.orderFront(None);
    }
    if let Some(e) = cfg_err {
        actions::toast_err(&e);
    }
    let done = actions::g(|g| g.state.onboarding_done);
    if onboarding || (!done && !shot_mode) {
        dialogs::show_onboarding();
        if let Some(step) = std::env::var("WX_ONBOARD_STEP").ok().and_then(|v| v.parse().ok()) {
            dialogs::onboarding_step(step);
        }
    }

    if let Ok(p) = std::env::var("WX_PROPS") {
        dialogs::properties(vec![PathBuf::from(p)]);
        if let Some(t) = std::env::var("WX_PROPS_TAB").ok().and_then(|v| v.parse().ok()) {
            props::select_tab(t);
        }
    }
    let target = kit::target();
    unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(0.25, &target, sel!(tick:), None, true);
        if shot_mode {
            // About two seconds of drawing, then save the picture and quit.
            NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(2.5, &target, sel!(screenshot:), None, false);
        }
    }
    // WX_UPDATE_CHECK: run a check even in --screenshot mode (for checking the 关于 page).
    if std::env::var("WX_UPDATE_CHECK").is_ok() || (!shot_mode && actions::g(|g| g.cfg.check_updates)) {
        update::check(false);
    }
    if !shot_mode {
        app.activateIgnoringOtherApps(true);
    }
    app.run();
}

// ---------------------------------------------------------------------------
// The menu bar. Commands about files go to the key window through the responder chain
// (so ⌘C / ⌘V still edit text while typing in the address bar or search field).

fn item(title: &str, action: Option<Sel>, key: &str) -> Retained<NSMenuItem> {
    let (k, mods) = if key.is_empty() { (String::new(), objc2_app_kit::NSEventModifierFlags::empty()) } else { kit::parse_key(key) };
    let mi = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm()), &ns(title), action, &ns(&k)) };
    if !key.is_empty() {
        mi.setKeyEquivalentModifierMask(mods);
    }
    mi
}

fn cb_item(title: &str, key: &str, f: impl Fn() + 'static) -> Retained<NSMenuItem> {
    let mi = item(title, Some(sel!(act:)), key);
    unsafe { mi.setTarget(Some(&kit::target())) };
    mi.setTag(kit::callback(f));
    mi
}

fn submenu(bar: &NSMenu, title: &str, items: Vec<Option<Retained<NSMenuItem>>>) -> Retained<NSMenu> {
    let m = mtm();
    let menu = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(title));
    for it in items {
        match it {
            Some(i) => menu.addItem(&i),
            None => menu.addItem(&NSMenuItem::separatorItem(m)),
        }
    }
    let top = item(title, None, "");
    top.setSubmenu(Some(&menu));
    bar.addItem(&top);
    menu
}

fn build_main_menu(app: &NSApplication) {
    let m = mtm();
    let bar = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(""));
    submenu(
        &bar,
        "WinExplorer",
        vec![
            Some(item("关于 WinExplorer", Some(sel!(orderFrontStandardAboutPanel:)), "")),
            None,
            Some(cb_item("设置…", "⌘,", dialogs::settings)),
            Some(cb_item("编辑配置文件", "", dialogs::open_config)),
            Some(cb_item("权限检查与新手引导…", "", dialogs::show_onboarding)),
            Some(cb_item("安装到“应用程序”并重新打开", "", dialogs::relaunch)),
            None,
            Some(item("隐藏 WinExplorer", Some(sel!(hide:)), "⌘H")),
            Some(item("隐藏其他", Some(sel!(hideOtherApplications:)), "⌥⌘H")),
            Some(item("全部显示", Some(sel!(unhideAllApplications:)), "")),
            None,
            Some(item("退出 WinExplorer", Some(sel!(terminate:)), "⌘Q")),
        ],
    );
    submenu(
        &bar,
        "文件",
        vec![
            Some(cb_item("新建窗口", "⌘N", || {
                browser::open_window(Loc::Dir(config::home()), None);
            })),
            Some(item("新建标签页", Some(sel!(newWindowForTab:)), "⌘T")),
            Some(cb_item("内置终端", "⌃`", || {
                if let Some(b) = browser::key_browser() {
                    terminal::toggle(&b);
                }
            })),
            Some(cb_item("新建终端选项卡", "⌃⇧`", terminal::new_tab_focused)),
            Some(cb_item("终端：左右分屏", "", || terminal::split_focused(true))),
            Some(cb_item("终端：上下分屏", "", || terminal::split_focused(false))),
            Some(cb_item("左右分屏 / 取消分屏", "⌘\\", || {
                if let Some(b) = browser::key_browser() {
                    browser::toggle_split(&b);
                }
            })),
            Some(cb_item("切换到另一侧", "", || {
                if let Some(b) = browser::key_browser() {
                    browser::switch_pane(&b);
                }
            })),
            Some(item("新建文件夹", Some(sel!(newFolder:)), "⇧⌘N")),
            Some(item("新建文本文档", Some(sel!(newTextFile:)), "")),
            None,
            Some(item("打开", Some(sel!(openItem:)), "⌘↓")),
            Some(item("快速查看", Some(sel!(quickLook:)), "⌘Y")),
            Some(item("显示简介（属性）", Some(sel!(getInfo:)), "⌘I")),
            Some(item("重命名", Some(sel!(renameItem:)), "")),
            Some(item("压缩为 ZIP", Some(sel!(compressItems:)), "")),
            None,
            Some(item("移到废纸篓", Some(sel!(moveToTrash:)), "⌘⌫")),
            Some(item("永久删除…", Some(sel!(deleteForever:)), "⌥⌘⌫")),
            None,
            Some(item("关闭", Some(sel!(performClose:)), "⌘W")),
        ],
    );
    submenu(
        &bar,
        "编辑",
        vec![
            Some(item("剪切", Some(sel!(cut:)), "⌘X")),
            Some(item("拷贝", Some(sel!(copy:)), "⌘C")),
            Some(item("粘贴", Some(sel!(paste:)), "⌘V")),
            Some(item("移动到这里", Some(sel!(pasteMove:)), "⌥⌘V")),
            Some(item("全选", Some(sel!(selectAll:)), "⌘A")),
            None,
            Some(item("复制路径", Some(sel!(copyPath:)), "⌥⌘C")),
        ],
    );
    let mut view_items: Vec<Option<Retained<NSMenuItem>>> = grid::ViewMode::ALL
        .iter()
        .map(|(mode, name, _, key)| {
            let mode = *mode;
            Some(cb_item(name, key, move || {
                if let Some(b) = browser::key_browser() {
                    browser::set_mode(&b, mode);
                }
            }))
        })
        .collect();
    view_items.push(None);
    for (by, name) in groups::GroupBy::ALL {
        view_items.push(Some(cb_item(&format!("分组依据：{name}"), "", move || actions::set_group(by))));
    }
    view_items.push(None);
    submenu(
        &bar,
        "显示",
        view_items.into_iter().chain(vec![
            Some(cb_item("显示 / 隐藏隐藏的项目", "⇧⌘.", actions::toggle_hidden)),
            Some(item("刷新", Some(sel!(refresh:)), "⌘R")),
            None,
            Some(item("显示 / 隐藏侧边栏", Some(sel!(toggleSidebar:)), "⌃⌘S")),
            Some(item("显示所有标签页", Some(sel!(toggleTabOverview:)), "⇧⌘\\")),
            Some(item("进入全屏", Some(sel!(toggleFullScreen:)), "⌃⌘F")),
        ]).collect(),
    );
    submenu(
        &bar,
        "前往",
        vec![
            Some(item("后退", Some(sel!(goBack:)), "⌘[")),
            Some(item("前进", Some(sel!(goForward:)), "⌘]")),
            Some(item("上一级", Some(sel!(goUp:)), "⌘↑")),
            None,
            Some(item("此电脑", Some(sel!(goThisPc:)), "⇧⌘C")),
            Some(item("主目录", Some(sel!(goHome:)), "⇧⌘H")),
            Some(item("下载", Some(sel!(goDownloads:)), "⌥⌘L")),
            None,
            Some(item("输入地址…", Some(sel!(focusAddress:)), "⌘L")),
            Some(item("搜索", Some(sel!(focusSearch:)), "⌘F")),
            None,
            Some(item("在此处打开终端", Some(sel!(openTerminal:)), "⌃⌘T")),
            Some(item("用代码编辑器打开", Some(sel!(openEditor:)), "⌃⌘E")),
            Some(cb_item("连接服务器…", "⌘K", dialogs::connect_server)),
        ],
    );
    let win = submenu(
        &bar,
        "窗口",
        vec![
            Some(item("最小化", Some(sel!(performMiniaturize:)), "⌘M")),
            Some(item("缩放", Some(sel!(performZoom:)), "")),
            None,
            Some(item("前置全部窗口", Some(sel!(arrangeInFront:)), "")),
        ],
    );
    app.setMainMenu(Some(&bar));
    app.setWindowsMenu(Some(&win));
}
