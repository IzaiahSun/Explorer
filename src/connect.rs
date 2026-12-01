//! "Connect to network storage": a step-by-step guide for SMB, FTP and SFTP.
//!
//! SMB and FTP are mounted by macOS itself (FTP read-only, as in Finder). SFTP needs
//! SSHFS (with macFUSE); without it the guide offers an sftp session in the terminal.

use std::cell::RefCell;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_app_kit::{
    NSBackingStoreType, NSBox, NSBoxType, NSButton, NSColor, NSControlStateValueOff, NSControlStateValueOn, NSFont,
    NSProgressIndicator, NSProgressIndicatorStyle, NSSecureTextField, NSTextField, NSView, NSWindow, NSWindowStyleMask,
};

use crate::actions::{self, g};
use crate::config::{self, SavedServer};
use crate::kit::{self, mtm, ns, rect};

const W: f64 = 640.0;
const H: f64 = 600.0;
/// Height of the bottom bar with the buttons.
const BAR: f64 = 60.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Proto {
    Smb,
    Nfs,
    WebDav,
    Ftp,
    Sftp,
}

impl Proto {
    /// In the order the guide shows them: the usual NAS protocols first.
    const ALL: [Proto; 5] = [Proto::Smb, Proto::Nfs, Proto::WebDav, Proto::Ftp, Proto::Sftp];

    fn key(self) -> &'static str {
        match self {
            Proto::Smb => "smb",
            Proto::Nfs => "nfs",
            Proto::WebDav => "webdav",
            Proto::Ftp => "ftp",
            Proto::Sftp => "sftp",
        }
    }
    fn from_key(s: &str) -> Proto {
        match s.to_lowercase().as_str() {
            "ftp" => Proto::Ftp,
            "sftp" | "ssh" => Proto::Sftp,
            "nfs" => Proto::Nfs,
            "webdav" | "dav" | "davs" | "http" | "https" => Proto::WebDav,
            _ => Proto::Smb,
        }
    }
    fn title(self) -> &'static str {
        match self {
            Proto::Smb => "SMB",
            Proto::Nfs => "NFS",
            Proto::WebDav => "WebDAV",
            Proto::Ftp => "FTP",
            Proto::Sftp => "SFTP",
        }
    }
    fn subtitle(self) -> &'static str {
        match self {
            Proto::Smb => "Windows 共享、NAS、别的 Mac。最常用，可以读写。",
            Proto::Nfs => "Linux 和 NAS 常用，按 IP 授权，不用密码。",
            Proto::WebDav => "走网页协议，NAS 和网盘（坚果云、Nextcloud）常用。",
            Proto::Ftp => "老式文件服务器。macOS 只能只读装载。",
            Proto::Sftp => "通过 SSH 访问服务器上的文件，需要 SSHFS。",
        }
    }
    fn symbol(self) -> &'static str {
        match self {
            Proto::Smb => "externaldrive.connected.to.line.below.fill",
            Proto::Nfs => "server.rack",
            Proto::WebDav => "globe",
            Proto::Ftp => "arrow.up.arrow.down.circle.fill",
            Proto::Sftp => "lock.fill",
        }
    }
    fn color(self) -> [u8; 3] {
        match self {
            Proto::Smb => [10, 132, 255],
            Proto::Nfs => [88, 86, 214],
            Proto::WebDav => [0, 170, 170],
            Proto::Ftp => [255, 149, 0],
            Proto::Sftp => [52, 199, 89],
        }
    }
    fn port(self) -> u16 {
        match self {
            Proto::Smb => 445,
            Proto::Nfs => 2049,
            Proto::WebDav => 443,
            Proto::Ftp => 21,
            Proto::Sftp => 22,
        }
    }
    /// Four-letter protocol code of a keychain internet password.
    fn keychain(self) -> &'static str {
        match self {
            Proto::Smb => "smb ",
            Proto::Nfs => "nfs ",
            Proto::WebDav => "htps",
            Proto::Ftp => "ftp ",
            Proto::Sftp => "ssh ",
        }
    }
    fn path_label(self) -> &'static str {
        match self {
            Proto::Smb => "共享文件夹",
            Proto::Nfs => "导出路径",
            Proto::WebDav => "路径",
            _ => "远程文件夹",
        }
    }
}

#[derive(Clone, Debug)]
struct Spec {
    proto: Proto,
    host: String,
    port: u16,
    path: String,
    name: String,
    anonymous: bool,
    use_key: bool,
    key_file: String,
    /// SFTP: `host` is a Host alias from ~/.ssh/config and ssh handles the login.
    ssh_config: bool,
    /// With `ssh_config`: the Host alias ssh is given; `host` shows (and may override) its HostName.
    ssh_alias: String,
    /// WebDAV: http:// instead of https://.
    plain_http: bool,
    user: String,
    password: String,
    remember: bool,
    save_password: bool,
}

impl Default for Spec {
    fn default() -> Self {
        Spec {
            proto: Proto::Smb,
            host: String::new(),
            port: 445,
            path: String::new(),
            name: String::new(),
            anonymous: false,
            use_key: false,
            key_file: default_key(),
            ssh_config: false,
            ssh_alias: String::new(),
            plain_http: false,
            user: std::env::var("USER").unwrap_or_default(),
            password: String::new(),
            remember: true,
            save_password: true,
        }
    }
}

impl Spec {
    /// The address without credentials, e.g. smb://nas.local/home.
    fn url(&self) -> String {
        // A host from ~/.ssh/config is shown by its alias: its HostName may only make sense
        // from a jump host (ProxyJump to localhost:2222 and the like).
        if self.proto == Proto::Sftp && self.ssh_config && !self.ssh_alias.is_empty() {
            let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
            return format!("sftp://{user}{}/{}", self.ssh_alias, self.path.trim().trim_start_matches('/'));
        }
        let port = if self.port != 0 && self.port != self.default_port() { format!(":{}", self.port) } else { String::new() };
        let path = self.path.trim().trim_start_matches('/');
        let user = if !self.anonymous && !self.user.is_empty() { format!("{}@", self.user) } else { String::new() };
        format!("{}://{user}{}{port}/{path}", self.scheme(), self.host.trim())
    }

