//! Native dialogs: alerts for confirmations, properties, connect to server and settings,
//! and the first-launch guide window with live permission checks.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSAlert, NSAlertStyle, NSAutoresizingMaskOptions, NSBackingStoreType, NSButton, NSColor, NSComboBox,
    NSFont, NSImageView, NSPopUpButton, NSStackView, NSStackViewGravity, NSTextField, NSUserInterfaceLayoutOrientation,
    NSView, NSWindow, NSWindowStyleMask, NSLayoutAttribute,
};


use crate::actions::{self, g};
use crate::config::{self, Config};

use crate::kit::{self, mtm, ns, rect};

const FIRST: isize = 1000;
const SECOND: isize = 1001;
const THIRD: isize = 1002;

pub fn confirm(title: &str, info: &str, ok: &str, destructive: bool) -> bool {
    let a = NSAlert::new(mtm());
    a.setMessageText(&ns(title));
    a.setInformativeText(&ns(info));
    let b = a.addButtonWithTitle(&ns(ok));
    if destructive {
        b.setHasDestructiveAction(true);
        a.setAlertStyle(NSAlertStyle::Critical);
    }
    a.addButtonWithTitle(&ns("取消"));
    a.runModal() == FIRST
}

// ---------------------------------------------------------------------------

pub fn properties(paths: Vec<PathBuf>) {
    crate::props::open(paths);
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

fn perm_string(mode: u32) -> String {
    let mut s = String::new();
    s.push(match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        _ => '-',
    });
    for shift in [6, 3, 0] {
        let b = (mode >> shift) & 7;
        s.push(if b & 4 != 0 { 'r' } else { '-' });
        s.push(if b & 2 != 0 { 'w' } else { '-' });
        s.push(if b & 1 != 0 { 'x' } else { '-' });
    }
    s
}

// ---------------------------------------------------------------------------

pub fn connect_server() {
    let m = mtm();
    let a = NSAlert::new(m);
    a.setMessageText(&ns("连接到服务器"));
    a.setInformativeText(&ns("挂载网络共享（和访达的“连接服务器”一样）。系统会弹出登录窗口，连接后会出现在左侧“网络”里。\n例如：smb://nas.local/home、afp://server/share、nfs://host/export、https://dav.example.com"));
    let recent = g(|g| g.state.recent_servers.clone());
    let combo = NSComboBox::initWithFrame(NSComboBox::alloc(m), rect(0.0, 0.0, 380.0, 26.0));
    for s in &recent {
        unsafe { combo.addItemWithObjectValue(&ns(s)) };
    }
    combo.setStringValue(&ns(recent.first().map(|s| s.as_str()).unwrap_or("smb://")));
    combo.setPlaceholderString(Some(&ns("smb://192.168.1.10/共享")));
    a.setAccessoryView(Some(&combo));
    a.addButtonWithTitle(&ns("连接"));
    a.addButtonWithTitle(&ns("取消"));
    a.window().setInitialFirstResponder(Some(&combo));
    if a.runModal() == FIRST {
        actions::connect(&combo.stringValue().to_string());
    }
}

// ---------------------------------------------------------------------------

fn popup(items: &[String], selected: &str, frame: objc2_foundation::NSRect) -> Retained<NSComboBox> {
    let c = NSComboBox::initWithFrame(NSComboBox::alloc(mtm()), frame);
    for s in items {
        unsafe { c.addItemWithObjectValue(&ns(s)) };
    }
    c.setStringValue(&ns(selected));
    c
}

fn app_choices(all: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = all.iter().filter(|t| actions::app_installed(t)).map(|s| s.to_string()).collect();
    for t in all {
        if !v.iter().any(|x| x == t) {
            v.push(format!("{t}"));
        }
    }
    v
}

pub fn settings() {
    crate::settings::open();
}

