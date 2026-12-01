//! Right-click and drop-down menus (native NSMenu, built fresh each time they open).

use std::path::PathBuf;
use std::rc::Rc;

use objc2_foundation::NSIndexSet;

use crate::actions::{self, MenuCtx, g};
use crate::browser::{self, Browser, Loc, RowWhat, Side, SortCol, with};
use crate::config;
use crate::kit::Mb;
use crate::volumes::{VolKind, Volume};

pub fn short_app(name: &str) -> String {
    match name {
        "Visual Studio Code" => "VS Code".into(),
        n => n.to_string(),
    }
}

fn menu_ctx(b: &Browser, paths: Vec<PathBuf>) -> MenuCtx {
    let cwd = b.cwd().or_else(|| paths.first().and_then(|p| p.parent().map(|x| x.to_path_buf()))).unwrap_or_else(config::home);
    let dir = if paths.len() == 1 && paths[0].is_dir() && !crate::mac::is_package(&paths[0]) {
        paths[0].clone()
    } else if let Some(par) = paths.first().and_then(|p| p.parent()) {
        par.to_path_buf()
    } else {
        cwd.clone()
    };
    MenuCtx { background: paths.is_empty(), paths, dir, cwd }
}

/// The file table's menu: for the clicked rows, or for the folder itself on empty space.
pub fn table_menu(b: &Rc<Browser>) -> Mb {
    let v = b.v();
    let clicked = v.table.clickedRow();
    if clicked >= 0 && !v.table.isRowSelected(clicked) {
        v.table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(clicked as usize), false);
    }
    if clicked < 0 {
        unsafe { v.table.deselectAll(None) };
        return background_menu(b);
    }
    selection_menu(b)
}

/// The icon views' menu for the item at `clicked` (or the folder itself when -1).
pub fn grid_menu(b: &Rc<Browser>, clicked: isize) -> Mb {
    let gv = &b.v().grid;
    if clicked < 0 {
        gv.setSelectionIndexPaths(&objc2_foundation::NSSet::new());
        return background_menu(b);
    }
    let sel = crate::grid::selected_indices(gv);
    if !sel.contains(&(clicked as usize)) {
        gv.setSelectionIndexPaths(&crate::grid::index_set(&[clicked as usize]));
    }
    selection_menu(b)
}

pub fn view_menu(b: &Rc<Browser>) -> Mb {
    let mut mb = Mb::default();
    view_items(&mut mb, b);
    mb.sep();
    mb.sub("分组依据", Some("square.stack.3d.up"), |mb| group_items(mb));
    let bid = b.id;
    mb.item("全部折叠", Some("chevron.right.2"), None, move || with(bid, |b| browser::fold_all(b, true)));
    mb.item("全部展开", Some("chevron.down.2"), None, move || with(bid, |b| browser::fold_all(b, false)));
    mb.sep();
    let hidden = g(|g| g.cfg.show_hidden);
    mb.item(if hidden { "不显示隐藏的项目" } else { "显示隐藏的项目" }, Some("eye.slash"), Some("⇧⌘."), actions::toggle_hidden);
    mb
}

fn group_items(mb: &mut Mb) {
    let cur = g(|g| g.group);
    for (by, name) in crate::groups::GroupBy::ALL {
        mb.item(name, if by == cur { Some("checkmark") } else { None }, None, move || actions::set_group(by));
    }
}

fn view_items(mb: &mut Mb, b: &Rc<Browser>) {
    let cur = b.d.borrow().mode;
    let bid = b.id;
    for (mode, name, sym, key) in crate::grid::ViewMode::ALL {
        let title = if mode == cur { format!("✓ {name}") } else { name.to_string() };
        mb.item(title, Some(sym), Some(key), move || with(bid, |b| browser::set_mode(b, mode)));
    }
}