    /// The URL scheme macOS mounts it with (WebDAV is plain https:// or http://).
    fn scheme(&self) -> &'static str {
        match self.proto {
            Proto::WebDav if self.plain_http => "http",
            Proto::WebDav => "https",
            p => p.key(),
        }
    }

    fn default_port(&self) -> u16 {
        if self.proto == Proto::WebDav && self.plain_http { 80 } else { self.proto.port() }
    }

    fn display_name(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.trim().to_string();
        }
        let last = self.path.trim().trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
        if last.is_empty() { self.host.trim().to_string() } else { format!("{last}（{}）", self.host.trim()) }
    }

    fn saved(&self) -> SavedServer {
        SavedServer {
            proto: self.proto.key().into(),
            host: self.host.trim().into(),
            port: self.port,
            path: self.path.trim().into(),
            user: if self.anonymous { String::new() } else { self.user.trim().into() },
            name: self.name.trim().into(),
            anonymous: self.anonymous,
            key_file: if self.use_key { self.key_file.clone() } else { String::new() },
            ssh_config: self.ssh_config,
            plain_http: self.plain_http,
            ssh_alias: self.ssh_alias.clone(),
        }
    }

    fn from_saved(s: &SavedServer) -> Spec {
        let proto = Proto::from_key(&s.proto);
        Spec {
            proto,
            host: s.host.clone(),
            port: if s.port == 0 { proto.port() } else { s.port },
            path: s.path.clone(),
            name: s.name.clone(),
            anonymous: s.anonymous,
            use_key: !s.key_file.is_empty(),
            key_file: if s.key_file.is_empty() { default_key() } else { s.key_file.clone() },
            ssh_config: s.ssh_config,
            ssh_alias: s.ssh_alias.clone(),
            plain_http: s.plain_http,
            user: s.user.clone(),
            password: String::new(),
            remember: true,
            save_password: true,
        }
    }

    /// Reads smb://user:pass@host:port/path (or ftp://, sftp://, ssh://).
    fn parse(text: &str) -> Option<Spec> {
        let text = text.trim();
        let (scheme, rest) = text.split_once("://").unwrap_or(("smb", text));
        let proto = Proto::from_key(scheme);
        let plain_http = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("dav");
        let default_port = if proto == Proto::WebDav && plain_http { 80 } else { proto.port() };
        let (auth, hostpath) = match rest.rsplit_once('@') {
            Some((a, h)) => (Some(a), h),
            None => (None, rest),
        };
        let (hostport, path) = hostpath.split_once('/').unwrap_or((hostpath, ""));
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if p.parse::<u16>().is_ok() => (h, p.parse().unwrap_or(default_port)),
            _ => (hostport, default_port),
        };
        if host.is_empty() {
            return None;
        }
        let mut s = Spec { proto, host: host.into(), port, path: path.into(), plain_http, anonymous: proto == Proto::Nfs, ..Spec::default() };
        if let Some(a) = auth {
            let (u, p) = a.split_once(':').unwrap_or((a, ""));
            s.user = u.into();
            s.password = p.into();
            s.anonymous = u.eq_ignore_ascii_case("guest") || u.eq_ignore_ascii_case("anonymous");
        }
        Some(s)
    }
}

fn default_key() -> String {
    let ssh = config::home().join(".ssh");
    for k in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        if ssh.join(k).exists() {
            return config::tilde(&ssh.join(k));
        }
    }
    "~/.ssh/id_ed25519".into()
}

/// Where SSHFS is installed, if it is.
fn sshfs_path() -> Option<PathBuf> {
    let home = config::home();
    let user = std::env::var("USER").unwrap_or_default();
    // Apps opened from the Dock get a short PATH, so look where Homebrew, MacPorts and Nix put it.
    let mut dirs: Vec<PathBuf> = vec![
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/opt/local/bin".into(),
        "/usr/bin".into(),
        home.join(".nix-profile/bin"),
        PathBuf::from(format!("/etc/profiles/per-user/{user}/bin")),
        "/run/current-system/sw/bin".into(),
        "/nix/var/nix/profiles/default/bin".into(),
    ];
    if let Ok(p) = std::env::var("PATH") {
        dirs.extend(std::env::split_paths(&p));
    }
    dirs.into_iter().map(|d| d.join("sshfs")).find(|p| p.is_file())
}

/// macFUSE (the kernel part SSHFS runs on) is installed.
fn macfuse_installed() -> bool {
    ["/Library/Filesystems/macfuse.fs", "/Library/Filesystems/osxfuse.fs"].iter().any(|p| std::path::Path::new(p).exists())
}

fn brew_path() -> Option<PathBuf> {
    ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"].iter().map(PathBuf::from).find(|p| p.is_file())
}

/// macFUSE 5's FSKit module: macOS 26 and later can run macFUSE without its kernel
/// extension (which on Apple Silicon needs lowering security in Recovery mode).
const FSKIT_MODULE: &str = "/Library/Filesystems/macfuse.fs/Contents/Resources/macfuse.app/Contents/Extensions/io.macfuse.app.fsmodule.macfuse.appex";

/// Whether to mount through FSKit rather than the kernel extension.
fn use_fskit() -> bool {
    objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion().majorVersion >= 26 && std::path::Path::new(FSKIT_MODULE).exists()
}

/// Everything SFTP needs is in place.
fn sftp_ready() -> bool {
    sshfs_path().is_some() && macfuse_installed()
}

/// What's missing for SFTP, with buttons to fix it. Returns the height used.
fn sshfs_help(page: &NSView, top: f64) -> f64 {
    let fuse = macfuse_installed();
    let sshfs = sshfs_path().is_some();
    let brew = brew_path();
    let mark = |ok: bool| if ok { "✓" } else { "✗" };
    let mut lines = vec![format!("{} macFUSE　　{} SSHFS", mark(fuse), mark(sshfs))];
    if !fuse {
        lines.push("macOS 自己不能装载 SFTP，要先装 macFUSE（底层驱动），再装 SSHFS。".into());
    } else if !sshfs {
        lines.push("macFUSE 只是底层驱动，真正连接 SFTP 的是 SSHFS，需要另外安装。".into());
    }
    let h = note(page, &lines.join("\n"), top, 32.0, W - 64.0);
    let by = top + h + 8.0;
    let mut x = 32.0;
    if !fuse {
        let b = kit::button("下载 macFUSE…", || {
            let _ = Command::new("open").arg("https://macfuse.github.io/").spawn();
        });
        put(page, &b, x, by, 150.0, 28.0);
        x += 158.0;
    }
    if !sshfs {
        match brew {
            Some(brew) => {
                let b = kit::button("用 Homebrew 安装 SSHFS", move || {
                    let cmd = format!("#!/bin/zsh\nclear\necho '正在安装 SSHFS…'\n'{}' install gromgit/fuse/sshfs-mac && echo && echo '装好了，回到 WinExplorer 点“重新检测”。'\n", brew.display());
                    run_in_terminal("install-sshfs", &cmd);
                });
                put(page, &b, x, by, 200.0, 28.0);
                x += 208.0;
            }
            None => {
                let b = kit::button("SSHFS 安装说明…", || {
                    let _ = Command::new("open").arg("https://github.com/macfuse/macfuse/wiki").spawn();
                });
                put(page, &b, x, by, 160.0, 28.0);
                x += 168.0;
            }
        }
    }
    let again = kit::button("重新检测", || kit::defer(render));
    put(page, &again, x, by, 100.0, 28.0);
    h + 8.0 + 28.0
}

/// Runs a shell script in a terminal window (a .command file: no automation permission needed).
fn run_in_terminal(name: &str, script: &str) {
    let file = std::env::temp_dir().join(format!("winexplorer-{name}.command"));
    if std::fs::write(&file, script).is_ok() {
        let _ = Command::new("chmod").arg("+x").arg(&file).status();
        let _ = Command::new("open").arg(&file).spawn();
    }
}

// ---------------------------------------------------------------------------
// The window

#[derive(Default)]
struct Fields {
    host: Option<Retained<NSTextField>>,
    port: Option<Retained<NSTextField>>,
    path: Option<Retained<NSTextField>>,
    name: Option<Retained<NSTextField>>,
    user: Option<Retained<NSTextField>>,
    password: Option<Retained<NSSecureTextField>>,
    key_file: Option<Retained<NSTextField>>,
    remember: Option<Retained<NSButton>>,
    save_password: Option<Retained<NSButton>>,
    plain_http: Option<Retained<NSButton>>,
    address: Option<Retained<NSTextField>>,
}

