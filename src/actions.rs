//! Shared state and the file operations the windows ask for.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Instant, SystemTime};

use objc2::rc::Retained;
use objc2_app_kit::{NSApplication, NSBitmapImageFileType, NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSDictionary;

use crate::browser::{self, Loc, SortCol, all_browsers, reload};
use crate::config::{self, Config, MenuItem, State};
use crate::fsops::{self, Job, JobKind};
use crate::kit::{mtm, ns};
use crate::volumes::{self, Snapshot, VolMsg, Volume};

pub struct Global {
    pub cfg: Config,
    pub cfg_mtime: Option<SystemTime>,
    pub state: State,
    pub snap: Snapshot,
    pub vol_rx: Receiver<Snapshot>,
    pub msg_tx: Sender<VolMsg>,
    pub msg_rx: Receiver<VolMsg>,
    pub jobs: Vec<Job>,
    pub cut: Option<(Vec<PathBuf>, isize)>,
    pub sort: (SortCol, bool),
    pub group: crate::groups::GroupBy,
    pub shot: Option<PathBuf>,
    pub last_poll: Instant,
    pub started: Instant,
}

thread_local! {
    static G: RefCell<Option<Global>> = const { RefCell::new(None) };
}

/// Access to the shared state. Never call AppKit inside: AppKit may call back into us.
pub fn g<R>(f: impl FnOnce(&mut Global) -> R) -> R {
    G.with(|x| f(x.borrow_mut().as_mut().expect("state is set up")))
}

pub fn init(shot: Option<PathBuf>) -> Option<String> {
    let (cfg, err) = Config::load();
    let (msg_tx, msg_rx) = channel();
    let images = volumes::image_devices();
    let snap = Snapshot { volumes: volumes::list_volumes(&images), unmounted: vec![], clouds: volumes::cloud_drives() };
    G.with(|x| {
        *x.borrow_mut() = Some(Global {
            cfg_mtime: Config::mtime(),
            cfg,
            state: State::load(),
            snap,
            vol_rx: volumes::spawn_watcher(),
            msg_tx,
            msg_rx,
            jobs: vec![],
            cut: None,
            sort: (SortCol::Name, true),
            group: crate::groups::GroupBy::None,
            shot,
            last_poll: Instant::now(),
            started: Instant::now(),
        })
    });
    err
}

// ---------------------------------------------------------------------------
// Messages in the status bar

pub fn toast(msg: &str) {
    say(msg, false);
}

pub fn toast_err(msg: &str) {
    say(msg, true);
    objc2_app_kit::NSBeep();
}

fn say(msg: &str, err: bool) {
    let target = browser::key_browser();
    for b in all_browsers() {
        if target.as_ref().map(|t| t.id == b.id).unwrap_or(true) {
            b.d.borrow_mut().status_msg = Some((msg.to_string(), err, Instant::now()));
            browser::update_status(&b);
        }
    }
}

// ---------------------------------------------------------------------------
// Periodic work (a timer calls this a few times a second)

pub fn tick() {
    crate::update::tick();
    // Disks changed?
    let snap = g(|g| {
        let mut last = None;
        while let Ok(s) = g.vol_rx.try_recv() {
            last = Some(s);
        }
        if let Some(s) = &last {
            g.snap = s.clone();
        }
        last
    });
    if snap.is_some() {
        for b in all_browsers() {
            browser::rebuild_side(&b);
            if matches!(b.loc(), Loc::ThisPc) {
                reload(&b);
            }
        }
    }
    // Results of mount / eject / commands.
    let msgs: Vec<VolMsg> = g(|g| std::iter::from_fn(|| g.msg_rx.try_recv().ok()).collect());
    for m in msgs {
        match m {
            VolMsg::Done(t) => toast(&t),
            VolMsg::Failed(t) => toast_err(if t.is_empty() { "操作失败" } else { &t }),
        }
    }
    // Copy / move jobs.
    let (finished, progress): (Vec<fsops::Progress>, Option<(String, f64)>) = g(|g| {
        let mut done = vec![];
        let mut i = 0;
        while i < g.jobs.len() {
            if g.jobs[i].progress.lock().unwrap().finished {
                let j = g.jobs.remove(i);
                done.push(j.progress.lock().unwrap().clone());
            } else {
                i += 1;
            }
        }
        let prog = g.jobs.first().map(|j| {
            let p = j.progress.lock().unwrap();
            let frac = if p.total_bytes == 0 { 0.0 } else { p.done_bytes as f64 / p.total_bytes as f64 };
            let label = if g.jobs.len() > 1 { format!("{}（还有 {} 个任务）", j.label, g.jobs.len() - 1) } else { j.label.clone() };
            (label, frac)
        });
        (done, prog)
    });
    for b in all_browsers() {
        let v = b.v();
        match &progress {
            Some((label, frac)) => {
                v.job_box.setHidden(false);
                v.job_label.setStringValue(&ns(label));
                v.progress.setDoubleValue(*frac);
            }
            None => v.job_box.setHidden(true),
        }
    }
    if !finished.is_empty() {
        let mut created: HashSet<PathBuf> = HashSet::new();
        for p in &finished {
            for e in p.errors.iter().take(3) {
                toast_err(e);
            }
            created.extend(p.created.iter().cloned());
        }
        for b in all_browsers() {
            reload(&b);
            let mine: Vec<PathBuf> = created.iter().filter(|c| b.d.borrow().rows.iter().any(|r| &r.entry.path == *c)).cloned().collect();
            if !mine.is_empty() {
                browser::select_paths(&b, &mine, true);
            }
        }
    }
    // Thumbnails finished in the background.
    let done = crate::thumbs::take_done();
    if !done.is_empty() {
        for b in all_browsers() {
            browser::thumbs_ready(&b, &done);
        }
    }
    // Spotlight results streaming in.
    for b in all_browsers() {
        let grew = b.d.borrow_mut().search.as_mut().map(|s| s.poll()).unwrap_or(false);
        if grew {
            reload(&b);
        }
    }
    // Once a second: folders changed on disk, config file changed, status messages expired.
    let due = g(|g| {
        if g.last_poll.elapsed().as_millis() > 900 {
            g.last_poll = Instant::now();
            true
        } else {
            false
        }
    });
    if due {
        for b in all_browsers() {
            let (dir, mtime, renaming) = {
                let d = b.d.borrow();
                (d.loc.dir().map(|p| p.to_path_buf()), d.dir_mtime, d.renaming.is_some())
            };
            if let Some(dir) = dir {
                let m = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
                let busy = b.d.borrow().loading;
                if m != mtime && !renaming && !busy {
                    browser::reload_async(&b, vec![], false);
                }
            }
            browser::update_status(&b);
        }
        let changed = g(|g| Config::mtime() != g.cfg_mtime);
        if changed {
            reload_config();
            toast("已重新加载配置文件");
        }
        let cc = NSPasteboard::generalPasteboard().changeCount();
        g(|g| {
            if g.cut.as_ref().map(|(_, c)| *c != cc).unwrap_or(false) {
                g.cut = None;
            }
        });
        crate::dialogs::onboarding_tick();
        crate::props::tick();
    }
}

pub fn reload_config() {
    let (c, err) = Config::load();
    g(|g| {
        g.cfg = c;
        g.cfg_mtime = Config::mtime();
    });
    crate::terminal::reload_style();
    if let Some(e) = err {
        toast_err(&e);
    }
    for b in all_browsers() {
        browser::rebuild_side(&b);
        reload(&b);
    }
}

// ---------------------------------------------------------------------------
// --screenshot

pub fn take_screenshot() {
    let path = g(|g| g.shot.clone());
    let Some(path) = path else { return };
    let mut result = Err("没有窗口".to_string());
    let which = std::env::var("WX_SHOT_WINDOW").ok();
    let window = if which.as_deref() == Some("onboard") {
        crate::dialogs::onboarding_window()
    } else if which.as_deref() == Some("connect") {
        crate::connect::window()
    } else if which.as_deref() == Some("settings") {
        crate::settings::window()
    } else if which.as_deref() == Some("props") {
        crate::props::first_window()
    } else {
        browser::key_browser().map(|b| b.v().window.clone())
    };
    if let Some(window) = window {
        let content = window.contentView();
        let frame_view = content.as_ref().and_then(|c| unsafe { c.superview() }).or(content);
        if let Some(view) = frame_view {
            let bounds = view.bounds();
            if let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) {
                view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
                let props = NSDictionary::new();
                if let Some(data) = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) } {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    result = std::fs::write(&path, data.to_vec()).map_err(|e| e.to_string());
                }
            }
        }
    }
    if let Err(e) = result {
        eprintln!("screenshot failed: {e}");
    }
    NSApplication::sharedApplication(mtm()).terminate(None);
}