fn selection_menu(b: &Rc<Browser>) -> Mb {
    let rows = browser::selected_rows(b);
    if rows.len() == 1 {
        match &rows[0].what {
            RowWhat::Volume(vol) => return volume_menu(b, vol),
            RowWhat::Unmounted(u) => {
                let (id, name) = (u.id.clone(), u.name.clone());
                let mut mb = Mb::default();
                mb.item("装载", Some("externaldrive.badge.plus"), None, move || actions::mount_partition(&id, &name));
                return mb;
            }
            RowWhat::Connect => {
                let mut mb = Mb::default();
                mb.item("连接服务器…", Some("network"), Some("⌘K"), crate::dialogs::connect_server);
                return mb;
            }
            RowWhat::Cloud(c) => return place_menu(b, &c.path, false),
            RowWhat::Group { label, .. } => {
                let bid = b.id;
                let l = label.clone();
                let mut mb = Mb::default();
                mb.item("折叠 / 展开此组", Some("chevron.down"), None, move || with(bid, |b| browser::toggle_group(b, &l)));
                mb.item("全部折叠", Some("chevron.right.2"), None, move || with(bid, |b| browser::fold_all(b, true)));
                mb.item("全部展开", Some("chevron.down.2"), None, move || with(bid, |b| browser::fold_all(b, false)));
                mb.sep();
                mb.sub("分组依据", Some("square.stack.3d.up"), |mb| group_items(mb));
                return mb;
            }
            RowWhat::File => {}
        }
    }
    let paths = browser::selected_paths(b);
    if paths.is_empty() {
        return Mb::default();
    }
    item_menu(b, menu_ctx(b, paths))
}

fn item_menu(b: &Rc<Browser>, mc: MenuCtx) -> Mb {
    let bid = b.id;
    let mut mb = Mb::default();
    let paths = mc.paths.clone();
    let single = paths.len() == 1;
    let first = paths[0].clone();
    let is_folder = single && first.is_dir() && !crate::mac::is_package(&first);
    let ext = first.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();

    mb.item("打开", None, Some("⌘↓"), move || with(bid, browser::open_selection));
    if is_folder {
        let f = first.clone();
        mb.item("在新标签页中打开", Some("plus.square.on.square"), None, move || with(bid, |b| browser::new_tab(b, Loc::Dir(f.clone()))));
    }
    if single && !is_folder {
        let apps = crate::mac::apps_for(&first);
        let f = first.clone();
        mb.sub("打开方式", Some("arrow.up.forward.app"), |mb| {
            for (name, app) in apps {
                let f = f.clone();
                mb.item(name, None, None, move || {
                    let _ = std::process::Command::new("open").arg("-a").arg(&app).arg(&f).spawn();
                });
            }
        });
    }
    let ps = paths.clone();
    mb.item("快速查看", Some("eye"), Some("空格"), move || actions::quick_look(ps.clone()));
    custom_menu(&mut mb, &mc);
    mb.sep();
    let ps = paths.clone();
    mb.item("剪切", Some("scissors"), Some("⌘X"), move || actions::cut_files(ps.clone()));
    let ps = paths.clone();
    mb.item("复制", Some("doc.on.doc"), Some("⌘C"), move || actions::copy_files(ps.clone()));
    if let Some(dest) = browser::other_pane(b).and_then(|o| o.cwd()) {
        let name = crate::mac::display_name(&dest);
        let ps = paths.clone();
        let d = dest.clone();
        mb.item(&format!("复制到另一侧（{name}）"), Some("arrow.right.doc.on.clipboard"), None, move || actions::start_job(crate::fsops::JobKind::Copy, ps.clone(), d.clone()));
        let ps = paths.clone();
        mb.item(&format!("移动到另一侧（{name}）"), Some("arrow.right.square"), None, move || actions::start_job(crate::fsops::JobKind::Move, ps.clone(), dest.clone()));
    }
    if is_folder {
        let f = first.clone();
        if browser::other_pane(b).is_some() {
            mb.item("在另一侧打开", Some("rectangle.righthalf.inset.filled"), None, move || with(bid, |b| {
                if let Some(o) = browser::other_pane(b) {
                    browser::go(&o, Loc::Dir(f.clone()));
                }
            }));
        } else {
            mb.item("在右侧分屏中打开", Some("rectangle.split.2x1"), None, move || with(bid, |b| browser::open_in_split(b, Loc::Dir(f.clone()))));
        }
        let has = !crate::mac::read_files_from_pasteboard().is_empty();
        let f = first.clone();
        mb.item_enabled("粘贴到此文件夹", Some("doc.on.clipboard"), None, has, move || actions::paste_into(f.clone(), false));
    }
    let text = paths.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n");
    mb.item("复制路径", Some("link"), Some("⌥⌘C"), move || actions::copy_text(&text));
    mb.sep();
    if single {
        let f = first.clone();
        mb.item("重命名", Some("pencil"), Some("F2"), move || with(bid, |b| browser::start_rename(b, &f)));
    }
    let ps = paths.clone();
    mb.item("移到废纸篓", Some("trash"), Some("⌘⌫"), move || actions::trash(ps.clone()));
    let ps = paths.clone();
    mb.item("永久删除…", Some("xmark.bin"), Some("⌥⌘⌫"), move || actions::delete_forever(ps.clone()));
    mb.sep();
    let ps = paths.clone();
    mb.item("压缩为 ZIP", Some("archivebox"), None, move || actions::compress(ps.clone()));
    if single && matches!(ext.as_str(), "dmg" | "iso" | "img" | "sparsebundle" | "sparseimage") {
        let f = first.clone();
        mb.item("装载磁盘映像", Some("externaldrive.badge.plus"), None, move || actions::attach_image(&f));
    }
    if is_folder {
        let f = first.clone();
        mb.item("固定到快速访问", Some("pin"), None, move || actions::pin(&f));
    }
    let f = first.clone();
    mb.item("在访达中显示", Some("folder"), None, move || actions::reveal(&f));
    mb.sep();
    mb.item("属性", Some("info.circle"), Some("⌘I"), move || crate::dialogs::properties(paths.clone()));
    mb
}