enum Outcome {
    Working,
    Mounted(PathBuf),
    Failed(String),
    NeedsSshfs,
}

struct Wiz {
    window: Retained<NSWindow>,
    page: Retained<NSView>,
    steps: Retained<NSTextField>,
    hint: Retained<NSTextField>,
    back: Retained<NSButton>,
    next: Retained<NSButton>,
    step: usize,
    spec: Spec,
    f: Fields,
    outcome: Outcome,
}

thread_local! {
    static WIZ: RefCell<Option<Wiz>> = const { RefCell::new(None) };
}

fn with_wiz<R>(f: impl FnOnce(&mut Wiz) -> R) -> Option<R> {
    WIZ.with(|w| w.borrow_mut().as_mut().map(f))
}

pub fn window() -> Option<Retained<NSWindow>> {
    with_wiz(|w| w.window.clone())
}

/// Opens the guide on its first step.
pub fn open() {
    open_at(0, None);
}

/// Opens the guide on `step`, optionally for a given protocol (used by tests too).
pub fn open_at(step: usize, proto: Option<&str>) {
    if let Some(w) = window() {
        w.makeKeyAndOrderFront(None);
        return;
    }
    let m = mtm();
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(m), rect(0.0, 0.0, W, H), style, NSBackingStoreType::Buffered, false) };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(true);
    window.setTitle(&ns("连接网络存储"));
    let content = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, W, H));
    let page = NSView::initWithFrame(NSView::alloc(m), rect(0.0, BAR, W, H - BAR - 28.0));
    content.addSubview(&page);

    // Bottom bar: step names on the left, buttons on the right.
    let line = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, BAR, W, 1.0));
    line.setBoxType(NSBoxType::Separator);
    content.addSubview(&line);
    let steps = kit::secondary_label("", 12.0);
    steps.setFrame(rect(24.0, 32.0, 330.0, 16.0));
    content.addSubview(&steps);
    let hint = kit::secondary_label("", 12.0);
    hint.setFrame(rect(24.0, 12.0, 330.0, 16.0));
    content.addSubview(&hint);
    let cancel = kit::button("取消", close);
    cancel.setKeyEquivalent(&ns("\u{1b}"));
    cancel.setFrame(rect(W - 330.0, 16.0, 90.0, 30.0));
    content.addSubview(&cancel);
    let back = kit::button("上一步", go_back);
    back.setFrame(rect(W - 232.0, 16.0, 96.0, 30.0));
    content.addSubview(&back);
    let next = kit::button("下一步", go_next);
    next.setKeyEquivalent(&ns("\r"));
    next.setFrame(rect(W - 128.0, 16.0, 104.0, 30.0));
    content.addSubview(&next);
    window.setContentView(Some(&content));
    window.center();

    let mut spec = Spec::default();
    if let Some(p) = proto {
        spec.proto = Proto::from_key(p);
        spec.port = spec.proto.port();
        spec.host = "nas.local".into();
        spec.path = if spec.proto == Proto::Smb { "home".into() } else { "/".into() };
        spec.anonymous = spec.proto == Proto::Nfs;
        // "sshconfig": as if the first host of ~/.ssh/config was picked.
        if p == "sshconfig" {
            let want = std::env::var("WX_SSH_HOST").unwrap_or_default();
            if let Some(h) = crate::sshconfig::hosts().into_iter().find(|h| want.is_empty() || h.alias == want) {
                spec.proto = Proto::Sftp;
                spec.host = if h.hostname.is_empty() { h.alias.clone() } else { h.hostname.clone() };
                spec.ssh_alias = h.alias.clone();
                spec.port = h.port;
                spec.user = h.user;
                spec.name = h.alias;
                spec.ssh_config = true;
                spec.path = String::new();
            }
        }
    }
    WIZ.with(|w| {
        *w.borrow_mut() = Some(Wiz { window: window.clone(), page, steps, hint, back, next, step, spec, f: Fields::default(), outcome: Outcome::Working })
    });
    render();
    if g(|g| g.shot.is_some()) {
        window.orderFront(None);
    } else {
        window.makeKeyAndOrderFront(None);
    }
}

fn close() {
    if let Some(w) = window() {
        w.orderOut(None);
    }
    WIZ.with(|w| *w.borrow_mut() = None);
}

// ---------------------------------------------------------------------------
// Layout helpers (the page is laid out from the top)

fn page_h() -> f64 {
    H - BAR - 28.0
}

fn put(page: &NSView, view: &NSView, x: f64, top: f64, w: f64, h: f64) {
    view.setFrame(rect(x, page_h() - top - h, w, h));
    page.addSubview(view);
}

fn title(page: &NSView, text: &str, sub: &str) -> f64 {
    let t = kit::bold_label(text, 20.0);
    put(page, &t, 32.0, 12.0, W - 64.0, 28.0);
    if sub.is_empty() {
        return 56.0;
    }
    let s = kit::wrapping_label(sub, 12.0, true);
    put(page, &s, 32.0, 44.0, W - 64.0, 34.0);
    86.0
}

fn field(page: &NSView, label: &str, value: &str, placeholder: &str, top: f64, width: f64) -> Retained<NSTextField> {
    let l = kit::label(label);
    l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    put(page, &l, 32.0, top + 4.0, 120.0, 18.0);
    let f = NSTextField::initWithFrame(NSTextField::alloc(mtm()), rect(0.0, 0.0, width, 24.0));
    f.setStringValue(&ns(value));
    f.setPlaceholderString(Some(&ns(placeholder)));
    put(page, &f, 164.0, top, width, 24.0);
    f
}

fn note(page: &NSView, text: &str, top: f64, x: f64, w: f64) -> f64 {
    let n = kit::wrapping_label(text, 11.0, true);
    n.setPreferredMaxLayoutWidth(w);
    let h = n.fittingSize().height.max(14.0);
    put(page, &n, x, top, w, h);
    h
}

fn checkbox(title: &str, on: bool) -> Retained<NSButton> {
    let b = unsafe { NSButton::checkboxWithTitle_target_action(&ns(title), None, None, mtm()) };
    b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    b
}

fn radio(title: &str, on: bool, f: impl Fn() + 'static) -> Retained<NSButton> {
    let b = unsafe { NSButton::radioButtonWithTitle_target_action(&ns(title), None, None, mtm()) };
    b.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    kit::on_action(&b, f);
    b
}

/// A selectable card for one protocol.
fn proto_card(p: Proto, selected: bool, w: f64, h: f64) -> Retained<NSView> {
    let m = mtm();
    let card = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, 0.0, w, h));
    card.setBoxType(NSBoxType::Custom);
    card.setCornerRadius(12.0);
    card.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    card.setContentViewMargins(objc2_foundation::NSSize::new(0.0, 0.0));
    if selected {
        card.setBorderWidth(2.0);
        card.setBorderColor(&NSColor::controlAccentColor());
        card.setFillColor(&NSColor::controlAccentColor().colorWithAlphaComponent(0.10));
    } else {
        card.setBorderWidth(1.0);
        card.setBorderColor(&NSColor::separatorColor());
        card.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.04));
    }
    if let Some(cv) = card.contentView() {
        let t = crate::settings::tile(p.symbol(), p.color(), 30.0);
        t.setFrame(rect(12.0, h - 42.0, 30.0, 30.0));
        cv.addSubview(&t);
        let name = kit::bold_label(p.title(), 16.0);
        name.setFrame(rect(50.0, h - 37.0, w - 60.0, 22.0));
        cv.addSubview(&name);
        let d = kit::wrapping_label(p.subtitle(), 11.0, true);
        d.setFrame(rect(12.0, 6.0, w - 24.0, h - 54.0));
        cv.addSubview(&d);
        let hit = kit::button("", move || choose_proto(p));
        hit.setBordered(false);
        hit.setTransparent(true);
        hit.setFrame(rect(0.0, 0.0, w, h));
        cv.addSubview(&hit);
    }
    unsafe { Retained::cast_unchecked(card) }
}

