//! Reading folders and doing file operations (copy / move) in the background.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_package: bool,
    pub is_symlink: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub ext: String,
    pub kind: String,
}

impl Entry {
    /// Folders that open as folders (packages like .app open as files).
    pub fn is_folder(&self) -> bool {
        self.is_dir && !self.is_package
    }

    pub fn from_path(path: &Path) -> Option<Entry> {
        let name = path.file_name()?.to_string_lossy().to_string();
        let lmeta = std::fs::symlink_metadata(path).ok()?;
        let is_symlink = lmeta.file_type().is_symlink();
        let meta = if is_symlink { std::fs::metadata(path).unwrap_or(lmeta.clone()) } else { lmeta.clone() };
        let is_dir = meta.is_dir();
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let is_package = is_dir && !ext.is_empty() && crate::mac::is_package(path);
        // UF_HIDDEN = 0x8000
        let hidden = name.starts_with('.') || (std::os::macos::fs::MetadataExt::st_flags(&lmeta) & 0x8000) != 0;
        let kind = kind_name(is_dir, is_package, &ext);
        Some(Entry {
            name,
            path: path.to_path_buf(),
            is_dir,
            is_package,
            is_symlink,
            hidden,
            size: if is_dir { 0 } else { meta.len() },
            modified: meta.modified().ok(),
            ext,
            kind,
        })
    }
}

pub fn read_dir(dir: &Path, show_hidden: bool) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| explain_io(&e))?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        if let Some(entry) = Entry::from_path(&e.path()) {
            if !show_hidden && entry.hidden {
                continue;
            }
            out.push(entry);
        }
    }
    Ok(out)
}

pub fn explain_io(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => {
            "没有权限访问这个位置。请在“系统设置 → 隐私与安全性 → 完全磁盘访问权限”中允许本程序。".into()
        }
        std::io::ErrorKind::NotFound => "找不到这个位置。".into(),
        _ => {
            if e.raw_os_error() == Some(1) {
                "macOS 拒绝了访问（需要完全磁盘访问权限）。".into()
            } else {
                e.to_string()
            }
        }
    }
}

pub fn kind_name(is_dir: bool, is_package: bool, ext: &str) -> String {
    if is_dir && !is_package {
        return "文件夹".into();
    }
    let k = match ext {
        "app" => "应用程序",
        "txt" => "文本文档",
        "md" | "markdown" => "Markdown 文档",
        "rtf" | "rtfd" => "RTF 文档",
        "pdf" => "PDF 文稿",
        "doc" | "docx" => "Word 文档",
        "xls" | "xlsx" | "csv" => "表格",
        "ppt" | "pptx" | "key" => "演示文稿",
        "pages" => "Pages 文稿",
        "numbers" => "Numbers 表格",
        "png" | "jpg" | "jpeg" | "gif" | "heic" | "webp" | "bmp" | "tiff" | "tif" | "svg" | "ico" | "icns" => "图片",
        "mp4" | "mov" | "mkv" | "avi" | "m4v" | "webm" => "视频",
        "mp3" | "m4a" | "wav" | "flac" | "aac" | "ogg" | "aiff" => "音频",
        "zip" | "rar" | "7z" | "tar" | "gz" | "tgz" | "bz2" | "xz" => "压缩文件",
        "dmg" | "iso" | "img" | "sparsebundle" | "sparseimage" => "磁盘映像",
        "pkg" | "mpkg" => "安装包",
        "rs" | "c" | "h" | "cpp" | "hpp" | "py" | "js" | "ts" | "tsx" | "jsx" | "go" | "java" | "kt" | "swift"
        | "rb" | "php" | "cs" | "lua" | "sh" | "zsh" | "bash" | "html" | "css" | "scss" | "vue" => "源代码",
        "json" | "toml" | "yaml" | "yml" | "xml" | "plist" | "ini" | "conf" | "cfg" => "配置文件",
        "log" => "日志文件",
        "ttf" | "otf" | "ttc" | "woff" | "woff2" => "字体",
        "dylib" | "so" | "a" | "o" => "库文件",
        "framework" | "bundle" | "plugin" | "kext" => "软件包",
        "" => {
            if is_package {
                "软件包"
            } else {
                "文件"
            }
        }
        _ => return format!("{} 文件", ext.to_uppercase()),
    };
    k.into()
}

pub fn human_size(n: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if v >= 100.0 { format!("{:.0} {}", v, U[i]) } else { format!("{:.1} {}", v, U[i]) }
}

pub fn format_time(t: Option<SystemTime>) -> String {
    match t {
        Some(t) => {
            let dt: chrono::DateTime<chrono::Local> = t.into();
            dt.format("%Y/%m/%d %H:%M").to_string()
        }
        None => String::new(),
    }
}