// ---------------------------------------------------------------------------
// Files

pub fn open_path(p: &Path) {
    let _ = Command::new("open").arg(p).spawn();
}

pub fn open_url(url: &str) {
    let _ = Command::new("open").arg(url).spawn();
}

pub fn reveal(p: &Path) {
    let _ = Command::new("open").arg("-R").arg(p).spawn();
}

pub fn quick_look(ps: Vec<PathBuf>) {
    crate::preview::toggle(ps);
}

pub fn copy_text(s: &str) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe {
        pb.setString_forType(&ns(s), NSPasteboardTypeString);
    }
    toast(&format!("已复制：{s}"));
}

pub fn copy_files(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    crate::mac::write_files_to_pasteboard(&ps);
    g(|g| g.cut = None);
    toast(&format!("已复制 {} 个项目（可以粘贴到访达或其他 App）", ps.len()));
}

pub fn cut_files(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    crate::mac::write_files_to_pasteboard(&ps);
    let cc = NSPasteboard::generalPasteboard().changeCount();
    let n = ps.len();
    g(|g| g.cut = Some((ps, cc)));
    toast(&format!("已剪切 {n} 个项目，粘贴后将移动"));
    for b in all_browsers() {
        b.v().table.reloadData();
        b.v().grid.reloadData();
    }
}