fn choose_proto(p: Proto) {
    with_wiz(|w| {
        if w.spec.proto != p {
            w.spec.proto = p;
            w.spec.plain_http = false;
            w.spec.port = p.port();
            w.spec.anonymous = p == Proto::Nfs;
            if p != Proto::Sftp {
                w.spec.ssh_config = false;
            }
        }
    });
    kit::defer(render);
}

// ---------------------------------------------------------------------------
// The steps

const STEP_NAMES: [&str; 4] = ["类型", "服务器", "登录", "连接"];

fn render() {
    let Some((page, step, spec)) = with_wiz(|w| (w.page.clone(), w.step, w.spec.clone())) else { return };
    for v in page.subviews().iter() {
        v.removeFromSuperview();
    }
    let mut f = Fields::default();
    match step {
        0 => {
            title(&page, "要连接哪种网络存储？", "");
            let cw = (W - 64.0 - 24.0) / 3.0;
            for (i, p) in Proto::ALL.iter().enumerate() {
                let c = proto_card(*p, spec.proto == *p, cw, 100.0);
                put(&page, &c, 32.0 + (i % 3) as f64 * (cw + 12.0), 52.0 + (i / 3) as f64 * 110.0, cw, 100.0);
            }
            let mut top = 276.0;
            if spec.proto == Proto::Sftp && !sftp_ready() {
                top += sshfs_help(&page, top) + 12.0;
            }
            if spec.proto == Proto::Sftp {
                let hosts = crate::sshconfig::hosts();
                if !hosts.is_empty() {
                    let l = kit::label(&format!("从 ~/.ssh/config 导入（{} 台主机）：", hosts.len()));
                    put(&page, &l, 32.0, top + 4.0, 260.0, 18.0);
                    let pop = ssh_hosts_popup(hosts, 2);
                    put(&page, &pop, 296.0, top, W - 296.0 - 32.0, 26.0);
                    top += 40.0;
                }
            }
            // Paste an address instead.
            let l = kit::label("或者粘贴地址：");
            put(&page, &l, 32.0, top + 4.0, 110.0, 18.0);
            let addr = NSTextField::initWithFrame(NSTextField::alloc(mtm()), rect(0.0, 0.0, 380.0, 24.0));
            addr.setPlaceholderString(Some(&ns("smb://nas.local/共享、nfs://…、https://…（WebDAV）、sftp://user@host")));
            put(&page, &addr, 146.0, top, W - 146.0 - 32.0, 24.0);
            f.address = Some(addr);
            top += 40.0;
            // Remembered connections.
            let saved = g(|g| g.state.servers.clone());
            // As many remembered connections as fit above the buttons.
            let room = ((page_h() - top - 24.0 - 8.0) / 30.0).floor().max(0.0) as usize;
            if !saved.is_empty() && room > 0 {
                let h = kit::bold_label("记住的连接", 13.0);
                put(&page, &h, 32.0, top, 200.0, 18.0);
                top += 24.0;
                for (i, s) in saved.iter().take(room.min(3)).enumerate() {
                    let sp = Spec::from_saved(s);
                    let text = format!("{}   {}", sp.display_name(), sp.url());
                    let l = kit::label(&text);
                    put(&page, &l, 44.0, top + 4.0, W - 44.0 - 200.0, 18.0);
                    let s2 = s.clone();
                    let go = kit::button("连接", move || reconnect(&s2));
                    put(&page, &go, W - 32.0 - 160.0, top, 76.0, 26.0);
                    let rm = kit::button("忘记", move || forget(i));
                    put(&page, &rm, W - 32.0 - 78.0, top, 76.0, 26.0);
                    top += 30.0;
                }
            }
        }
        1 => {
            let p = spec.proto;
            title(&page, &format!("{} 服务器在哪里？", p.title()), "填写服务器的地址；不知道的话可以问一下管理员，或者看看 NAS 的管理页面。");
            // SFTP: pick a host from ~/.ssh/config instead of typing it.
            let mut dy = 0.0;
            if p == Proto::Sftp {
                let hosts = crate::sshconfig::hosts();
                let l = kit::label("从 SSH 配置导入");
                l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                put(&page, &l, 32.0, 104.0, 120.0, 18.0);
                if hosts.is_empty() {
                    note(&page, &format!("{} 里没有找到主机。", config::tilde(&crate::sshconfig::config_path())), 106.0, 164.0, 400.0);
                } else {
                    let pop = ssh_hosts_popup(hosts, 1);
                    put(&page, &pop, 164.0, 100.0, 360.0, 26.0);
                }
                dy = 48.0;
                if spec.ssh_config && !spec.ssh_alias.is_empty() {
                    let via = crate::sshconfig::hosts().into_iter().find(|h| h.alias == spec.ssh_alias).map(|h| h.via).unwrap_or_default();
                    let text = if via.is_empty() {
                        format!("来自 ~/.ssh/config 的“{}”：密钥等设置照常生效。", spec.ssh_alias)
                    } else {
                        format!(
                            "来自 ~/.ssh/config 的“{}”：先连到跳板机 {via}，再由它转发过去，所以下面的地址和端口是跳板机那边看到的（比如 localhost）。不用改，密钥和转发设置都会照常生效。",
                            spec.ssh_alias
                        )
                    };
                    let h = note(
                        &page,
                        &text,
                        132.0,
                        164.0,
                        400.0,
                    );
                    dy += h + 8.0;
                }
            }
            f.host = Some(field(&page, "服务器地址", &spec.host, "192.168.1.10 或 nas.local", 100.0 + dy, 300.0));
            f.port = Some(field(&page, "端口", &spec.port.to_string(), &p.port().to_string(), 136.0 + dy, 80.0));
            let ph = match p {
                Proto::Nfs => "例如 /volume1/share（群晖）、/mnt/data",
                Proto::WebDav => "例如 /dav、/remote.php/dav/files/用户名（Nextcloud）",
                Proto::Smb => "例如 home、public（留空会让系统列出可选的共享）",
                Proto::Ftp => "例如 /pub（留空 = 根目录）",
                Proto::Sftp => "例如 /var/www（留空 = 登录用户的主目录）",
            };
            f.path = Some(field(&page, p.path_label(), &spec.path, ph, 172.0 + dy, 360.0));
            f.name = Some(field(&page, "显示名称", &spec.name, "可选，例如 家里的 NAS", 208.0 + dy, 300.0));
            let extra = match p {
                Proto::Nfs => "NFS 不用密码，按 IP 授权：要在 NAS 的 NFS 权限里允许这台 Mac 的 IP；群晖还要勾选“允许来自非特权端口的连接”。",
                Proto::WebDav => "群晖默认端口 5005（http）/ 5006（https），坚果云是 https://dav.jianguoyun.com/dav/。",
                _ => "",
            };
            let mut top = 244.0 + dy;
            if p == Proto::WebDav {
                let http = checkbox("不加密（http://，只在家里的局域网里用）", spec.plain_http);
                put(&page, &http, 160.0, top - 2.0, 420.0, 20.0);
                kit::on_action(&http, || {
                    read_fields();
                    with_wiz(|w| {
                        let old = w.spec.default_port();
                        w.spec.plain_http = w.f.plain_http.as_ref().map(|b| b.state() == NSControlStateValueOn).unwrap_or(false);
                        if w.spec.port == old {
                            w.spec.port = w.spec.default_port();
                        }
                    });
                    kit::defer(render);
                });
                f.plain_http = Some(http);
                top += 28.0;
            }
            let h = note(&page, &format!("默认端口：{}。一般不用改。{extra}", spec.default_port()), top, 164.0, 420.0);
            let _ = h;
        }
        2 => {
            let p = spec.proto;
            title(&page, "怎么登录？", &format!("将连接到 {}", spec.url()));
            let anon_label = match p {
                Proto::Smb => "以客人身份连接（不需要密码）",
                Proto::Ftp => "匿名登录",
                Proto::WebDav => "不需要登录",
                Proto::Nfs | Proto::Sftp => "",
            };
            let mut top = 96.0;
            if p == Proto::Nfs {
                top += note(&page, "NFS 不用用户名和密码：服务器按这台 Mac 的 IP 地址决定能不能访问。连不上的话，到 NAS 的 NFS 权限设置里加上这台 Mac 的 IP。", top, 48.0, W - 96.0);
                top += 16.0;
            }
            if !anon_label.is_empty() {
                let r1 = radio(anon_label, spec.anonymous, || set_auth(true, false));
                put(&page, &r1, 48.0, top, 400.0, 20.0);
                top += 26.0;
            }
            if p == Proto::Sftp {
                let r0 = radio("按 ~/.ssh/config 登录（密钥、ssh-agent）", spec.ssh_config, set_ssh_config);
                put(&page, &r0, 48.0, top, 440.0, 20.0);
                top += 26.0;
            }
            if p != Proto::Nfs {
                let r2 = radio("用户名和密码", !spec.anonymous && !spec.use_key && !spec.ssh_config, || set_auth(false, false));
                put(&page, &r2, 48.0, top, 400.0, 20.0);
                top += 26.0;
            }
            if p == Proto::Sftp {
                let r3 = radio("SSH 密钥文件", spec.use_key && !spec.ssh_config, || set_auth(false, true));
                put(&page, &r3, 48.0, top, 400.0, 20.0);
                top += 26.0;
            }
            top += 12.0;
            if spec.ssh_config {
                f.user = Some(field(&page, "用户名", &spec.user, "留空 = 按 SSH 配置", top, 260.0));
                top += 36.0;
                top += note(&page, "登录方式、密钥、跳板机都交给 ssh 按 ~/.ssh/config 处理；需要密码短语的密钥请先用 ssh-add 加到 ssh-agent。", top - 4.0, 164.0, 400.0);
                top += 6.0;
            } else if !spec.anonymous {
                f.user = Some(field(&page, "用户名", &spec.user, "", top, 260.0));
                top += 36.0;
                if spec.use_key {
                    let kf = field(&page, "密钥文件", &spec.key_file, "~/.ssh/id_ed25519", top, 260.0);
                    let pick = kit::button("选择…", || {
                        let panel = objc2_app_kit::NSOpenPanel::openPanel(mtm());
                        panel.setShowsHiddenFiles(true);
                        panel.setDirectoryURL(Some(&objc2_foundation::NSURL::fileURLWithPath(&ns(&config::home().join(".ssh").to_string_lossy()))));
                        if panel.runModal() == 1 {
                            if let Some(p) = panel.URL().and_then(|u| u.path()) {
                                with_wiz(|w| {
                                    if let Some(k) = &w.f.key_file {
                                        k.setStringValue(&ns(&config::tilde(&PathBuf::from(p.to_string()))));
                                    }
                                });
                            }
                        }
                    });
                    put(&page, &pick, 432.0, top - 2.0, 90.0, 28.0);
                    f.key_file = Some(kf);
                    top += 36.0;
                } else {
                    let l = kit::label("密码");
                    l.setAlignment(objc2_app_kit::NSTextAlignment::Right);
                    put(&page, &l, 32.0, top + 4.0, 120.0, 18.0);
                    let pw = NSSecureTextField::initWithFrame(NSSecureTextField::alloc(mtm()), rect(0.0, 0.0, 260.0, 24.0));
                    pw.setStringValue(&ns(&spec.password));
                    put(&page, &pw, 164.0, top, 260.0, 24.0);
                    f.password = Some(pw);
                    top += 36.0;
                }
            }
            top += 8.0;
            let rem = checkbox("记住这个连接（下次在“连接网络存储”里一键连接）", spec.remember);
            put(&page, &rem, 160.0, top, 440.0, 20.0);
            f.remember = Some(rem);
            top += 26.0;
            if !spec.anonymous && !spec.use_key && !spec.ssh_config {
                let sp = checkbox("把密码保存在钥匙串中", spec.save_password);
                put(&page, &sp, 160.0, top, 440.0, 20.0);
                f.save_password = Some(sp);
            }
        }
        _ => {
            let outcome = with_wiz(|w| match &w.outcome {
                Outcome::Working => 0,
                Outcome::Mounted(_) => 1,
                Outcome::Failed(_) => 2,
                Outcome::NeedsSshfs => 3,
            })
            .unwrap_or(0);
            let detail = with_wiz(|w| match &w.outcome {
                Outcome::Mounted(p) => p.to_string_lossy().to_string(),
                Outcome::Failed(e) => e.clone(),
                _ => String::new(),
            })
            .unwrap_or_default();
            match outcome {
                0 => {
                    title(&page, "正在连接…", &format!("{}\n系统可能会弹出窗口询问密码或是否信任这台服务器。", spec.url()));
                    let spin = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(mtm()), rect(0.0, 0.0, 32.0, 32.0));
                    spin.setStyle(NSProgressIndicatorStyle::Spinning);
                    unsafe { spin.startAnimation(None) };
                    put(&page, &spin, W / 2.0 - 16.0, 150.0, 32.0, 32.0);
                }
                1 => {
                    title(&page, "已连接 ✓", &format!("“{}”已经装载在 {detail}，左边栏“网络”里也能找到。", spec.display_name()));
                    let open = kit::button("打开", move || {
                        open_mounted();
                    });
                    put(&page, &open, 32.0, 110.0, 120.0, 30.0);
                }
                2 => {
                    title(&page, "没能连接", "检查一下地址、端口、用户名和密码，然后点“上一步”修改。");
                    let e = kit::wrapping_label(&detail, 12.0, false);
                    e.setTextColor(Some(&NSColor::systemRedColor()));
                    e.setSelectable(true);
                    put(&page, &e, 32.0, 96.0, W - 64.0, 100.0);
                }
                _ => {
                    title(&page, "SFTP 还差一点准备", "按下面的提示装好、打开后点“重新检测”，再点“上一步”重新连接；也可以先在终端里用 sftp 连接。");
                    let used = sshfs_help(&page, 96.0);
                    if sftp_ready() {
                        note(&page, "✓ 都准备好了，可以点“上一步”重新连接了。", 96.0 + used + 12.0, 32.0, W - 64.0);
                    }
                    let b2 = kit::button("在终端中用 sftp 连接", move || {
                        let s = with_wiz(|w| w.spec.clone());
                        if let Some(s) = s {
                            sftp_in_terminal(&s);
                        }
                    });
                    put(&page, &b2, 32.0, 96.0 + used + 40.0, 200.0, 30.0);
                }
            }
        }
    }
    with_wiz(|w| {
        w.f = f;
        let names: Vec<String> = STEP_NAMES
            .iter()
            .enumerate()
            .map(|(i, n)| if i == w.step { format!("● {n}") } else { format!("{} {n}", i + 1) })
            .collect();
        w.steps.setStringValue(&ns(&names.join("   ")));
        w.hint.setStringValue(&ns(""));
        w.back.setEnabled(w.step > 0 && !matches!(w.outcome, Outcome::Working if w.step == 3));
        let (title, enabled) = match w.step {
            0 | 1 => ("下一步", true),
            2 => ("连接", true),
            _ => match w.outcome {
                Outcome::Working => ("完成", false),
                _ => ("完成", true),
            },
        };
        w.next.setTitle(&ns(title));
        w.next.setEnabled(enabled);
    });
}

