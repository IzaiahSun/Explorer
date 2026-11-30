//! Spotlight search through `mdfind`, streamed in the background.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

pub const MAX_RESULTS: usize = 5000;

pub struct Search {
    pub query: String,
    pub scope: Option<PathBuf>,
    pub content: bool,
    rx: Receiver<Option<PathBuf>>,
    child: Arc<Mutex<Option<Child>>>,
    pub results: Vec<PathBuf>,
    pub done: bool,
    pub error: Option<String>,
}

impl Search {
    pub fn start(query: &str, scope: Option<PathBuf>, content: bool) -> Search {
        let (tx, rx) = channel();
        let mut cmd = Command::new("mdfind");
        if let Some(s) = &scope {
            cmd.arg("-onlyin").arg(s);
        }
        if content {
            cmd.arg(query);
        } else {
            cmd.arg("-name").arg(query);
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let child = Arc::new(Mutex::new(None));
        let mut error = None;
        match cmd.spawn() {
            Ok(mut c) => {
                let out = c.stdout.take();
                *child.lock().unwrap() = Some(c);
                let child2 = child.clone();
                std::thread::spawn(move || {
                    if let Some(out) = out {
                        let mut n = 0;
                        for line in BufReader::new(out).lines().map_while(Result::ok) {
                            if line.is_empty() {
                                continue;
                            }
                            if tx.send(Some(PathBuf::from(line))).is_err() {
                                break;
                            }
                            n += 1;
                            if n >= MAX_RESULTS {
                                break;
                            }
                        }
                    }
                    if let Some(mut c) = child2.lock().unwrap().take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                    let _ = tx.send(None);
                });
            }
            Err(e) => {
                error = Some(format!("无法启动 Spotlight 搜索：{e}"));
            }
        }
        Search {
            query: query.to_string(),
            scope,
            content,
            rx,
            child,
            results: Vec::new(),
            done: error.is_some(),
            error,
        }
    }

    /// Pulls new results; returns true when something changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(m) = self.rx.try_recv() {
            changed = true;
            match m {
                Some(p) => self.results.push(p),
                None => self.done = true,
            }
        }
        changed
    }

    pub fn cancel(&mut self) {
        if let Some(mut c) = self.child.lock().unwrap().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.done = true;
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// "Indexing enabled." from `mdutil -s /`.
pub fn spotlight_status() -> Option<bool> {
    let o = Command::new("mdutil").args(["-s", "/"]).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).to_lowercase();
    if s.contains("enabled") {
        Some(true)
    } else if s.contains("disabled") {
        Some(false)
    } else {
        None
    }
}