fn custom_menu(mb: &mut Mb, mc: &MenuCtx) {
    let items = actions::custom_items(mc);
    let has_terminal = g(|g| g.cfg.menu.iter().any(|m| m.action == "terminal"));
    mb.sep();
    let here = mc.dir.clone();
    mb.item("在内置终端中打开", Some("rectangle.bottomthird.inset.filled"), None, move || {
        if let Some(b) = browser::key_browser() {
            crate::terminal::open_at(&b, here.clone());
        }
    });
    if items.is_empty() && has_terminal {
        return;
    }
    if !has_terminal {
        let d = mc.dir.clone();
        mb.item("在此处打开终端", Some("apple.terminal"), None, move || actions::terminal(d.clone()));
    }
    let symbol_of = |action: &str| match action {
        "terminal" => Some("apple.terminal"),
        "editor" => Some("chevron.left.forwardslash.chevron.right"),
        _ => None,
    };
    let mut subs: Vec<String> = vec![];
    for it in &items {
        if !it.submenu.is_empty() {
            if !subs.contains(&it.submenu) {
                subs.push(it.submenu.clone());
            }
            continue;
        }
        if it.separator_before {
            mb.sep();
        }
        let (it2, mc2) = (it.clone(), mc.clone());
        mb.item(it.name.clone(), symbol_of(&it.action), None, move || actions::run_custom(&it2, &mc2));
    }
    for s in subs {
        mb.sub(s.clone(), Some("ellipsis.circle"), |mb| {
            for it in items.iter().filter(|it| it.submenu == s) {
                if it.separator_before {
                    mb.sep();
                }
                let (it2, mc2) = (it.clone(), mc.clone());
                mb.item(it.name.clone(), symbol_of(&it.action), None, move || actions::run_custom(&it2, &mc2));
            }
        });
    }
}

