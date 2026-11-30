//! Disks, network shares and cloud drives.

use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolKind {
    System,
    Internal,
    External,
    Network,
    Image,
}

#[derive(Debug, Clone)]
pub struct Volume {
    pub name: String,
    pub path: PathBuf,
    pub kind: VolKind,
    pub fs_type: String,
    pub device: String,
    pub total: u64,
    pub free: u64,
    pub read_only: bool,
}

impl Volume {
    pub fn ejectable(&self) -> bool {
        self.kind != VolKind::System && self.kind != VolKind::Internal
    }
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            VolKind::System => "系统磁盘",
            VolKind::Internal => "本地磁盘",
            VolKind::External => "外置磁盘",
            VolKind::Network => "网络位置",
            VolKind::Image => "磁盘映像",
        }
    }
}

const NETWORK_FS: &[&str] = &["smbfs", "afpfs", "nfs", "webdav", "ftp", "cifs", "osxfuse", "macfuse", "fuse", "sshfs"];

pub fn list_volumes(image_devices: &[String]) -> Vec<Volume> {
    // getmntinfo hands back a shared buffer: only one caller at a time.
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::new();
    unsafe {
        let mut buf: *mut libc::statfs = std::ptr::null_mut();
        let n = libc::getmntinfo(&mut buf, libc::MNT_NOWAIT);
        if n <= 0 || buf.is_null() {
            return out;
        }
        let list = std::slice::from_raw_parts(buf, n as usize);
        for s in list {
            let mnt = CStr::from_ptr(s.f_mntonname.as_ptr()).to_string_lossy().to_string();
            let fs = CStr::from_ptr(s.f_fstypename.as_ptr()).to_string_lossy().to_string();
            let from = CStr::from_ptr(s.f_mntfromname.as_ptr()).to_string_lossy().to_string();
            let flags = s.f_flags as u64;
            let dontbrowse = flags & (libc::MNT_DONTBROWSE as u64) != 0;
            let is_root = mnt == "/";
            if !(is_root || mnt.starts_with("/Volumes/")) {
                continue;
            }
            if dontbrowse && !is_root {
                continue;
            }
            let local = flags & (libc::MNT_LOCAL as u64) != 0;
            let network = !local || NETWORK_FS.iter().any(|f| fs.starts_with(f));
            let base_dev = from.trim_start_matches("/dev/").to_string();
            let whole = whole_disk(&base_dev);
            let kind = if is_root {
                VolKind::System
            } else if network {
                VolKind::Network
            } else if image_devices.iter().any(|d| *d == whole) {
                VolKind::Image
            } else {
                // Internal APFS volumes live on the boot container; others are treated as external.
                if is_internal_disk(&whole) { VolKind::Internal } else { VolKind::External }
            };
            let path = PathBuf::from(&mnt);
            let name = if is_root {
                crate::mac::display_name(&path)
            } else {
                path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(mnt.clone())
            };
            let bsize = s.f_bsize as u64;
            out.push(Volume {
                name,
                path,
                kind,
                fs_type: fs,
                device: base_dev,
                total: s.f_blocks as u64 * bsize,
                free: s.f_bavail as u64 * bsize,
                read_only: flags & (libc::MNT_RDONLY as u64) != 0,
            });
        }
    }
    out.sort_by_key(|v| (v.kind != VolKind::System, v.kind == VolKind::Network, v.name.to_lowercase()));
    out
}

#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub volumes: Vec<Volume>,
    pub unmounted: Vec<Unmounted>,
    pub clouds: Vec<CloudDrive>,
}

/// Keeps a fresh snapshot of disks in the background.
pub fn spawn_watcher() -> std::sync::mpsc::Receiver<Snapshot> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut last_sig = String::new();
        let mut tick = 0u32;
        let mut unmounted = Vec::new();
        loop {
            let images = image_devices();
            let volumes = list_volumes(&images);
            let sig: String = volumes.iter().map(|v| format!("{}|{}|{};", v.path.display(), v.free / 1_000_000, v.fs_type)).collect();
            if tick % 5 == 0 || sig != last_sig {
                unmounted = unmounted_external();
            }
            let clouds = cloud_drives();
            let sig = format!("{sig}{}{}", unmounted.len(), clouds.len());
            if sig != last_sig {
                last_sig = sig;
                if tx.send(Snapshot { volumes, unmounted: unmounted.clone(), clouds }).is_err() {
                    return;
                }
            }
            tick += 1;
            std::thread::sleep(std::time::Duration::from_secs(2));
        }
    });
    rx
}