fn set_auth(anonymous: bool, use_key: bool) {
    read_fields();
    with_wiz(|w| {
        w.spec.anonymous = anonymous;
        w.spec.use_key = use_key;
        w.spec.ssh_config = false;
    });
    kit::defer(render);
}

fn set_ssh_config() {
    read_fields();
    with_wiz(|w| {
        w.spec.anonymous = false;
        w.spec.use_key = false;
        w.spec.ssh_config = true;
    });
    kit::defer(render);
}

/// A pop-up of the hosts in ~/.ssh/config; choosing one fills the guide and goes to `then_step`.
fn ssh_hosts_popup(hosts: Vec<crate::sshconfig::SshHost>, then_step: usize) -> Retained<objc2_app_kit::NSPopUpButton> {
    let p = objc2_app_kit::NSPopUpButton::initWithFrame_pullsDown(objc2_app_kit::NSPopUpButton::alloc(mtm()), rect(0.0, 0.0, 300.0, 26.0), false);
    p.addItemWithTitle(&ns("选择主机…"));
    for h in &hosts {
        p.addItemWithTitle(&ns(&format!("{}    {}", h.alias, h.describe())));
    }
    let pp = p.clone();
    kit::on_action(&p, move || {
        let i = pp.indexOfSelectedItem();
        if i < 1 {
            return;
        }
        let Some(h) = hosts.get(i as usize - 1).cloned() else { return };
        read_fields();
        with_wiz(|w| {
            let s = &mut w.spec;
            s.proto = Proto::Sftp;
            // Show the real address; ssh still gets the alias so IdentityFile, ProxyJump etc. apply.
            s.host = if h.hostname.is_empty() { h.alias.clone() } else { h.hostname.clone() };
            s.port = if h.port == 0 { 22 } else { h.port };
            s.user = h.user.clone();
            if s.name.trim().is_empty() || s.name == s.ssh_alias {
                s.name = h.alias.clone();
            }
            s.ssh_alias = h.alias.clone();
            s.ssh_config = true;
            s.anonymous = false;
            s.use_key = false;
            w.step = then_step;
        });
        kit::defer(render);
    });
    p
}

