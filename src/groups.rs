//! Grouping like Windows Explorer: by name, modified date, type or size, with a header
//! row per group that can be collapsed.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use chrono::{Datelike, Local, NaiveDate};

use crate::browser::{Row, RowWhat};
use crate::fsops::Entry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    None,
    Name,
    Date,
    Kind,
    Size,
}

impl GroupBy {
    pub const ALL: [(GroupBy, &'static str); 5] =
        [(GroupBy::None, "（无）"), (GroupBy::Name, "名称"), (GroupBy::Date, "修改日期"), (GroupBy::Kind, "类型"), (GroupBy::Size, "大小")];

    pub fn key(self) -> &'static str {
        match self {
            GroupBy::None => "none",
            GroupBy::Name => "name",
            GroupBy::Date => "date",
            GroupBy::Kind => "kind",
            GroupBy::Size => "size",
        }
    }
    pub fn from_key(s: &str) -> GroupBy {
        Self::ALL.iter().map(|g| g.0).find(|g| g.key() == s).unwrap_or(GroupBy::None)
    }
}

/// (order within the grouping, label) of the group an entry belongs to.
fn group_of(e: &Entry, by: GroupBy, today: NaiveDate) -> (u32, String) {
    match by {
        GroupBy::None => (0, String::new()),
        GroupBy::Name => {
            let c = e.name.trim_start_matches('.').chars().next().unwrap_or(' ');
            let u = c.to_ascii_uppercase();
            match u {
                '0'..='9' => (0, "0 - 9".into()),
                'A'..='H' => (1, "A - H".into()),
                'I'..='P' => (2, "I - P".into()),
                'Q'..='Z' => (3, "Q - Z".into()),
                _ if ('\u{4e00}'..='\u{9fff}').contains(&c) => (4, "中文".into()),
                _ => (5, "其他".into()),
            }
        }
        GroupBy::Date => {
            let Some(t) = e.modified else { return (9, "日期未知".into()) };
            let d = chrono::DateTime::<Local>::from(t).date_naive();
            let days = (today - d).num_days();
            let week_start = today - chrono::Duration::days(today.weekday().num_days_from_monday() as i64);
            let last_week_start = week_start - chrono::Duration::days(7);
            let month_start = today.with_day(1).unwrap_or(today);
            let last_month_start = (month_start - chrono::Duration::days(1)).with_day(1).unwrap_or(month_start);
            if days < 0 {
                (0, "将来".into())
            } else if days == 0 {
                (1, "今天".into())
            } else if days == 1 {
                (2, "昨天".into())
            } else if d >= week_start {
                (3, "本周早些时候".into())
            } else if d >= last_week_start {
                (4, "上周".into())
            } else if d >= month_start {
                (5, "本月早些时候".into())
            } else if d >= last_month_start {
                (6, "上个月".into())
            } else if d.year() == today.year() {
                (7, "今年早些时候".into())
            } else {
                (8, "很久以前".into())
            }
        }
        GroupBy::Kind => {
            if e.is_folder() {
                (0, "文件夹".into())
            } else {
                (1, e.kind.clone())
            }
        }
        GroupBy::Size => {
            if e.is_folder() {
                return (0, "文件夹".into());
            }
            const K: u64 = 1024;
            match e.size {
                0 => (1, "空（0 KB）".into()),
                s if s < 16 * K => (2, "微小（0 - 16 KB）".into()),
                s if s < K * K => (3, "小（16 KB - 1 MB）".into()),
                s if s < 128 * K * K => (4, "中（1 - 128 MB）".into()),
                s if s < K * K * K => (5, "大（128 MB - 1 GB）".into()),
                s if s < 4 * K * K * K => (6, "巨大（1 - 4 GB）".into()),
                _ => (7, "超大（> 4 GB）".into()),
            }
        }
    }
}

/// A header row standing for a group.
pub fn header(label: &str, count: usize, collapsed: bool) -> Row {
    let entry = Entry {
        name: format!("{label}（{count}）"),
        path: PathBuf::from(format!("\u{1}group/{label}")),
        is_dir: false,
        is_package: false,
        is_symlink: false,
        hidden: false,
        size: 0,
        modified: None,
        ext: String::new(),
        kind: String::new(),
    };
    Row {
        entry,
        date: String::new(),
        kind: String::new(),
        size: String::new(),
        icon_key: String::new(),
        what: RowWhat::Group { label: label.to_string(), count, collapsed },
    }
}

/// Splits sorted rows into groups (keeping their order inside each group) and adds headers;
/// the rows of collapsed groups are left out.
pub fn group_rows(rows: Vec<Row>, by: GroupBy, collapsed: &HashSet<String>) -> Vec<Row> {
    if by == GroupBy::None || rows.is_empty() {
        return rows;
    }
    let today = Local::now().date_naive();
    let mut map: BTreeMap<(u32, String), Vec<Row>> = BTreeMap::new();
    for r in rows {
        let k = group_of(&r.entry, by, today);
        map.entry(k).or_default().push(r);
    }
    let mut out = Vec::new();
    for ((_, label), items) in map {
        let closed = collapsed.contains(&label);
        out.push(header(&label, items.len(), closed));
        if !closed {
            out.extend(items);
        }
    }
    out
}

/// Adds headers to rows that already come in sections (used by "此电脑").
pub fn sections(parts: Vec<(&str, Vec<Row>)>, collapsed: &HashSet<String>) -> Vec<Row> {
    let mut out = Vec::new();
    for (label, items) in parts {
        if items.is_empty() {
            continue;
        }
        let closed = collapsed.contains(label);
        out.push(header(label, items.len(), closed));
        if !closed {
            out.extend(items);
        }
    }
    out
}
