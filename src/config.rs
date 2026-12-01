//! User configuration (TOML) and small persistent state.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Bookmark {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MenuItem {
    /// Text shown in the menu.
    pub name: String,
    /// Program and arguments, with placeholders such as {path} {paths} {dir}.
    pub run: Vec<String>,
    /// Alternatively a shell command line, run with zsh -lc.
    pub shell: String,
    /// Built-in action: "terminal" or "editor".
    pub action: String,
    /// Where the item shows: "file", "folder", "background", "multi". Empty = file + folder.
    pub when: Vec<String>,
    /// Only for these extensions (without the dot). Empty = all.
    pub extensions: Vec<String>,
    /// Put the item into a submenu with this name.
    pub submenu: String,
    /// Draw a separator line before this item.
    pub separator_before: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default = "Config::base")]
pub struct Config {
    pub terminal: String,
    pub terminal_command: Vec<String>,
    pub editor: String,
    pub show_hidden: bool,
    pub folders_first: bool,
    pub confirm_trash: bool,
    pub start_dir: String,
    pub vibrancy: bool,
    pub check_updates: bool,
    pub bookmarks: Vec<Bookmark>,
    pub menu: Vec<MenuItem>,
    /// The terminal panel inside the window.
    pub builtin_terminal: TermConfig,
}

/// Look and behaviour of the built-in terminal ([builtin_terminal] in config.toml).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TermConfig {
    /// Font family or PostScript name; empty = the system monospaced font (SF Mono).
    pub font_family: String,
    pub font_size: f64,
    /// Line height as a multiple of the font's (1.0 = as designed).
    pub line_height: f64,
    /// Program to run; empty = your login shell.
    pub shell: String,
    /// The Option key sends Esc+key (like "Esc+" in iTerm2), for Alt shortcuts in the shell.
    pub option_as_meta: bool,
    /// Colours as #rrggbb; empty = follow the system's light/dark look.
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub selection: String,
    /// The 16 ANSI colours (black, red, green, yellow, blue, magenta, cyan, white, then bright).
    pub palette: Vec<String>,
    /// Where the font and colours came from ("kitty", "iTerm2", "Ghostty"), for showing in Settings.
    pub imported_from: String,
    /// Where the tabs go: "right" (a column, like VS Code) or "top".
    pub tabs: String,
}

impl Default for TermConfig {
    fn default() -> Self {
        TermConfig {
            font_family: String::new(),
            font_size: 13.0,
            line_height: 1.0,
            shell: String::new(),
            option_as_meta: true,
            foreground: String::new(),
            background: String::new(),
            cursor: String::new(),
            selection: String::new(),
            palette: vec![],
            imported_from: String::new(),
            tabs: "right".into(),
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        toml::from_str(&default_template("Terminal", "Visual Studio Code")).unwrap_or_else(|_| Self::base())
    }
}

impl Config {
    /// Plain values for anything a config file leaves out.
    pub fn base() -> Self {
        Self {
            terminal: "Terminal".into(),
            terminal_command: vec![],
            editor: "Visual Studio Code".into(),
            show_hidden: false,
            folders_first: true,
            confirm_trash: false,
            start_dir: "~".into(),
            vibrancy: true,
            check_updates: true,
            bookmarks: vec![],
            menu: vec![],
            builtin_terminal: TermConfig::default(),
        }
    }
}

pub fn config_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")).join(".config").join("winexplorer")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn state_path() -> PathBuf {
    config_dir().join("state.toml")
}

pub const TERMINALS: &[&str] = &[
    "Terminal", "iTerm", "Warp", "Ghostty", "Alacritty", "kitty", "WezTerm", "Hyper", "Tabby",
];

pub const EDITORS: &[&str] = &[
    "Visual Studio Code", "Cursor", "Zed", "Sublime Text", "Windsurf", "VSCodium", "TextEdit",
];

pub fn default_template(terminal: &str, editor: &str) -> String {
    TEMPLATE.replace("@TERMINAL@", terminal).replace("@EDITOR@", editor)
}

const TEMPLATE: &str = r#"# WinExplorer 配置文件
# 保存后会自动生效（无需重启）。
#
# 占位符（可用在 run / shell 里）：
#   {path}   第一个选中的文件或文件夹（右键空白处时 = 当前文件夹）
#   {paths}  所有选中的项目（单独作为一个参数时会展开成多个参数）
#   {dir}    “所在文件夹”：选中的是文件夹就是它自己，否则是当前文件夹
#   {cwd}    当前窗口所在的文件夹
#   {name}   第一个选中项目的名称   {stem} 不含扩展名   {ext} 扩展名
# shell 命令里也可以用环境变量 $WX_PATH $WX_PATHS(换行分隔) $WX_DIR $WX_CWD