/// Copies what's typed on the current step into the spec.
fn read_fields() {
    with_wiz(|w| {
        let text = |f: &Option<Retained<NSTextField>>| f.as_ref().map(|f| f.stringValue().to_string());
        if let Some(v) = text(&w.f.host) {
            // People often paste a whole address here.
            let v = v.trim().to_string();
            match v.split_once("://") {
                Some(_) => {
                    if let Some(p) = Spec::parse(&v) {
                        w.spec.host = p.host;
                        w.spec.port = p.port;
                        if !p.path.is_empty() {
                            w.spec.path = p.path;
                        }
                    }
                }
                None => w.spec.host = v,
            }
        }
        if let Some(v) = text(&w.f.port) {
            w.spec.port = v.trim().parse().unwrap_or(w.spec.proto.port());
        }
        if let Some(v) = text(&w.f.path) {
            w.spec.path = v.trim().to_string();
        }
        if let Some(v) = text(&w.f.name) {
            w.spec.name = v;
        }
        if let Some(v) = text(&w.f.user) {
            w.spec.user = v.trim().to_string();
        }
        if let Some(p) = &w.f.password {
            w.spec.password = p.stringValue().to_string();
        }
        if let Some(v) = text(&w.f.key_file) {
            w.spec.key_file = v.trim().to_string();
        }
        if let Some(b) = &w.f.remember {
            w.spec.remember = b.state() == NSControlStateValueOn;
        }
        if let Some(b) = &w.f.plain_http {
            w.spec.plain_http = b.state() == NSControlStateValueOn;
        }
        if let Some(b) = &w.f.save_password {
            w.spec.save_password = b.state() == NSControlStateValueOn;
        }
    });
}

fn hint(text: &str) {
    with_wiz(|w| {
        w.hint.setStringValue(&ns(text));
        w.hint.setTextColor(Some(&NSColor::systemRedColor()));
    });
    objc2_app_kit::NSBeep();
}

fn go_back() {
    read_fields();
    with_wiz(|w| {
        if w.step > 0 {
            w.step = if w.step == 3 { 2 } else { w.step - 1 };
        }
    });
    kit::defer(render);
}

fn go_next() {
    read_fields();
    let Some((step, spec, typed)) = with_wiz(|w| (w.step, w.spec.clone(), w.f.address.as_ref().map(|a| a.stringValue().to_string()).unwrap_or_default())) else { return };
    match step {
        0 => {
            if !typed.trim().is_empty() {
                match Spec::parse(&typed) {
                    Some(s) => {
                        with_wiz(|w| w.spec = s);
                    }
                    None => return hint("这个地址看不懂，请检查一下"),
                }
            }
            with_wiz(|w| w.step = 1);
        }
        1 => {
            if spec.host.trim().is_empty() {
                return hint("请填写服务器地址");
            }
            with_wiz(|w| w.step = 2);
        }
        2 => {
            if !spec.anonymous && !spec.ssh_config && spec.user.is_empty() {
                return hint("请填写用户名");
            }
            start_connect();
            return;
        }
        _ => {
            close();
            return;
        }
    }
    kit::defer(render);
}

fn reconnect(s: &SavedServer) {
    let mut spec = Spec::from_saved(s);
    if !spec.anonymous && !spec.use_key && !spec.ssh_config {
        spec.password = keychain_get(&spec).unwrap_or_default();
    }
    let ask = !spec.anonymous && !spec.use_key && !spec.ssh_config && spec.password.is_empty();
    with_wiz(|w| {
        w.spec = spec;
        w.step = 2;
    });
    if ask {
        kit::defer(render);
    } else {
        start_connect();
    }
}

fn forget(i: usize) {
    g(|g| {
        if i < g.state.servers.len() {
            g.state.servers.remove(i);
            g.state.save();
        }
    });
    kit::defer(render);
}