pub fn open_config() {
    let (term, editor) = g(|g| (g.cfg.terminal.clone(), g.cfg.editor.clone()));
    let _ = Config::write_template(&term, &editor, false);
    let p = config::config_path();
    let ok = std::process::Command::new("open").arg("-a").arg(&editor).arg(&p).status().map(|s| s.success()).unwrap_or(false);
    if !ok {
        let _ = std::process::Command::new("open").arg("-t").arg(&p).spawn();
    }
}

// ---------------------------------------------------------------------------
// First-launch guide

const STEPS: [&str; 4] = ["欢迎", "权限检查", "默认 App", "右键菜单"];

struct Onb {
    window: Retained<NSWindow>,
    step: usize,
    terminal: String,
    editor: String,
    term_box: Option<Retained<NSComboBox>>,
    ed_box: Option<Retained<NSComboBox>>,
    fda: bool,
    spotlight: Arc<Mutex<Option<Option<bool>>>>,
    shown_spotlight: Option<Option<bool>>,
}

thread_local! {
    static ONB: RefCell<Option<Onb>> = const { RefCell::new(None) };
}

pub fn show_onboarding() {
    if ONB.with(|o| o.borrow().is_some()) {
        ONB.with(|o| o.borrow().as_ref().map(|o| o.window.makeKeyAndOrderFront(None)));
        return;
    }
    let m = mtm();
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(m),
            rect(0.0, 0.0, 660.0, 520.0),
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns("欢迎使用 WinExplorer"));
    window.setTitlebarAppearsTransparent(true);
    let spotlight = Arc::new(Mutex::new(None));
    let s2 = spotlight.clone();
    std::thread::spawn(move || {
        *s2.lock().unwrap() = Some(crate::search::spotlight_status());
    });
    let has_cfg = Config::mtime().is_some();
    let (cfg_term, cfg_ed) = g(|g| (g.cfg.terminal.clone(), g.cfg.editor.clone()));
    let terminal = if has_cfg { cfg_term } else { config::TERMINALS.iter().find(|t| actions::app_installed(t)).unwrap_or(&"Terminal").to_string() };
    let editor = if has_cfg { cfg_ed } else { config::EDITORS.iter().find(|t| actions::app_installed(t)).unwrap_or(&"Visual Studio Code").to_string() };
    ONB.with(|o| {
        *o.borrow_mut() = Some(Onb {
            window: window.clone(),
            step: 0,
            terminal,
            editor,
            term_box: None,
            ed_box: None,
            fda: crate::mac::has_full_disk_access(),
            spotlight,
            shown_spotlight: None,
        })
    });
    build_page();
    window.center();
    let shot = g(|g| g.shot.is_some());
    if shot {
        window.orderFront(None);
    } else {
        window.makeKeyAndOrderFront(None);
    }
}

pub fn onboarding_window() -> Option<Retained<NSWindow>> {
    ONB.with(|o| o.borrow().as_ref().map(|o| o.window.clone()))
}

/// For checking the guide's pages with --screenshot.
pub fn onboarding_step(step: usize) {
    set_step(step);
}

/// Opens the program again as a real app (installing it to ~/Applications first when needed).
pub fn relaunch() {
    match crate::mac::install_and_relaunch() {
        Ok(_) => {
            objc2_app_kit::NSApplication::sharedApplication(mtm()).terminate(None);
        }
        Err(e) => actions::toast_err(&format!("无法重新打开：{e}")),
    }
}

/// Re-checks permissions while the guide is open.
pub fn onboarding_tick() {
    let rebuild = ONB.with(|o| {
        let mut o = o.borrow_mut();
        let Some(o) = o.as_mut() else { return false };
        if o.step != 1 {
            return false;
        }
        let fda = crate::mac::has_full_disk_access();
        let sp = *o.spotlight.lock().unwrap();
        let changed = fda != o.fda || sp != o.shown_spotlight;
        o.fda = fda;
        changed
    });
    if rebuild {
        build_page();
    }
}