fn background_menu(b: &Rc<Browser>) -> Mb {
    let Some(cwd) = b.cwd() else {
        let mut mb = Mb::default();
        mb.item("连接服务器…", Some("network"), Some("⌘K"), crate::dialogs::connect_server);
        mb.item("刷新", Some("arrow.clockwise"), Some("⌘R"), {
            let bid = b.id;
            move || with(bid, browser::reload)
        });
        return mb;
    };
    let bid = b.id;
    let mc = menu_ctx(b, vec![]);
    let mut mb = Mb::default();
    mb.sub("查看", Some("square.grid.2x2"), |mb| view_items(mb, b));
    mb.sub("排序方式", Some("arrow.up.arrow.down"), |mb| sort_items(mb));
    mb.sub("分组依据", Some("square.stack.3d.up"), |mb| group_items(mb));
    mb.item("刷新", Some("arrow.clockwise"), Some("⌘R"), move || {
        with(bid, |b| {
            b.d.borrow_mut().search = None;
            browser::reload(b)
        })
    });
    mb.sep();
    let has = !crate::mac::read_files_from_pasteboard().is_empty();
    let c = cwd.clone();
    mb.item_enabled("粘贴", Some("doc.on.clipboard"), Some("⌘V"), has, move || actions::paste_into(c.clone(), false));
    let c = cwd.clone();
    mb.item_enabled("移动到这里", Some("arrow.right.doc.on.clipboard"), Some("⌥⌘V"), has, move || actions::paste_into(c.clone(), true));
    mb.sub("新建", Some("plus"), |mb| new_items(mb, bid));
    custom_menu(&mut mb, &mc);
    mb.sep();
    let text = cwd.to_string_lossy().to_string();
    mb.item("复制当前路径", Some("link"), None, move || actions::copy_text(&text));
    let hidden = g(|g| g.cfg.show_hidden);
    mb.item(if hidden { "不显示隐藏的项目" } else { "显示隐藏的项目" }, Some("eye.slash"), Some("⇧⌘."), actions::toggle_hidden);
    let c = cwd.clone();
    mb.item("固定到快速访问", Some("pin"), None, move || actions::pin(&c));
    let c = cwd.clone();
    mb.item("在访达中打开", Some("folder"), None, move || actions::open_path(&c));
    mb.sep();
    mb.item("属性", Some("info.circle"), Some("⌘I"), move || crate::dialogs::properties(vec![cwd.clone()]));
    mb
}

fn new_items(mb: &mut Mb, bid: usize) {
    mb.item("文件夹", Some("folder.badge.plus"), Some("⇧⌘N"), move || with(bid, actions::new_folder));
    mb.item("文本文档", Some("doc.badge.plus"), None, move || with(bid, actions::new_file));
}

pub fn new_menu(b: &Rc<Browser>) -> Mb {
    let bid = b.id;
    let mut mb = Mb::default();
    if b.cwd().is_some() {
        new_items(&mut mb, bid);
        mb.sep();
    }
    mb.item("新标签页", Some("plus.square.on.square"), Some("⌘T"), move || with(bid, |b| browser::new_tab(b, b.loc())));
    mb
}

fn sort_items(mb: &mut Mb) {
    let (cur, asc) = g(|g| g.sort);
    for (col, name) in [(SortCol::Name, "名称"), (SortCol::Date, "修改日期"), (SortCol::Kind, "类型"), (SortCol::Size, "大小")] {
        let t = if cur == col { format!("{name} {}", if asc { "↑" } else { "↓" }) } else { name.to_string() };
        mb.item(t, if cur == col { Some("checkmark") } else { None }, None, move || actions::set_sort(col));
    }
}

pub fn sort_menu() -> Mb {
    let mut mb = Mb::default();
    sort_items(&mut mb);
    mb.sep();
    mb.sub("分组依据", Some("square.stack.3d.up"), |mb| group_items(mb));
    mb
}