fn start_connect() {
    let Some(spec) = with_wiz(|w| {
        w.step = 3;
        w.outcome = Outcome::Working;
        w.spec.clone()
    }) else {
        return;
    };
    render();
    if spec.remember {
        g(|g| {
            let s = spec.saved();
            g.state.servers.retain(|x| !(x.proto == s.proto && x.host == s.host && x.path == s.path && x.user == s.user));
            g.state.servers.insert(0, s);
            g.state.servers.truncate(10);
            if g.shot.is_none() {
                g.state.save();
            }
        });
    }
    std::thread::spawn(move || {
        if spec.remember && spec.save_password && !spec.anonymous && !spec.use_key && !spec.ssh_config && !spec.password.is_empty() {
            keychain_set(&spec);
        }
        let result = mount(&spec);
        dispatch2::DispatchQueue::main().exec_async(move || {
            let outcome = match result {
                Ok(p) => Outcome::Mounted(p),
                Err(e) if e == "NEEDS_SSHFS" => Outcome::NeedsSshfs,
                Err(e) => Outcome::Failed(e),
            };
            let ok = matches!(outcome, Outcome::Mounted(_));
            with_wiz(|w| w.outcome = outcome);
            render();
            if ok {
                actions::toast("已连接网络存储");
                open_mounted();
            }
        });
    });
}

/// Shows the mounted share in the window the person was using.
fn open_mounted() {
    let Some(path) = with_wiz(|w| match &w.outcome {
        Outcome::Mounted(p) => Some(p.clone()),
        _ => None,
    })
    .flatten() else {
        return;
    };
    match crate::browser::key_browser() {
        Some(b) => crate::browser::go(&b, crate::browser::Loc::Dir(path)),
        None => {
            crate::browser::open_window(crate::browser::Loc::Dir(path), None);
        }
    }
}

// ---------------------------------------------------------------------------
// Mounting (runs on a background thread)

fn applescript_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn mount(spec: &Spec) -> Result<PathBuf, String> {
    match spec.proto {
        Proto::Smb | Proto::Nfs | Proto::WebDav | Proto::Ftp => {
            let port = if spec.port != spec.default_port() { format!(":{}", spec.port) } else { String::new() };
            let path = spec.path.trim().trim_start_matches('/');
            let url = format!("{}://{}{port}/{path}", spec.scheme(), spec.host.trim());
            let mut script = format!("POSIX path of (mount volume {}", applescript_string(&url));
            if spec.proto == Proto::Nfs {
                // NFS has no login: the server trusts this Mac's address.
            } else if spec.anonymous {
                if spec.proto == Proto::Smb {
                    script.push_str(" as user name \"guest\" with password \"\"");
                }
            } else {
                script.push_str(&format!(" as user name {}", applescript_string(&spec.user)));
                if !spec.password.is_empty() {
                    script.push_str(&format!(" with password {}", applescript_string(&spec.password)));
                }
            }
            script.push(')');
            let out = Command::new("osascript").arg("-e").arg(&script).output().map_err(|e| e.to_string())?;
            if out.status.success() {
                let p = String::from_utf8_lossy(&out.stdout).trim().trim_end_matches('/').to_string();
                return Ok(PathBuf::from(if p.is_empty() { "/Volumes".into() } else { p }));
            }
            Err(explain(&String::from_utf8_lossy(&out.stderr)))
        }
        Proto::Sftp => {
            let Some(sshfs) = sshfs_path() else { return Err("NEEDS_SSHFS".into()) };
            let fskit = use_fskit();
            let name: String = spec.display_name().chars().map(|c| if c == '/' || c == ':' { '-' } else { c }).collect();
            // FSKit volumes live in /Volumes (macOS makes the folder); the kernel extension can use any empty folder.
            let point = if fskit { PathBuf::from("/Volumes").join(&name) } else { config::home().join("Network").join(&name) };
            if !fskit {
                std::fs::create_dir_all(&point).map_err(|e| format!("无法创建装载位置 {}：{e}", point.display()))?;
            }
            let user = if spec.user.is_empty() { String::new() } else { format!("{}@", spec.user) };
            let (target, hostname) = ssh_target(spec);
            let remote = format!("{user}{target}:{}", spec.path.trim());
            let mut opts = format!("volname={name},reconnect,defer_permissions,noappledouble,StrictHostKeyChecking=accept-new");
            if fskit {
                opts.push_str(",backend=fskit");
            }
            if let Some(h) = &hostname {
                opts.push_str(&format!(",HostName={h}"));
            }
            if spec.ssh_config {
                // ssh reads ~/.ssh/config for the alias; never wait for a password prompt.
                opts.push_str(",BatchMode=yes");
            } else if spec.use_key {
                opts.push_str(&format!(",IdentityFile={}", config::expand_tilde(&spec.key_file).display()));
            } else {
                opts.push_str(",password_stdin");
            }
            let mut child = Command::new(sshfs)
                .arg(&remote)
                .arg(&point)
                .args(["-p", &spec.port.to_string(), "-o", &opts])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            if let Some(mut stdin) = child.stdin.take() {
                if !spec.use_key && !spec.ssh_config {
                    let _ = writeln!(stdin, "{}", spec.password);
                }
            }
            // When the FSKit module is off, sshfs waits forever: give up after a while.
            let started = std::time::Instant::now();
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if started.elapsed().as_secs() < 45 => std::thread::sleep(std::time::Duration::from_millis(200)),
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(if fskit {
                            "等了 45 秒还没装载好。请确认“系统设置 › 通用 › 登录项与扩展 › 文件系统扩展”里 macFUSE 是打开的。".into()
                        } else {
                            "等了 45 秒还没装载好，请检查服务器地址和网络。".into()
                        });
                    }
                }
            }
            let out = child.wait_with_output().map_err(|e| e.to_string())?;
            if out.status.success() {
                Ok(point)
            } else {
                if !fskit {
                    let _ = std::fs::remove_dir(&point);
                }
                let mut err = String::from_utf8_lossy(&out.stderr).to_string();
                // sshfs only says "remote host has disconnected"; ask ssh itself what went wrong.
                if err.to_lowercase().contains("disconnected") || err.to_lowercase().contains("connection reset") {
                    let why = ssh_probe(spec);
                    if !why.is_empty() {
                        err = format!("{why}\n{err}");
                    }
                }
                Err(explain(&err))
            }
        }
    }
}

/// Turns an error from osascript or sshfs into a sentence.
/// Tries the same ssh connection sshfs makes and returns what ssh says when it fails.
fn ssh_probe(spec: &Spec) -> String {
    let (target, hostname) = ssh_target(spec);
    let mut c = Command::new("/usr/bin/ssh");
    c.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "StrictHostKeyChecking=accept-new", "-p", &spec.port.to_string()]);
    if let Some(h) = hostname {
        c.args(["-o", &format!("HostName={h}")]);
    }
    if spec.use_key && !spec.ssh_config {
        c.args(["-i", &config::expand_tilde(&spec.key_file).to_string_lossy()]);
    }
    let dest = if spec.user.is_empty() { target } else { format!("{}@{target}", spec.user) };
    c.args([dest.as_str(), "exit"]).stdin(Stdio::null());
    match c.output() {
        Ok(o) if !o.status.success() => {
            let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
            // With password login the probe can't type the password; reaching that point means the server is fine.
            let password_login = !spec.ssh_config && !spec.use_key;
            if password_login && e.contains("Permission denied") { String::new() } else { e }
        }
        _ => String::new(),
    }
}