/// "name 2.ext", "name 3.ext" ... until free.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if std::fs::symlink_metadata(&first).is_err() {
        return first;
    }
    let p = Path::new(name);
    let (stem, ext) = match (p.file_stem(), p.extension()) {
        (Some(s), Some(e)) if !name.starts_with('.') => (s.to_string_lossy().to_string(), format!(".{}", e.to_string_lossy())),
        _ => (name.to_string(), String::new()),
    };
    for i in 2.. {
        let cand = dir.join(format!("{stem} {i}{ext}"));
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    unreachable!()
}

pub fn same_device(a: &Path, b: &Path) -> bool {
    match (std::fs::symlink_metadata(a), std::fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev(),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Background jobs

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Copy,
    Move,
}

#[derive(Debug, Default, Clone)]
pub struct Progress {
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub current: String,
    pub finished: bool,
    pub errors: Vec<String>,
    pub created: Vec<PathBuf>,
}

pub struct Job {
    pub kind: JobKind,
    pub label: String,
    pub progress: Arc<Mutex<Progress>>,
    pub cancel: Arc<AtomicBool>,
}

pub fn start_job(kind: JobKind, sources: Vec<PathBuf>, dest: PathBuf) -> Job {
    let progress = Arc::new(Mutex::new(Progress::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let verb = if kind == JobKind::Copy { "复制" } else { "移动" };
    let label = if sources.len() == 1 {
        format!(
            "正在{verb}“{}”到“{}”",
            sources[0].file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
            dest.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| dest.to_string_lossy().to_string())
        )
    } else {
        format!("正在{verb} {} 个项目", sources.len())
    };
    let (p2, c2) = (progress.clone(), cancel.clone());
    std::thread::spawn(move || {
        run_job(kind, &sources, &dest, &p2, &c2);
        p2.lock().unwrap().finished = true;
    });
    Job { kind, label, progress, cancel }
}

fn tree_size(p: &Path) -> u64 {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| tree_size(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

fn run_job(kind: JobKind, sources: &[PathBuf], dest: &Path, prog: &Mutex<Progress>, cancel: &AtomicBool) {
    // Plan: moves on the same disk are instant renames; everything else is copied.
    let mut need_copy = Vec::new();
    for src in sources {
        let Some(name) = src.file_name() else { continue };
        if dest.starts_with(src) {
            prog.lock().unwrap().errors.push(format!("不能把“{}”放进它自己里面。", name.to_string_lossy()));
            continue;
        }
        if kind == JobKind::Move && src.parent() == Some(dest) {
            continue; // already there
        }
        let target = unique_path(dest, &name.to_string_lossy());
        if kind == JobKind::Move && same_device(src, dest) {
            match std::fs::rename(src, &target) {
                Ok(()) => prog.lock().unwrap().created.push(target),
                Err(e) => prog.lock().unwrap().errors.push(format!("{}：{}", name.to_string_lossy(), explain_io(&e))),
            }
        } else {
            need_copy.push((src.clone(), target));
        }
    }
    if need_copy.is_empty() {
        return;
    }
    let total: u64 = need_copy.iter().map(|(s, _)| tree_size(s)).sum();
    prog.lock().unwrap().total_bytes = total.max(1);
    for (src, target) in need_copy {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match copy_tree(&src, &target, prog, cancel) {
            Ok(()) => {
                prog.lock().unwrap().created.push(target.clone());
                if kind == JobKind::Move && !cancel.load(Ordering::Relaxed) {
                    let r = if std::fs::symlink_metadata(&src).map(|m| m.is_dir()).unwrap_or(false) {
                        std::fs::remove_dir_all(&src)
                    } else {
                        std::fs::remove_file(&src)
                    };
                    if let Err(e) = r {
                        prog.lock().unwrap().errors.push(format!("已复制但无法删除原文件：{}", explain_io(&e)));
                    }
                }
            }
            Err(e) => prog.lock().unwrap().errors.push(e),
        }
    }
}

fn copy_tree(src: &Path, dst: &Path, prog: &Mutex<Progress>, cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消".into());
    }
    let meta = std::fs::symlink_metadata(src).map_err(|e| explain_io(&e))?;
    let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    prog.lock().unwrap().current = name.clone();
    if meta.file_type().is_symlink() {
        let link = std::fs::read_link(src).map_err(|e| explain_io(&e))?;
        std::os::unix::fs::symlink(link, dst).map_err(|e| format!("{name}：{}", explain_io(&e)))?;
    } else if meta.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("{name}：{}", explain_io(&e)))?;
        let rd = std::fs::read_dir(src).map_err(|e| format!("{name}：{}", explain_io(&e)))?;
        for e in rd.flatten() {
            copy_tree(&e.path(), &dst.join(e.file_name()), prog, cancel)?;
        }
        let _ = std::fs::set_permissions(dst, meta.permissions());
    } else {
        std::fs::copy(src, dst).map_err(|e| format!("{name}：{}", explain_io(&e)))?;
        prog.lock().unwrap().done_bytes += meta.len();
    }
    Ok(())
}