# 默认终端：Terminal / iTerm / Warp / Ghostty / Alacritty / kitty / WezTerm / Hyper / Tabby
# 也可以写任意 App 的名字（会用 open -a 打开）
terminal = "@TERMINAL@"
# 想完全自定义终端怎么启动，就填这一项（会覆盖上面的 terminal），例如：
# terminal_command = ["open", "-na", "Ghostty", "--args", "--working-directory={dir}"]
terminal_command = []

# “用编辑器打开” 使用的 App
editor = "@EDITOR@"

show_hidden = false      # 显示隐藏文件（也可以按 ⌘⇧. 切换）
folders_first = true     # 文件夹排在前面
confirm_trash = false    # 移到废纸篓前先确认
start_dir = "~"          # 启动时打开的文件夹
vibrancy = true          # 侧边栏使用系统毛玻璃效果（重启后生效）
check_updates = true     # 启动时检查 GitHub 上的新版本

# 快速访问里额外显示的书签
# [[bookmarks]]
# name = "项目"
# path = "~/Projects"

# ---------------- 右键菜单 ----------------
# when 可选：file（文件）folder（文件夹）background（空白处）multi（多选时也显示）
# extensions 限定扩展名，例如 ["md", "txt"]；submenu 把多项归到一个子菜单里

[[menu]]
name = "在此处打开终端"
action = "terminal"
when = ["file", "folder", "background"]

[[menu]]
name = "用 @EDITOR@ 打开"
action = "editor"
when = ["file", "folder", "background", "multi"]

[[menu]]
name = "用 Xcode 打开"
run = ["open", "-a", "Xcode", "{path}"]
when = ["file"]
extensions = ["swift", "xcodeproj", "xcworkspace", "playground"]

[[menu]]
name = "复制文件名"
shell = "printf '%s' {name} | pbcopy"
when = ["file", "folder"]
submenu = "更多工具"

[[menu]]
name = "计算 SHA-256 并复制"
shell = "shasum -a 256 {path} | cut -d' ' -f1 | tr -d '\\n' | pbcopy"
when = ["file"]
submenu = "更多工具"

[[menu]]
name = "在此处运行 git status（终端）"
run = ["osascript", "-e", "tell application \"Terminal\" to do script \"cd \" & quoted form of \"{dir}\" & \" && git status\""]
when = ["folder", "background"]
submenu = "更多工具"
"#;