fn explain(err: &str) -> String {
    let e = err.trim();
    let low = e.to_lowercase();
    let ssh_hint = if low.contains("could not resolve hostname") {
        Some("找不到这台服务器：这个域名现在解析不到（DNS 查不到）。检查地址；如果是学校或公司内网的机器，可能要先连 VPN，或者那台机器的动态域名已经失效。")
    } else if low.contains("operation timed out") || low.contains("connection timed out") {
        Some("连不上服务器（超时）：服务器可能没开机、端口不对，或者需要先连 VPN。")
    } else if low.contains("host key verification failed") || low.contains("remote host identification has changed") {
        Some("服务器的身份和上次记下的不一样（~/.ssh/known_hosts）。确认服务器没问题后，在终端运行 ssh-keygen -R 加服务器地址，再重试。")
    } else if low.contains("permission denied (publickey") || low.contains("too many authentication failures") {
        Some("服务器没有接受你的密钥：检查用户名和密钥；如果密钥有密码短语，先在终端运行 ssh-add 把它加到 ssh-agent。")
    } else if low.contains("connection closed") || low.contains("kex_exchange_identification") {
        Some("服务器主动断开了连接：可能端口不是 SSH 服务，或者服务器限制了来源 IP。")
    } else {
        None
    };
    if let Some(h) = ssh_hint {
        let detail: String = e.lines().next().unwrap_or("").chars().take(200).collect();
        return format!("{h}\n（{detail}）");
    }
    let hint = if e.contains("-128") {
        "已取消。"
    } else if e.contains("-5014") || e.contains("-36") || e.to_lowercase().contains("connection refused") {
        "连不上服务器：地址或端口不对，或者服务器没开这个服务。"
    } else if e.contains("-5045") || e.contains("-5023") || e.contains("-1405") || e.to_lowercase().contains("permission denied") {
        "用户名或密码不对，或者没有访问这个文件夹的权限。"
    } else if e.contains("-43") || e.to_lowercase().contains("no such file") {
        "找不到这个共享文件夹或路径。"
    } else if e.to_lowercase().contains("could not resolve") || e.to_lowercase().contains("nodename") {
        "找不到这台服务器，检查一下地址。"
    } else {
        ""
    };
    let detail: String = e.chars().take(300).collect();
    if hint.is_empty() { detail } else { format!("{hint}\n（{detail}）") }
}

fn keychain_code(spec: &Spec) -> &'static str {
    if spec.proto == Proto::WebDav && spec.plain_http { "http" } else { spec.proto.keychain() }
}

fn keychain_set(spec: &Spec) {
    let _ = Command::new("security")
        .args(["add-internet-password", "-U", "-a", &spec.user, "-s", spec.host.trim(), "-r", keychain_code(spec)])
        .args(["-P", &spec.port.to_string(), "-l", &format!("{} ({})", spec.host.trim(), spec.proto.title()), "-w", &spec.password])
        .output();
}

fn keychain_get(spec: &Spec) -> Option<String> {
    let out = Command::new("security")
        .args(["find-internet-password", "-a", &spec.user, "-s", spec.host.trim(), "-r", keychain_code(spec), "-w"])
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
}

/// Opens an sftp session in a terminal (a .command file, so no automation permission is needed).
/// What ssh connects to: the ~/.ssh/config alias when there is one (so its settings apply),
/// plus a HostName override when the address was changed in the guide.
fn ssh_target(spec: &Spec) -> (String, Option<String>) {
    let host = spec.host.trim().to_string();
    if spec.ssh_config && !spec.ssh_alias.is_empty() {
        let over = (!host.is_empty() && host != spec.ssh_alias).then_some(host);
        (spec.ssh_alias.clone(), over)
    } else {
        (host, None)
    }
}

fn sftp_in_terminal(spec: &Spec) {
    let (target, hostname) = ssh_target(spec);
    let cmd = format!(
        "#!/bin/zsh\nclear\nsftp -P {} {}{}{}{}\n",
        spec.port,
        if spec.use_key && !spec.ssh_config { format!("-i '{}' ", config::expand_tilde(&spec.key_file).display()) } else { String::new() },
        hostname.map(|h| format!("-o 'HostName={}' ", h.replace('\'', ""))).unwrap_or_default(),
        if spec.user.is_empty() { String::new() } else { format!("'{}'@", spec.user.replace('\'', "")) },
        target.replace('\'', "")
    );
    let file = std::env::temp_dir().join(format!("winexplorer-sftp-{}.command", spec.host.trim().replace(['/', ':'], "-")));
    if std::fs::write(&file, cmd).is_ok() {
        let _ = Command::new("chmod").arg("+x").arg(&file).status();
        let _ = Command::new("open").arg(&file).spawn();
    }
}

#[allow(dead_code)]
fn _font(_: NSFont) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        let s = Spec::parse("smb://alice:pw@nas.local/home").unwrap();
        assert_eq!((s.proto, s.host.as_str(), s.port, s.path.as_str(), s.user.as_str(), s.password.as_str()), (Proto::Smb, "nas.local", 445, "home", "alice", "pw"));
        let s = Spec::parse("sftp://bob@1.2.3.4:2222/var/www").unwrap();
        assert_eq!((s.proto, s.port, s.path.as_str()), (Proto::Sftp, 2222, "var/www"));
        assert_eq!(s.url(), "sftp://bob@1.2.3.4:2222/var/www");
        let s = Spec::parse("ftp://anonymous@ftp.example.com").unwrap();
        assert!(s.anonymous);
        assert_eq!(s.url(), "ftp://ftp.example.com/");
        assert!(Spec::parse("smb://").is_none());
        let mut s = Spec { proto: Proto::Sftp, ssh_config: true, ssh_alias: "server17".into(), host: "sprl-server17.dynip.ntu.edu.sg".into(), ..Spec::default() };
        assert_eq!(ssh_target(&s), ("server17".to_string(), Some("sprl-server17.dynip.ntu.edu.sg".to_string())));
        s.host = "server17".into();
        assert_eq!(ssh_target(&s), ("server17".to_string(), None));
        let e = explain("ssh: Could not resolve hostname sprl-server17.dynip.ntu.edu.sg: nodename nor servname provided, or not known\nremote host has disconnected");
        assert!(e.starts_with("找不到这台服务器"), "{e}");
        let probe = ssh_probe(&Spec { proto: Proto::Sftp, host: "no-such-host.invalid".into(), port: 22, user: "x".into(), ssh_config: true, ..Spec::default() });
        assert!(probe.contains("Could not resolve"), "{probe}");
        let s = Spec::parse("nfs://nas.local/volume1/share").unwrap();
        assert!(s.proto == Proto::Nfs && s.anonymous && s.port == 2049);
        assert_eq!(s.url(), "nfs://nas.local/volume1/share");
        let s = Spec::parse("http://me@nas.local:5005/dav").unwrap();
        assert!(s.proto == Proto::WebDav && s.plain_http);
        assert_eq!(s.url(), "http://me@nas.local:5005/dav");
        let s = Spec::parse("https://dav.jianguoyun.com/dav/").unwrap();
        assert_eq!((s.port, s.scheme(), s.path.as_str()), (443, "https", "dav/"));
    }
}
