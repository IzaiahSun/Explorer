//! Reads the font and colours of another terminal (kitty, iTerm2, Ghostty) into the
//! built-in terminal's settings.

use std::path::{Path, PathBuf};

use crate::config::{self, TermConfig};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Kitty,
    Iterm2,
    Ghostty,
}

impl Source {
    pub const ALL: [Source; 3] = [Source::Kitty, Source::Iterm2, Source::Ghostty];

    pub fn name(self) -> &'static str {
        match self {
            Source::Kitty => "kitty",
            Source::Iterm2 => "iTerm2",
            Source::Ghostty => "Ghostty",
        }
    }

    /// Its settings file, when there is one on this Mac.
    pub fn path(self) -> Option<PathBuf> {
        let home = config::home();
        let candidates: Vec<PathBuf> = match self {
            Source::Kitty => {
                let mut v = vec![];
                if let Ok(d) = std::env::var("KITTY_CONFIG_DIRECTORY") {
                    v.push(PathBuf::from(d).join("kitty.conf"));
                }
                v.push(home.join(".config/kitty/kitty.conf"));
                v
            }
            Source::Iterm2 => vec![home.join("Library/Preferences/com.googlecode.iterm2.plist")],
            Source::Ghostty => vec![
                home.join(".config/ghostty/config"),
                home.join(".config/ghostty/config.ghostty"),
                home.join("Library/Application Support/com.mitchellh.ghostty/config"),
            ],
        };
        candidates.into_iter().find(|p| p.is_file())
    }

    /// Reads it on top of `base` (what it doesn't set stays as it was).
    pub fn import(self, base: &TermConfig) -> Result<TermConfig, String> {
        let path = self.path().ok_or_else(|| format!("没有找到 {} 的配置文件", self.name()))?;
        let mut t = base.clone();
        // Imported colours replace the old ones as a whole.
        t.foreground.clear();
        t.background.clear();
        t.cursor.clear();
        t.selection.clear();
        t.palette.clear();
        match self {
            Source::Kitty => kitty(&path, &mut t),
            Source::Iterm2 => iterm2(&path, &mut t)?,
            Source::Ghostty => ghostty(&path, &mut t),
        }
        t.imported_from = self.name().to_string();
        Ok(t)
    }
}

fn set_palette(t: &mut TermConfig, i: usize, hex: String) {
    if i >= 16 {
        return;
    }
    if t.palette.len() < 16 {
        t.palette.resize(16, String::new());
    }
    t.palette[i] = hex;
}

/// "#abc", "#aabbcc", "aabbcc" or "0xaabbcc" → "#aabbcc".
pub fn norm_hex(s: &str) -> Option<String> {
    let s = s.trim().trim_matches('"');
    let h = s.strip_prefix('#').or_else(|| s.strip_prefix("0x")).unwrap_or(s);
    let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect::<String>() } else { h.to_string() };
    (h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("#{}", h.to_lowercase()))
}

// ---------------------------------------------------------------------------
// kitty: `key value` lines, later ones win; `include` pulls in other files (themes).

fn kitty(path: &Path, t: &mut TermConfig) {
    kitty_file(path, t, 0);
}

fn kitty_file(path: &Path, t: &mut TermConfig, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let dir = path.parent().unwrap_or(Path::new("/")).to_path_buf();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once(char::is_whitespace).map(|(k, v)| (k, v.trim())).unwrap_or((line, ""));
        match key {
            "include" | "globinclude" => {
                let p = config::expand_tilde(value);
                let p = if p.is_absolute() { p } else { dir.join(p) };
                kitty_file(&p, t, depth + 1);
            }
            "font_family" => {
                if let Some(f) = kitty_font(value) {
                    t.font_family = f;
                }
            }
            "font_size" => {
                if let Ok(v) = value.parse::<f64>() {
                    t.font_size = v;
                }
            }
            "modify_font" => {
                // modify_font cell_height 120%
                let mut it = value.split_whitespace();
                if it.next() == Some("cell_height") {
                    if let Some(p) = it.next().and_then(|v| v.strip_suffix('%')).and_then(|v| v.parse::<f64>().ok()) {
                        t.line_height = (p / 100.0).clamp(0.8, 2.0);
                    }
                }
            }
            "foreground" => t.foreground = norm_hex(value).unwrap_or_default(),
            "background" => t.background = norm_hex(value).unwrap_or_default(),
            "cursor" => t.cursor = norm_hex(value).unwrap_or_default(),
            "selection_background" => t.selection = norm_hex(value).unwrap_or_default(),
            k if k.starts_with("color") => {
                if let (Ok(i), Some(h)) = (k[5..].parse::<usize>(), norm_hex(value)) {
                    set_palette(t, i, h);
                }
            }
            _ => {}
        }
    }
}

/// `JetBrains Mono` or kitty's newer `family="JetBrains Mono" style=Regular`; `monospace` = default.
fn kitty_font(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() || v == "monospace" || v == "auto" {
        return Some(String::new());
    }
    if let Some(rest) = v.split("family=").nth(1) {
        let rest = rest.trim_start();
        let name = if let Some(r) = rest.strip_prefix('"') {
            r.split('"').next().unwrap_or("")
        } else if let Some(r) = rest.strip_prefix('\'') {
            r.split('\'').next().unwrap_or("")
        } else {
            rest.split_whitespace().next().unwrap_or("")
        };
        return Some(name.to_string());
    }
    Some(v.trim_matches('"').to_string())
}