pub fn paste_into(dest: PathBuf, force_move: bool) {
    let files = crate::mac::read_files_from_pasteboard();
    if files.is_empty() {
        toast_err("剪贴板里没有文件");
        return;
    }
    let is_cut = g(|g| g.cut.as_ref().map(|(c, _)| *c == files).unwrap_or(false));
    let kind = if is_cut || force_move { JobKind::Move } else { JobKind::Copy };
    start_job(kind, files, dest);
    if is_cut {
        g(|g| g.cut = None);
    }
}

pub fn start_job(kind: JobKind, sources: Vec<PathBuf>, dest: PathBuf) {
    if sources.is_empty() {
        return;
    }
    let job = fsops::start_job(kind, sources, dest);
    g(|g| g.jobs.push(job));
}

pub fn cancel_jobs() {
    g(|g| {
        for j in &g.jobs {
            j.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    });
}

pub fn trash(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    if g(|g| g.cfg.confirm_trash) && !crate::dialogs::confirm(&format!("要把 {} 个项目移到废纸篓吗？", ps.len()), "", "移到废纸篓", false) {
        return;
    }
    let mut n = 0;
    for p in &ps {
        match crate::mac::trash(p) {
            Ok(()) => n += 1,
            Err(e) => toast_err(&format!("无法移到废纸篓：{e}")),
        }
    }
    for b in all_browsers() {
        reload(&b);
    }
    if n > 0 {
        toast(&format!("已将 {n} 个项目移到废纸篓"));
    }
}

pub fn delete_forever(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    let what = if ps.len() == 1 { format!("“{}”", ps[0].file_name().unwrap_or_default().to_string_lossy()) } else { format!("这 {} 个项目", ps.len()) };
    if !crate::dialogs::confirm(&format!("确定要永久删除{what}吗？"), "此操作无法撤销，项目不会进入废纸篓。", "永久删除", true) {
        return;
    }
    for p in &ps {
        let r = if p.is_dir() && !p.is_symlink() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        if let Err(e) = r {
            toast_err(&format!("无法删除：{}", fsops::explain_io(&e)));
        }
    }
    for b in all_browsers() {
        reload(&b);
    }
}

pub fn rename(path: &Path, new: &str) {
    let new = new.trim();
    let old = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if new.is_empty() || new == old {
        return;
    }
    if new.contains('/') {
        return toast_err("文件名不能包含“/”");
    }
    let target = path.with_file_name(new);
    if target.exists() && new.to_lowercase() != old.to_lowercase() {
        return toast_err(&format!("已经有名为“{new}”的项目了"));
    }
    if let Err(e) = std::fs::rename(path, &target) {
        toast_err(&format!("重命名失败：{}", fsops::explain_io(&e)));
        return;
    }
    for b in all_browsers() {
        reload(&b);
        browser::select_paths(&b, &[target.clone()], true);
    }
}

pub fn new_folder(b: &std::rc::Rc<browser::Browser>) {
    let Some(dir) = b.cwd() else { return };
    let p = fsops::unique_path(&dir, "新建文件夹");
    match std::fs::create_dir(&p) {
        Ok(()) => {
            reload(b);
            browser::start_rename(b, &p);
        }
        Err(e) => toast_err(&format!("无法新建文件夹：{}", fsops::explain_io(&e))),
    }
}

pub fn new_file(b: &std::rc::Rc<browser::Browser>) {
    let Some(dir) = b.cwd() else { return };
    let p = fsops::unique_path(&dir, "新建文本文档.txt");
    match std::fs::write(&p, b"") {
        Ok(()) => {
            reload(b);
            browser::start_rename(b, &p);
        }
        Err(e) => toast_err(&format!("无法新建文件：{}", fsops::explain_io(&e))),
    }
}

pub fn compress(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    let dir = ps[0].parent().map(|p| p.to_path_buf()).unwrap_or_else(config::home);
    if ps.len() == 1 {
        let name = format!("{}.zip", ps[0].file_name().unwrap_or_default().to_string_lossy());
        let dst = fsops::unique_path(&dir, &name);
        run_report(Command::new("ditto").args(["-c", "-k", "--sequesterRsrc", "--keepParent"]).arg(&ps[0]).arg(&dst));
    } else {
        let dst = fsops::unique_path(&dir, "归档.zip");
        let mut c = Command::new("zip");
        c.arg("-r").arg("-y").arg(&dst).current_dir(&dir);
        for p in &ps {
            c.arg(p.file_name().unwrap_or_default());
        }
        run_report(&mut c);
    }
    toast("正在压缩…");
}

pub fn pin(p: &Path) {
    let s = p.to_string_lossy().to_string();
    g(|g| {
        if !g.state.pinned.contains(&s) {
            g.state.pinned.push(s);
            g.state.save();
        }
    });
    for b in all_browsers() {
        browser::rebuild_side(&b);
    }
}

pub fn unpin(p: &Path) {
    let s = p.to_string_lossy().to_string();
    g(|g| {
        g.state.pinned.retain(|x| *x != s);
        g.state.save();
    });
    for b in all_browsers() {
        browser::rebuild_side(&b);
    }
}

pub fn toggle_hidden() {
    let now = g(|g| {
        g.cfg.show_hidden = !g.cfg.show_hidden;
        g.cfg.show_hidden
    });
    let _ = Config::set_bool_key("show_hidden", now);
    g(|g| g.cfg_mtime = Config::mtime());
    for b in all_browsers() {
        reload(&b);
    }
    toast(if now { "显示隐藏文件" } else { "不显示隐藏文件" });
}

pub fn set_group(by: crate::groups::GroupBy) {
    g(|g| {
        g.group = by;
        g.state.group_by = by.key().to_string();
        if g.shot.is_none() {
            g.state.save();
        }
    });
    for b in all_browsers() {
        b.d.borrow_mut().collapsed.clear();
        reload(&b);
    }
}

pub fn set_sort(col: SortCol) {
    let (c, asc) = g(|g| {
        if g.sort.0 == col {
            g.sort.1 = !g.sort.1;
        } else {
            g.sort = (col, col == SortCol::Name || col == SortCol::Kind);
        }
        g.sort
    });
    let key = match c {
        SortCol::Name => "name",
        SortCol::Date => "date",
        SortCol::Kind => "kind",
        SortCol::Size => "size",
    };
    for b in all_browsers() {
        let sd = objc2_foundation::NSSortDescriptor::sortDescriptorWithKey_ascending(Some(&ns(key)), asc);
        // Setting the descriptors makes the table call back, which re-sorts.
        b.v().table.setSortDescriptors(&objc2_foundation::NSArray::from_retained_slice(&[sd]));
        browser::resort(&b);
    }
}

// ---------------------------------------------------------------------------
// Disks and servers

pub fn eject(v: &Volume) {
    volumes::eject(v, msg_tx());
}

pub fn unmount(v: &Volume, force: bool) {
    volumes::unmount(v, force, msg_tx());
}

pub fn mount_partition(id: &str, name: &str) {
    toast(&format!("正在装载“{name}”…"));
    volumes::mount_partition(id, name, msg_tx());
}

pub fn attach_image(p: &Path) {
    toast("正在装载磁盘映像…");
    volumes::attach_image(p, msg_tx());
}

pub fn connect(url: &str) {
    let url = url.trim().to_string();
    if url.is_empty() {
        return;
    }
    g(|g| {
        g.state.recent_servers.retain(|u| *u != url);
        g.state.recent_servers.insert(0, url.clone());
        g.state.recent_servers.truncate(8);
        if g.shot.is_none() {
            g.state.save();
        }
    });
    toast(&format!("正在连接 {url} …（系统可能会弹出登录窗口）"));
    volumes::connect_server(&url, msg_tx());
}

fn msg_tx() -> Sender<VolMsg> {
    g(|g| g.msg_tx.clone())
}

// ---------------------------------------------------------------------------
// Terminal, editor and the custom menu items from the config file

pub fn terminal(dir: PathBuf) {
    let argv = g(|g| g.cfg.terminal_argv(&dir));
    if let Some((prog, args)) = argv.split_first() {
        run_report(Command::new(prog).args(args).current_dir(&dir));
    }
}

pub fn editor(ps: Vec<PathBuf>) {
    if ps.is_empty() {
        return;
    }
    let editor = g(|g| g.cfg.editor.clone());
    run_report(Command::new("open").arg("-a").arg(editor).args(&ps));
}

/// What a right-click menu is about.
#[derive(Debug, Clone)]
pub struct MenuCtx {
    pub paths: Vec<PathBuf>,
    pub dir: PathBuf,
    pub cwd: PathBuf,
    pub background: bool,
}

pub fn custom_items(mc: &MenuCtx) -> Vec<MenuItem> {
    let menu = g(|g| g.cfg.menu.clone());
    let multi = mc.paths.len() > 1;
    let mut out = vec![];
    for m in menu {
        let when: Vec<String> = if m.when.is_empty() { vec!["file".into(), "folder".into()] } else { m.when.iter().map(|s| s.to_lowercase()).collect() };
        let ok = if mc.background {
            when.iter().any(|w| w == "background")
        } else {
            if multi && !when.iter().any(|w| w == "multi") {
                continue;
            }
            mc.paths.iter().all(|p| {
                let is_folder = p.is_dir() && !crate::mac::is_package(p);
                let kind_ok = if is_folder { when.iter().any(|w| w == "folder") } else { when.iter().any(|w| w == "file") };
                let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                let ext_ok = m.extensions.is_empty() || m.extensions.iter().any(|x| x.trim_start_matches('.').to_lowercase() == ext);
                kind_ok && ext_ok
            })
        };
        if ok {
            out.push(m);
        }
    }
    out
}

pub fn run_custom(item: &MenuItem, mc: &MenuCtx) {
    let first = mc.paths.first().cloned().unwrap_or_else(|| mc.cwd.clone());
    let name = first.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let stem = first.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let ext = first.extension().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let all: Vec<String> = if mc.paths.is_empty() { vec![mc.cwd.to_string_lossy().to_string()] } else { mc.paths.iter().map(|p| p.to_string_lossy().to_string()).collect() };
    let dir = mc.dir.to_string_lossy().to_string();
    let cwd = mc.cwd.to_string_lossy().to_string();
    let path = first.to_string_lossy().to_string();
    match item.action.as_str() {
        "terminal" => return terminal(mc.dir.clone()),
        "editor" => return editor(if mc.background { vec![mc.cwd.clone()] } else { mc.paths.clone() }),
        "" => {}
        other => return toast_err(&format!("未知的内置动作：{other}")),
    }
    let env: Vec<(&str, String)> = vec![("WX_PATH", path.clone()), ("WX_PATHS", all.join("\n")), ("WX_DIR", dir.clone()), ("WX_CWD", cwd.clone())];
    if !item.run.is_empty() {
        let mut argv = Vec::new();
        for a in &item.run {
            if a == "{paths}" {
                argv.extend(all.iter().cloned());
            } else {
                argv.push(
                    a.replace("{paths}", &all.join(" "))
                        .replace("{path}", &path)
                        .replace("{dir}", &dir)
                        .replace("{cwd}", &cwd)
                        .replace("{name}", &name)
                        .replace("{stem}", &stem)
                        .replace("{ext}", &ext),
                );
            }
        }
        let (prog, args) = argv.split_first().unwrap();
        run_report(Command::new(config::expand_tilde(prog)).args(args).current_dir(&mc.dir).envs(env));
    } else if !item.shell.is_empty() {
        let q = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
        let script = item
            .shell
            .replace("{paths}", &all.iter().map(|s| q(s)).collect::<Vec<_>>().join(" "))
            .replace("{path}", &q(&path))
            .replace("{dir}", &q(&dir))
            .replace("{cwd}", &q(&cwd))
            .replace("{name}", &q(&name))
            .replace("{stem}", &q(&stem))
            .replace("{ext}", &q(&ext));
        run_report(Command::new("/bin/zsh").arg("-lc").arg(script).current_dir(&mc.dir).envs(env));
    } else {
        toast_err(&format!("菜单项“{}”没有设置 run 或 shell", item.name));
    }
}

/// Runs a command; a failure (non-zero exit) shows in the status bar.
pub fn run_report(cmd: &mut Command) {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let prog = cmd.get_program().to_string_lossy().to_string();
    let tx = msg_tx();
    match cmd.spawn() {
        Ok(child) => {
            std::thread::spawn(move || {
                if let Ok(o) = child.wait_with_output() {
                    if !o.status.success() {
                        let mut e = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        if e.is_empty() {
                            e = format!("“{prog}”运行失败（退出码 {}）", o.status.code().unwrap_or(-1));
                        }
                        let _ = tx.send(VolMsg::Failed(e.chars().take(300).collect()));
                    }
                }
            });
        }
        Err(e) => toast_err(&format!("无法运行“{prog}”：{e}")),
    }
}

pub fn app_installed(name: &str) -> bool {
    let home = config::home();
    [
        PathBuf::from(format!("/Applications/{name}.app")),
        PathBuf::from(format!("/System/Applications/{name}.app")),
        PathBuf::from(format!("/System/Applications/Utilities/{name}.app")),
        home.join(format!("Applications/{name}.app")),
    ]
    .iter()
    .any(|p| p.exists())
}

/// "file2" < "file10", case-insensitive.
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek(), bi.peek()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().filter(|c| c.is_ascii_digit()) {
                    na.push(*c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().filter(|c| c.is_ascii_digit()) {
                    nb.push(*c);
                    bi.next();
                }
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let o = ta.len().cmp(&tb.len()).then(ta.cmp(tb));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let (x, y) = (x.to_lowercase().next().unwrap_or(*x), y.to_lowercase().next().unwrap_or(*y));
                if x != y {
                    return x.cmp(&y);
                }
                ai.next();
                bi.next();
            }
        }
    }
}

#[allow(dead_code)]
fn _keep(_: Retained<NSPasteboard>) {}