fn read_choices() {
    ONB.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            if let Some(t) = &o.term_box {
                let s = t.stringValue().to_string();
                if !s.trim().is_empty() {
                    o.terminal = s.trim().to_string();
                }
            }
            if let Some(e) = &o.ed_box {
                let s = e.stringValue().to_string();
                if !s.trim().is_empty() {
                    o.editor = s.trim().to_string();
                }
            }
        }
    });
}

fn set_step(step: usize) {
    read_choices();
    ONB.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            o.step = step;
        }
    });
    build_page();
}

fn finish() {
    read_choices();
    let Some(o) = ONB.with(|o| o.borrow_mut().take()) else { return };
    if Config::mtime().is_none() {
        let _ = Config::write_template(&o.terminal, &o.editor, false);
    } else {
        let _ = Config::set_string_key("terminal", &o.terminal);
        let _ = Config::set_string_key("editor", &o.editor);
    }
    g(|g| {
        if g.shot.is_none() {
            g.state.onboarding_done = true;
            g.state.save();
        }
    });
    o.window.close();
    actions::reload_config();
    actions::toast("设置完成！右键菜单可以在“设置 → 编辑配置文件”里自定义。");
}

fn vstack(spacing: f64) -> Retained<NSStackView> {
    let s = NSStackView::new(mtm());
    s.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
    s.setAlignment(NSLayoutAttribute::Leading);
    s.setSpacing(spacing);
    s
}

fn hstack(spacing: f64) -> Retained<NSStackView> {
    let s = NSStackView::new(mtm());
    s.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    s.setAlignment(NSLayoutAttribute::CenterY);
    s.setSpacing(spacing);
    s
}