// ---------------------------------------------------------------------------
// iTerm2: the default profile in its preferences.

fn iterm2(path: &Path, t: &mut TermConfig) -> Result<(), String> {
    let v = plist::Value::from_file(path).map_err(|e| format!("读不了 iTerm2 的设置：{e}"))?;
    let root = v.as_dictionary().ok_or("iTerm2 的设置格式不对")?;
    let guid = root.get("Default Bookmark Guid").and_then(|g| g.as_string()).unwrap_or("");
    let profiles = root.get("New Bookmarks").and_then(|b| b.as_array()).ok_or("iTerm2 里没有找到配置描述文件")?;
    let profile = profiles
        .iter()
        .filter_map(|p| p.as_dictionary())
        .find(|p| p.get("Guid").and_then(|g| g.as_string()) == Some(guid))
        .or_else(|| profiles.iter().filter_map(|p| p.as_dictionary()).next())
        .ok_or("iTerm2 里没有找到配置描述文件")?;
    // "JetBrainsMono-Regular 13" (a PostScript name and a size).
    if let Some(font) = profile.get("Normal Font").and_then(|f| f.as_string()) {
        if let Some((name, size)) = font.rsplit_once(' ') {
            t.font_family = name.to_string();
            if let Ok(s) = size.parse::<f64>() {
                t.font_size = s;
            }
        }
    }
    if let Some(h) = profile.get("Vertical Spacing").and_then(|v| v.as_real()) {
        t.line_height = h.clamp(0.8, 2.0);
    }
    let dark = crate::terminal::system_is_dark();
    let color = |key: &str| -> Option<String> {
        // Profiles with separate light and dark colours keep them under "… (Dark)" / "… (Light)".
        let suffixed = format!("{key} ({})", if dark { "Dark" } else { "Light" });
        let d = profile.get(&suffixed).or_else(|| profile.get(key))?.as_dictionary()?;
        let c = |k: &str| d.get(k).and_then(|v| v.as_real()).unwrap_or(0.0).clamp(0.0, 1.0);
        let (r, g, b) = (c("Red Component"), c("Green Component"), c("Blue Component"));
        Some(format!("#{:02x}{:02x}{:02x}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8))
    };
    t.foreground = color("Foreground Color").unwrap_or_default();
    t.background = color("Background Color").unwrap_or_default();
    t.cursor = color("Cursor Color").unwrap_or_default();
    t.selection = color("Selection Color").unwrap_or_default();
    for i in 0..16 {
        if let Some(h) = color(&format!("Ansi {i} Color")) {
            set_palette(t, i, h);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Ghostty: `key = value` lines; `palette = N=#rrggbb`.

fn ghostty(path: &Path, t: &mut TermConfig) {
    let Ok(text) = std::fs::read_to_string(path) else { return };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let (key, value) = (key.trim(), value.trim().trim_matches('"'));
        match key {
            "font-family" if !value.is_empty() => t.font_family = value.to_string(),
            "font-size" => {
                if let Ok(v) = value.parse::<f64>() {
                    t.font_size = v;
                }
            }
            "adjust-cell-height" => {
                if let Some(p) = value.strip_suffix('%').and_then(|v| v.parse::<f64>().ok()) {
                    t.line_height = (1.0 + p / 100.0).clamp(0.8, 2.0);
                }
            }
            "foreground" => t.foreground = norm_hex(value).unwrap_or_default(),
            "background" => t.background = norm_hex(value).unwrap_or_default(),
            "cursor-color" => t.cursor = norm_hex(value).unwrap_or_default(),
            "selection-background" => t.selection = norm_hex(value).unwrap_or_default(),
            "palette" => {
                if let Some((i, h)) = value.split_once('=') {
                    if let (Ok(i), Some(h)) = (i.trim().parse::<usize>(), norm_hex(h)) {
                        set_palette(t, i, h);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_kitty_and_ghostty() {
        let dir = std::env::temp_dir().join(format!("wx-termimport-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("theme.conf"), "background #101010\ncolor1 #ff0000\n").unwrap();
        std::fs::write(
            dir.join("kitty.conf"),
            "font_family      family=\"JetBrains Mono\" style=Regular\nfont_size 14.5\nforeground #eee\ninclude theme.conf\nmodify_font cell_height 120%\n",
        )
        .unwrap();
        let mut t = TermConfig::default();
        kitty(&dir.join("kitty.conf"), &mut t);
        assert_eq!((t.font_family.as_str(), t.font_size, t.foreground.as_str(), t.background.as_str()), ("JetBrains Mono", 14.5, "#eeeeee", "#101010"));
        assert_eq!(t.palette[1], "#ff0000");
        assert!((t.line_height - 1.2).abs() < 1e-9);

        std::fs::write(dir.join("ghostty"), "font-family = \"Fira Code\"\nfont-size = 12\npalette = 2=#00ff00\nbackground = 1e1e1e\n").unwrap();
        let mut g = TermConfig::default();
        ghostty(&dir.join("ghostty"), &mut g);
        assert_eq!((g.font_family.as_str(), g.font_size, g.background.as_str(), g.palette[2].as_str()), ("Fira Code", 12.0, "#1e1e1e", "#00ff00"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod real {
    /// Reads this Mac's kitty settings (run with --ignored).
    #[test]
    #[ignore]
    fn this_macs_kitty() {
        let t = super::Source::Kitty.import(&crate::config::TermConfig::default());
        println!("{t:?}");
    }
}