impl Config {
    pub fn load() -> (Config, Option<String>) {
        let p = config_path();
        match std::fs::read_to_string(&p) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(c) => (c, None),
                Err(e) => (Config::default(), Some(format!("配置文件有错误，已使用默认设置：{e}"))),
            },
            Err(_) => (Config::default(), None),
        }
    }

    /// Writes a fresh, commented config file (only if it doesn't exist yet unless `force`).
    pub fn write_template(terminal: &str, editor: &str, force: bool) -> std::io::Result<()> {
        let p = config_path();
        if p.exists() && !force {
            return Ok(());
        }
        std::fs::create_dir_all(config_dir())?;
        std::fs::write(p, default_template(terminal, editor))
    }

    /// Changes a top-level `key = "value"` line in the config file, keeping the comments.
    pub fn set_string_key(key: &str, value: &str) -> std::io::Result<()> {
        let p = config_path();
        if !p.exists() {
            Self::write_template("Terminal", "Visual Studio Code", false)?;
        }
        let text = std::fs::read_to_string(&p)?;
        let mut found = false;
        let mut out = String::new();
        let mut in_table = false;
        for line in text.lines() {
            let t = line.trim_start();
            if t.starts_with('[') {
                in_table = true;
            }
            if !in_table && !found && (t.starts_with(&format!("{key} =")) || t.starts_with(&format!("{key}="))) {
                out.push_str(&format!("{key} = {}\n", toml_string(value)));
                found = true;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !found {
            out = format!("{key} = {}\n{out}", toml_string(value));
        }
        std::fs::write(p, out)
    }

    pub fn set_bool_key(key: &str, value: bool) -> std::io::Result<()> {
        let p = config_path();
        if !p.exists() {
            Self::write_template("Terminal", "Visual Studio Code", false)?;
        }
        let text = std::fs::read_to_string(&p)?;
        let mut found = false;
        let mut out = String::new();
        let mut in_table = false;
        for line in text.lines() {
            let t = line.trim_start();
            if t.starts_with('[') {
                in_table = true;
            }
            if !in_table && !found && (t.starts_with(&format!("{key} ")) || t.starts_with(&format!("{key}="))) {
                let comment = line.find('#').map(|i| format!("      {}", &line[i..])).unwrap_or_default();
                out.push_str(&format!("{key} = {value}{comment}\n"));
                found = true;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !found {
            out = format!("{key} = {value}\n{out}");
        }
        std::fs::write(p, out)
    }

    /// Writes the [builtin_terminal] table, replacing the one already in the file (other text is kept).
    pub fn set_terminal(t: &TermConfig) -> std::io::Result<()> {
        let p = config_path();
        if !p.exists() {
            Self::write_template("Terminal", "Visual Studio Code", false)?;
        }
        let text = std::fs::read_to_string(&p)?;
        let body = toml::to_string(t).map_err(std::io::Error::other)?;
        let mut out = String::new();
        let mut skipping = false;
        let mut written = false;
        for line in text.lines() {
            let tl = line.trim_start();
            if tl.starts_with("[builtin_terminal]") {
                skipping = true;
                written = true;
                out.push_str("[builtin_terminal]\n");
                out.push_str(&body);
                continue;
            }
            if skipping && tl.starts_with('[') {
                skipping = false;
                out.push('\n');
            }
            if !skipping {
                out.push_str(line);
                out.push('\n');
            }
        }
        if !written {
            out.push_str("\n# ---------------- 内置终端 ----------------\n# 也可以在“设置 › 内置终端”里改，或从 kitty / iTerm2 / Ghostty 导入。\n[builtin_terminal]\n");
            out.push_str(&body);
        }
        std::fs::write(p, out)
    }

    pub fn mtime() -> Option<std::time::SystemTime> {
        std::fs::metadata(config_path()).and_then(|m| m.modified()).ok()
    }

    pub fn start_dir(&self) -> PathBuf {
        let p = expand_tilde(&self.start_dir);
        if p.is_dir() { p } else { home() }
    }

    /// Command line used to open a terminal in `dir`.
    pub fn terminal_argv(&self, dir: &Path) -> Vec<String> {
        let d = dir.to_string_lossy().to_string();
        if !self.terminal_command.is_empty() {
            return self.terminal_command.iter().map(|a| a.replace("{dir}", &d).replace("{path}", &d)).collect();
        }
        let t = self.terminal.trim();
        let lower = t.to_lowercase();
        let v: Vec<&str> = match lower.as_str() {
            "" | "terminal" | "终端" => vec!["open", "-a", "Terminal", "{dir}"],
            "iterm" | "iterm2" => vec!["open", "-a", "iTerm", "{dir}"],
            "warp" => vec!["open", "-a", "Warp", "{dir}"],
            "ghostty" => vec!["open", "-na", "Ghostty", "--args", "--working-directory={dir}"],
            "alacritty" => vec!["open", "-na", "Alacritty", "--args", "--working-directory", "{dir}"],
            "kitty" => vec!["open", "-na", "kitty", "--args", "--directory", "{dir}"],
            "wezterm" => vec!["open", "-na", "WezTerm", "--args", "start", "--cwd", "{dir}"],
            "hyper" => vec!["open", "-a", "Hyper", "{dir}"],
            "tabby" => vec!["open", "-a", "Tabby", "{dir}"],
            _ => return vec!["open".into(), "-a".into(), t.to_string(), d],
        };
        v.into_iter().map(|a| a.replace("{dir}", &d)).collect()
    }
}

pub fn toml_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

pub fn expand_tilde(s: &str) -> PathBuf {
    let s = s.trim();
    if s == "~" {
        home()
    } else if let Some(rest) = s.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(s)
    }
}

/// Shows a path with the home folder written as ~ .
pub fn tilde(p: &Path) -> String {
    let h = home();
    if let Ok(rest) = p.strip_prefix(&h) {
        if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.to_string_lossy())
        }
    } else {
        p.to_string_lossy().to_string()
    }
}

// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(default)]
pub struct SavedServer {
    /// "smb", "ftp" or "sftp".
    pub proto: String,
    pub host: String,
    pub port: u16,
    pub path: String,
    pub user: String,
    pub name: String,
    /// Guest (SMB) or anonymous (FTP).
    pub anonymous: bool,
    /// SFTP with a key file instead of a password.
    pub key_file: String,
    /// SFTP through a Host entry of ~/.ssh/config (ssh picks keys, agent, ProxyJump).
    pub ssh_config: bool,
    /// WebDAV over plain http:// instead of https://.
    pub plain_http: bool,    /// The Host alias in ~/.ssh/config (with `ssh_config`); `host` holds its HostName.
    pub ssh_alias: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct State {
    pub onboarding_done: bool,
    pub recent_servers: Vec<String>,
    /// Network storage the person chose to remember (passwords live in the keychain).
    pub servers: Vec<SavedServer>,
    pub pinned: Vec<String>,
    pub view_icons: bool,
    pub view_mode: String,
    pub group_by: String,
}

impl State {
    pub fn load() -> State {
        std::fs::read_to_string(state_path())
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        let _ = std::fs::create_dir_all(config_dir());
        if let Ok(t) = toml::to_string(self) {
            let _ = std::fs::write(state_path(), t);
        }
    }
}