fn symbol_view(name: &str, size: f64, color: Option<Retained<NSColor>>) -> Retained<NSImageView> {
    let iv = NSImageView::initWithFrame(NSImageView::alloc(mtm()), rect(0.0, 0.0, size, size));
    if let Some(img) = kit::symbol(name) {
        iv.setImage(Some(&img));
    }
    iv.setContentTintColor(Some(&color.unwrap_or_else(NSColor::controlAccentColor)));
    iv.setSymbolConfiguration(Some(&objc2_app_kit::NSImageSymbolConfiguration::configurationWithPointSize_weight(size * 0.8, 0.0)));
    unsafe {
        let _: () = objc2::msg_send![&*iv, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    iv.widthAnchor().constraintEqualToConstant(size).setActive(true);
    iv.heightAnchor().constraintEqualToConstant(size).setActive(true);
    iv
}

fn wrap(text: &str, size: f64, secondary: bool) -> Retained<NSTextField> {
    let l = kit::wrapping_label(text, size, secondary);
    l.setPreferredMaxLayoutWidth(540.0);
    l
}

fn feature_row(sym: &str, title: &str, desc: &str) -> Retained<NSStackView> {
    let row = hstack(12.0);
    row.setAlignment(NSLayoutAttribute::Top);
    row.addArrangedSubview(&symbol_view(sym, 26.0, None));
    let col = vstack(2.0);
    col.addArrangedSubview(&kit::bold_label(title, 13.0));
    col.addArrangedSubview(&wrap(desc, 12.0, true));
    row.addArrangedSubview(&col);
    row
}

fn perm_row(ok: bool, title: &str, desc: &str, button: Option<Retained<NSButton>>) -> Retained<NSStackView> {
    let row = hstack(10.0);
    row.setAlignment(NSLayoutAttribute::Top);
    let (sym, color) = if ok { ("checkmark.circle.fill", NSColor::systemGreenColor()) } else { ("exclamationmark.triangle.fill", NSColor::systemOrangeColor()) };
    row.addArrangedSubview(&symbol_view(sym, 20.0, Some(color)));
    let col = vstack(2.0);
    let head = hstack(8.0);
    head.addArrangedSubview(&kit::bold_label(title, 13.0));
    let st = kit::label(if ok { "已允许" } else { "未允许" });
    st.setFont(Some(&NSFont::systemFontOfSize(11.0)));
    st.setTextColor(Some(&*(if ok { NSColor::systemGreenColor() } else { NSColor::systemOrangeColor() })));
    head.addArrangedSubview(&st);
    col.addArrangedSubview(&head);
    let d = wrap(desc, 12.0, true);
    d.setPreferredMaxLayoutWidth(400.0);
    col.addArrangedSubview(&d);
    row.addArrangedSubview(&col);
    if let Some(b) = button {
        row.addArrangedSubview(&b);
    }
    row
}

fn build_page() {
    let m = mtm();
    let Some((window, step, terminal, editor, fda, spotlight)) =
        ONB.with(|o| o.borrow().as_ref().map(|o| (o.window.clone(), o.step, o.terminal.clone(), o.editor.clone(), o.fda, *o.spotlight.lock().unwrap())))
    else {
        return;
    };
    let root = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, 660.0, 520.0));
    let page = vstack(10.0);
    page.setEdgeInsets(objc2_foundation::NSEdgeInsets { top: 44.0, left: 36.0, bottom: 16.0, right: 36.0 });
    page.setFrame(rect(0.0, 56.0, 660.0, 464.0));
    page.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    page.setDistribution(objc2_app_kit::NSStackViewDistribution::GravityAreas);

    // Step indicator
    let steps = hstack(6.0);
    for (i, s) in STEPS.iter().enumerate() {
        let sym = if i < step { "checkmark.circle.fill".to_string() } else { format!("{}.circle{}", i + 1, if i == step { ".fill" } else { "" }) };
        let color = if i <= step { NSColor::controlAccentColor() } else { NSColor::tertiaryLabelColor() };
        steps.addArrangedSubview(&symbol_view(&sym, 18.0, Some(color)));
        let l = kit::label(s);
        l.setFont(Some(&*(if i == step { NSFont::boldSystemFontOfSize(12.0) } else { NSFont::systemFontOfSize(12.0) })));
        if i != step {
            l.setTextColor(Some(&NSColor::secondaryLabelColor()));
        }
        steps.addArrangedSubview(&l);
        if i + 1 < STEPS.len() {
            steps.addArrangedSubview(&kit::secondary_label("—", 12.0));
        }
    }
    page.addView_inGravity(&steps, NSStackViewGravity::Top);
    page.setCustomSpacing_afterView(18.0, &steps);

    let mut term_box = None;
    let mut ed_box = None;
    match step {
        0 => {
            page.addView_inGravity(&kit::bold_label("欢迎使用 WinExplorer", 24.0), NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("一个像 Windows 资源管理器一样好用、又和 macOS 风格统一的文件管理器。", 13.0, true), NSStackViewGravity::Top);
            for (sym, t, d) in [
                ("character.cursor.ibeam", "地址栏", "点击路径里的当前文件夹（或按 ⌘L）就能直接输入路径跳转，支持 ~ 和 Tab 补全；一键复制当前路径。"),
                ("externaldrive", "此电脑 · 网盘 · 挂载", "外置磁盘、磁盘映像、iCloud/OneDrive 等云盘、SMB/NFS 网络共享，支持装载、卸载和推出。"),
                ("filemenu.and.selection", "自定义右键菜单", "“在此处打开终端”“用 VS Code 打开”等，都能在配置文件里增删改。"),
                ("hand.draw", "和访达一样的拖放", "可以从其他 App 拖进来，也可以拖到访达、桌面或其他 App；⌘C / ⌘V 与访达互通。"),
                ("magnifyingglass", "Spotlight 搜索", "右上角搜索框直接用系统的 Spotlight 索引，秒出结果。"),
            ] {
                page.addView_inGravity(&feature_row(sym, t, d), NSStackViewGravity::Top);
            }
        }
        1 => {
            page.addView_inGravity(&kit::bold_label("权限检查", 20.0), NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("macOS 会保护一些文件夹。授予下面的权限后，就能像访达一样访问所有文件。状态会自动刷新。", 12.5, true), NSStackViewGravity::Top);
            let fda_btn = kit::button("打开系统设置", || crate::mac::open_settings("fda"));
            page.addView_inGravity(
                &perm_row(fda, "完全磁盘访问权限（推荐）", "访问邮件、信息、Safari、废纸篓、Time Machine 等受保护的位置。", if fda { None } else { Some(fda_btn) }),
                NSStackViewGravity::Top,
            );
            if !fda {
                let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
                let launcher = crate::mac::launching_app();
                let text = match &launcher {
                    Some((name, _)) => format!(
                        "为什么开关打开了还显示“未允许”？本程序现在是由“{name}”启动的，macOS 会按“{name}”的权限来判断，而不是看 winexplorer 的开关。\n\n解决办法（二选一）：\n① 点“安装为独立 App 并重新打开”：会放到 ~/Applications/WinExplorer.app，然后在完全磁盘访问权限里给“WinExplorer”打开开关。\n② 或者给“{name}”打开完全磁盘访问权限。"
                    ),
                    None => "在“隐私与安全性 → 完全磁盘访问权限”中点 “+”，选中本程序并打开开关。\n已经打开了还显示“未允许”？macOS 要等 App 重新启动后才生效，点“重新打开”即可。".to_string(),
                };
                let how = wrap(&text, 11.5, true);
                page.addView_inGravity(&how, NSStackViewGravity::Top);
                let btns = hstack(8.0);
                btns.addArrangedSubview(&kit::button("重新检测", || {
                    ONB.with(|o| {
                        if let Some(o) = o.borrow_mut().as_mut() {
                            o.fda = crate::mac::has_full_disk_access();
                        }
                    });
                    build_page();
                }));
                let relaunch_title = if launcher.is_some() { "安装为独立 App 并重新打开" } else { "重新打开" };
                btns.addArrangedSubview(&kit::button(relaunch_title, relaunch));
                if let Some((name, app)) = &launcher {
                    let app = app.clone();
                    btns.addArrangedSubview(&kit::button(&format!("在访达中显示“{name}”"), move || actions::reveal(&app)));
                } else {
                    let e2 = exe.clone();
                    btns.addArrangedSubview(&kit::button("复制本程序路径", move || actions::copy_text(&e2)));
                }
                page.addView_inGravity(&btns, NSStackViewGravity::Top);
            }
            let home = config::home();
            for (name, p) in [("桌面", home.join("Desktop")), ("文稿", home.join("Documents")), ("下载", home.join("Downloads"))] {
                let ok = crate::mac::can_read(&p);
                let btn = if ok {
                    None
                } else {
                    let p2 = p.clone();
                    Some(kit::button("请求访问", move || {
                        let _ = crate::mac::can_read(&p2);
                        build_page();
                    }))
                };
                page.addView_inGravity(&perm_row(ok, &format!("访问“{name}”文件夹"), "第一次打开时 macOS 会弹窗询问，点“允许”即可。", btn), NSStackViewGravity::Top);
            }
            let (ok, desc) = match spotlight {
                None => (false, "正在检查 Spotlight 索引状态…"),
                Some(Some(true)) => (true, "Spotlight 索引已开启，搜索会很快。"),
                Some(Some(false)) => (false, "Spotlight 索引已关闭，搜索可能找不到文件。"),
                Some(None) => (true, "无法读取索引状态（通常没问题）。"),
            };
            let btn = if spotlight == Some(Some(false)) { Some(kit::button("打开设置", || crate::mac::open_settings("spotlight"))) } else { None };
            page.addView_inGravity(&perm_row(ok, "Spotlight 索引", desc, btn), NSStackViewGravity::Top);
            ONB.with(|o| {
                if let Some(o) = o.borrow_mut().as_mut() {
                    o.shown_spotlight = spotlight;
                }
            });
        }
        2 => {
            page.addView_inGravity(&kit::bold_label("选择默认 App", 20.0), NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("右键菜单里的“在此处打开终端”和“用编辑器打开”会使用这里的选择，以后也能在设置或配置文件里改。可以直接输入任意 App 的名字。", 12.5, true), NSStackViewGravity::Top);
            let r1 = hstack(10.0);
            let l1 = kit::bold_label("默认终端", 13.0);
            r1.addArrangedSubview(&l1);
            let tb = popup(&app_choices(config::TERMINALS), &terminal, rect(0.0, 0.0, 260.0, 26.0));
            r1.addArrangedSubview(&tb);
            page.addView_inGravity(&r1, NSStackViewGravity::Top);
            let r2 = hstack(10.0);
            r2.addArrangedSubview(&kit::bold_label("代码编辑器", 13.0));
            let eb = popup(&app_choices(config::EDITORS), &editor, rect(0.0, 0.0, 260.0, 26.0));
            r2.addArrangedSubview(&eb);
            page.addView_inGravity(&r2, NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("列表里排在前面的是这台 Mac 上已安装的 App。", 11.5, true), NSStackViewGravity::Top);
            term_box = Some(tb);
            ed_box = Some(eb);
        }
        _ => {
            page.addView_inGravity(&kit::bold_label("自定义右键菜单", 20.0), NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("完成后会创建一个配置文件，随时可以编辑它来增加自己的右键菜单项，保存后立即生效。", 12.5, true), NSStackViewGravity::Top);
            let r = hstack(8.0);
            r.addArrangedSubview(&kit::label("配置文件："));
            let pl = kit::label(&config::tilde(&config::config_path()));
            pl.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(12.0, 0.0)));
            r.addArrangedSubview(&pl);
            page.addView_inGravity(&r, NSStackViewGravity::Top);
            let example = format!(
                "[[menu]]\nname = \"用 Sublime Text 打开\"\nrun = [\"open\", \"-a\", \"Sublime Text\", \"{{paths}}\"]\nwhen = [\"file\", \"folder\", \"multi\"]\n\n[[menu]]\nname = \"转换为 PDF\"\nshell = \"cupsfilter {{path}} > {{stem}}.pdf\"\nwhen = [\"file\"]\nextensions = [\"txt\", \"rtf\"]\n\nterminal = \"{terminal}\"   # 默认终端"
            );
            let code = NSTextField::wrappingLabelWithString(&ns(&example), m);
            code.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.5, 0.0)));
            code.setSelectable(true);
            page.addView_inGravity(&code, NSStackViewGravity::Top);
            page.addView_inGravity(&wrap("占位符：{path} 选中项 · {paths} 全部选中项 · {dir} 所在文件夹 · {name} 文件名 · {stem} 不含扩展名 · {ext} 扩展名", 11.5, true), NSStackViewGravity::Top);
        }
    }
    root.addSubview(&page);

    // Buttons
    let bar = hstack(10.0);
    bar.setFrame(rect(24.0, 14.0, 612.0, 32.0));
    bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    let skip = kit::button("跳过", finish);
    skip.setBordered(false);
    skip.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    bar.addView_inGravity(&skip, NSStackViewGravity::Leading);
    if step > 0 {
        bar.addView_inGravity(&kit::button("上一步", move || set_step(step - 1)), NSStackViewGravity::Trailing);
    }
    let last = step + 1 == STEPS.len();
    let next = kit::button(if last { "开始使用" } else { "下一步" }, move || if last { finish() } else { set_step(step + 1) });
    next.setKeyEquivalent(&ns("\r"));
    bar.addView_inGravity(&next, NSStackViewGravity::Trailing);
    root.addSubview(&bar);

    window.setContentView(Some(&root));
    ONB.with(|o| {
        if let Some(o) = o.borrow_mut().as_mut() {
            o.term_box = term_box;
            o.ed_box = ed_box;
        }
    });
}

#[allow(dead_code)]
fn _unused(_: NSPopUpButton) {}