fn whole_disk(dev: &str) -> String {
    // disk4s1 -> disk4
    if let Some(rest) = dev.strip_prefix("disk") {
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return format!("disk{num}");
    }
    dev.to_string()
}

fn is_internal_disk(whole: &str) -> bool {
    // The boot volume's synthesized container is internal; cache the answer per disk.
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap();
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(whole) {
        return *v;
    }
    let internal = Command::new("diskutil")
        .args(["info", "-plist", whole])
        .output()
        .ok()
        .and_then(|o| plist::Value::from_reader_xml(&o.stdout[..]).ok())
        .and_then(|v| {
            let d = v.as_dictionary()?;
            Some(d.get("Internal").and_then(|x| x.as_boolean()).unwrap_or(false)
                && !d.get("Ejectable").and_then(|x| x.as_boolean()).unwrap_or(false))
        })
        .unwrap_or(false);
    map.insert(whole.to_string(), internal);
    internal
}

/// Whole-disk identifiers of attached disk images (from hdiutil).
pub fn image_devices() -> Vec<String> {
    let Ok(o) = Command::new("hdiutil").args(["info", "-plist"]).output() else { return vec![] };
    let Ok(v) = plist::Value::from_reader_xml(&o.stdout[..]) else { return vec![] };
    let mut out = Vec::new();
    if let Some(images) = v.as_dictionary().and_then(|d| d.get("images")).and_then(|i| i.as_array()) {
        for img in images {
            if let Some(ents) = img.as_dictionary().and_then(|d| d.get("system-entities")).and_then(|e| e.as_array()) {
                for e in ents {
                    if let Some(dev) = e.as_dictionary().and_then(|d| d.get("dev-entry")).and_then(|x| x.as_string()) {
                        out.push(whole_disk(dev.trim_start_matches("/dev/")));
                    }
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// A partition on an external disk that isn't mounted.
#[derive(Debug, Clone)]
pub struct Unmounted {
    pub id: String,
    pub name: String,
    pub size: u64,
}

pub fn unmounted_external() -> Vec<Unmounted> {
    let Ok(o) = Command::new("diskutil").args(["list", "-plist", "external"]).output() else { return vec![] };
    let Ok(v) = plist::Value::from_reader_xml(&o.stdout[..]) else { return vec![] };
    let mut out = Vec::new();
    let skip = ["EFI", "Preboot", "Recovery", "VM", "Update", "xART", "Hardware", "iSCPreboot"];
    fn visit(d: &plist::Dictionary, out: &mut Vec<Unmounted>, skip: &[&str]) {
        let id = d.get("DeviceIdentifier").and_then(|x| x.as_string()).unwrap_or("");
        let name = d.get("VolumeName").and_then(|x| x.as_string()).unwrap_or("");
        let mounted = d.get("MountPoint").and_then(|x| x.as_string()).map(|s| !s.is_empty()).unwrap_or(false);
        let content = d.get("Content").and_then(|x| x.as_string()).unwrap_or("");
        let size = d.get("Size").and_then(|x| x.as_unsigned_integer()).unwrap_or(0);
        let is_container = content == "Apple_APFS" || content.contains("partition_scheme") || content == "GUID_partition_scheme";
        if !id.is_empty() && !name.is_empty() && !mounted && !is_container && !skip.contains(&name) && content != "EFI" {
            out.push(Unmounted { id: id.to_string(), name: name.to_string(), size });
        }
        for key in ["Partitions", "APFSVolumes"] {
            if let Some(arr) = d.get(key).and_then(|x| x.as_array()) {
                for p in arr {
                    if let Some(pd) = p.as_dictionary() {
                        visit(pd, out, skip);
                    }
                }
            }
        }
    }
    if let Some(all) = v.as_dictionary().and_then(|d| d.get("AllDisksAndPartitions")).and_then(|x| x.as_array()) {
        for disk in all {
            if let Some(d) = disk.as_dictionary() {
                visit(d, &mut out, &skip);
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct CloudDrive {
    pub name: String,
    pub path: PathBuf,
}

pub fn cloud_drives() -> Vec<CloudDrive> {
    let home = crate::config::home();
    let mut out = Vec::new();
    let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    if icloud.is_dir() {
        out.push(CloudDrive { name: "iCloud 云盘".into(), path: icloud });
    }
    if let Ok(rd) = std::fs::read_dir(home.join("Library/CloudStorage")) {
        let mut v: Vec<CloudDrive> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| {
                let raw = e.file_name().to_string_lossy().to_string();
                let name = pretty_cloud_name(&raw);
                CloudDrive { name, path: e.path() }
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        out.extend(v);
    }
    out
}

fn pretty_cloud_name(raw: &str) -> String {
    // "OneDrive-Personal" -> "OneDrive - Personal", "GoogleDrive-me@x.com" -> "Google Drive - me@x.com"
    let (provider, account) = match raw.split_once('-') {
        Some((p, a)) => (p, Some(a)),
        None => (raw, None),
    };
    let provider = match provider {
        "GoogleDrive" => "Google Drive",
        "OneDrive" => "OneDrive",
        "Dropbox" => "Dropbox",
        "Box" => "Box",
        "pCloudDrive" | "pCloud" => "pCloud",
        p => p,
    };
    match account {
        Some(a) if !a.is_empty() => format!("{provider} - {a}"),
        _ => provider.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Actions (run in a thread, report back a message)

pub enum VolMsg {
    Done(String),
    Failed(String),
}

fn run_and_report(tx: Sender<VolMsg>, ok_msg: String, cmd: &str, args: Vec<String>) {
    let cmd = cmd.to_string();
    std::thread::spawn(move || {
        let r = Command::new(&cmd).args(&args).output();
        let msg = match r {
            Ok(o) if o.status.success() => VolMsg::Done(ok_msg),
            Ok(o) => {
                let mut e = String::from_utf8_lossy(&o.stderr).trim().to_string();
                if e.is_empty() {
                    e = String::from_utf8_lossy(&o.stdout).trim().to_string();
                }
                VolMsg::Failed(e)
            }
            Err(e) => VolMsg::Failed(e.to_string()),
        };
        let _ = tx.send(msg);
    });
}

pub fn eject(v: &Volume, tx: Sender<VolMsg>) {
    let p = v.path.to_string_lossy().to_string();
    if v.kind == VolKind::Network {
        run_and_report(tx, format!("已断开“{}”", v.name), "diskutil", vec!["unmount".into(), p]);
    } else {
        run_and_report(tx, format!("已推出“{}”，可以安全拔出", v.name), "diskutil", vec!["eject".into(), p]);
    }
}

pub fn unmount(v: &Volume, force: bool, tx: Sender<VolMsg>) {
    let mut args = vec!["unmount".to_string()];
    if force {
        args.push("force".into());
    }
    args.push(v.path.to_string_lossy().to_string());
    run_and_report(tx, format!("已卸载“{}”", v.name), "diskutil", args);
}

pub fn mount_partition(id: &str, name: &str, tx: Sender<VolMsg>) {
    run_and_report(tx, format!("已装载“{name}”"), "diskutil", vec!["mount".into(), id.into()]);
}

pub fn attach_image(path: &Path, tx: Sender<VolMsg>) {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    run_and_report(tx, format!("已装载映像“{name}”"), "hdiutil", vec!["attach".into(), path.to_string_lossy().to_string()]);
}

/// Mounts smb:// afp:// nfs:// ftp:// http(s):// (WebDAV) using the system's own login prompt.
pub fn connect_server(url: &str, tx: Sender<VolMsg>) {
    let url = url.trim().to_string();
    let script = format!("mount volume \"{}\"", url.replace('\\', "\\\\").replace('"', "\\\""));
    run_and_report(tx, format!("已连接 {url}"), "osascript", vec!["-e".into(), script]);
}