fn place_menu(b: &Rc<Browser>, path: &std::path::Path, pinned: bool) -> Mb {
    let bid = b.id;
    let p = path.to_path_buf();
    let mut mb = Mb::default();
    let p1 = p.clone();
    mb.item("打开", None, None, move || with(bid, |b| browser::go(b, Loc::Dir(p1.clone()))));
    let p1 = p.clone();
    mb.item("在新标签页中打开", Some("plus.square.on.square"), None, move || with(bid, |b| browser::new_tab(b, Loc::Dir(p1.clone()))));
    mb.sep();
    let p1 = p.clone();
    mb.item("在此处打开终端", Some("apple.terminal"), None, move || actions::terminal(p1.clone()));
    let ed = g(|g| short_app(&g.cfg.editor));
    let p1 = p.clone();
    mb.item(format!("用 {ed} 打开"), Some("chevron.left.forwardslash.chevron.right"), None, move || actions::editor(vec![p1.clone()]));
    let text = p.to_string_lossy().to_string();
    mb.item("复制路径", Some("link"), None, move || actions::copy_text(&text));
    let p1 = p.clone();
    mb.item("在访达中显示", Some("folder"), None, move || actions::reveal(&p1));
    if pinned {
        mb.sep();
        let p1 = p.clone();
        mb.item("从快速访问取消固定", Some("pin.slash"), None, move || actions::unpin(&p1));
    }
    mb.sep();
    mb.item("属性", Some("info.circle"), Some("⌘I"), move || crate::dialogs::properties(vec![p.clone()]));
    mb
}

fn volume_menu(b: &Rc<Browser>, v: &Volume) -> Mb {
    let bid = b.id;
    let mut mb = Mb::default();
    let p = v.path.clone();
    let p1 = p.clone();
    mb.item("打开", None, None, move || with(bid, |b| browser::go(b, Loc::Dir(p1.clone()))));
    let p1 = p.clone();
    mb.item("在新标签页中打开", Some("plus.square.on.square"), None, move || with(bid, |b| browser::new_tab(b, Loc::Dir(p1.clone()))));
    let p1 = p.clone();
    mb.item("在此处打开终端", Some("apple.terminal"), None, move || actions::terminal(p1.clone()));
    mb.sep();
    if v.ejectable() {
        let label = if v.kind == VolKind::Network { "断开连接" } else { "推出" };
        let v1 = v.clone();
        mb.item(label, Some("eject"), None, move || {
            with(bid, |b| browser::leave_volume(b, &v1.path));
            actions::eject(&v1)
        });
        let v1 = v.clone();
        mb.item("卸载（不推出磁盘）", Some("externaldrive.badge.minus"), None, move || {
            with(bid, |b| browser::leave_volume(b, &v1.path));
            actions::unmount(&v1, false)
        });
        let v1 = v.clone();
        mb.item("强制卸载", Some("exclamationmark.triangle"), None, move || {
            with(bid, |b| browser::leave_volume(b, &v1.path));
            actions::unmount(&v1, true)
        });
        mb.sep();
    }
    let text = p.to_string_lossy().to_string();
    mb.item("复制路径", Some("link"), None, move || actions::copy_text(&text));
    mb.item("属性", Some("info.circle"), Some("⌘I"), move || crate::dialogs::properties(vec![p.clone()]));
    mb
}

/// The sidebar's menu for the row that was right-clicked.
pub fn side_menu(b: &Rc<Browser>, row: isize) -> Mb {
    if row < 0 {
        return Mb::default();
    }
    let item = b.d.borrow().side.get(row as usize).cloned();
    match item {
        Some(Side::Place { path, pinned, .. }) => place_menu(b, &path, pinned),
        Some(Side::Volume(v)) => volume_menu(b, &v),
        Some(Side::Unmounted(u)) => {
            let mut mb = Mb::default();
            mb.item("装载", Some("externaldrive.badge.plus"), None, move || actions::mount_partition(&u.id, &u.name));
            mb
        }
        Some(Side::ThisPc) => {
            let bid = b.id;
            let mut mb = Mb::default();
            mb.item("打开", None, None, move || with(bid, |b| browser::go(b, Loc::ThisPc)));
            mb.item("连接服务器…", Some("network"), Some("⌘K"), crate::dialogs::connect_server);
            mb
        }
        Some(Side::Connect) => {
            let mut mb = Mb::default();
            mb.item("连接服务器…", Some("network"), Some("⌘K"), crate::dialogs::connect_server);
            mb
        }
        _ => Mb::default(),
    }
}
