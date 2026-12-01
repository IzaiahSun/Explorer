//! One browser window (or tab): the native AppKit views and what they show.

use std::cell::{Cell, OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Instant, SystemTime};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBox, NSBoxType, NSButton, NSColor, NSControl, NSControlTextEditingDelegate, NSDragOperation,
    NSDraggingInfo, NSEvent, NSEventModifierFlags, NSFont, NSImageView, NSLayoutAttribute, NSMenu, NSMenuDelegate,
    NSPasteboardTypeFileURL, NSPasteboardWriting, NSPathControl, NSPathStyle, NSProgressIndicator, NSProgressIndicatorStyle,
    NSScrollView, NSSearchField, NSSearchFieldDelegate, NSSegmentedControl, NSSegmentSwitchTracking, NSSplitViewController,
    NSSplitViewItem, NSStackView, NSStackViewGravity, NSTableCellView, NSTableColumn, NSTableView, NSTableViewColumnAutoresizingStyle,
    NSTableViewDataSource, NSTableViewDelegate, NSTableViewDropOperation, NSTableViewSelectionHighlightStyle, NSTableViewStyle,
    NSTextField, NSTextFieldDelegate, NSTextView, NSTitlebarAccessoryViewController, NSUserInterfaceLayoutOrientation, NSView,
    NSViewController, NSWindow, NSWindowDelegate, NSWindowStyleMask, NSWindowTabbingMode, NSBackingStoreType,
    NSWindowOrderingMode, NSTextAlignment, NSUserInterfaceItemIdentification,
};
use objc2_foundation::{NSArray, NSIndexPath, NSIndexSet, NSMutableIndexSet, NSNotification, NSSet, NSSortDescriptor, NSString, NSURL};
use objc2_app_kit::{NSCollectionView, NSCollectionViewDataSource, NSCollectionViewDelegate, NSCollectionViewDelegateFlowLayout, NSCollectionViewDropOperation, NSCollectionViewItem, NSCollectionViewLayout};
use std::ptr::NonNull;
use crate::grid::{self, Grid, ViewMode};

use crate::actions::{self, g};
use crate::config;
use crate::fsops::{self, Entry};
use crate::kit::{self, mtm, ns, rect};
use crate::search::Search;
use crate::volumes::{CloudDrive, Unmounted, VolKind, Volume};

#[derive(Debug, Clone, PartialEq)]
pub struct SearchSpec {
    pub query: String,
    pub scope: Option<PathBuf>,
    pub content: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Loc {
    Dir(PathBuf),
    ThisPc,
    Search(SearchSpec),
}

impl Loc {
    pub fn dir(&self) -> Option<&Path> {
        match self {
            Loc::Dir(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortCol {
    Name,
    Date,
    Kind,
    Size,
}

/// One line of the file table.
#[derive(Clone)]
pub struct Row {
    pub entry: Entry,
    pub date: String,
    pub kind: String,
    pub size: String,
    pub icon_key: String,
    pub what: RowWhat,
}

#[derive(Clone)]
pub enum RowWhat {
    File,
    Volume(Volume),
    Cloud(CloudDrive),
    Unmounted(Unmounted),
    Connect,
    /// A group header (see "分组依据").
    Group { label: String, count: usize, collapsed: bool },
}

#[derive(Clone)]
pub enum Side {
    Header(String),
    Place { title: String, path: PathBuf, symbol: &'static str, pinned: bool },
    ThisPc,
    Volume(Volume),
    Unmounted(Unmounted),
    Connect,
    Note(String),
}

pub struct Views {
    pub window: Retained<NSWindow>,
    pub table: Retained<FileTable>,
    pub side: Retained<NSTableView>,
    pub path: Retained<NSPathControl>,
    pub addr: Retained<NSTextField>,
    pub search: Retained<NSSearchField>,
    pub status: Retained<NSTextField>,
    pub scope_seg: Retained<NSSegmentedControl>,
    pub match_seg: Retained<NSSegmentedControl>,
    pub search_box: Retained<NSStackView>,
    pub progress: Retained<NSProgressIndicator>,
    pub job_label: Retained<NSTextField>,
    pub job_box: Retained<NSStackView>,
    pub back: Retained<NSButton>,
    pub fwd: Retained<NSButton>,
    pub up: Retained<NSButton>,
    pub table_menu: Retained<NSMenu>,
    pub side_menu: Retained<NSMenu>,
    pub delegate: Retained<Delegate>,
    pub grid: Retained<Grid>,
    pub grid_menu: Retained<NSMenu>,
    pub grid_scroll: Retained<NSScrollView>,
    pub table_scroll: Retained<NSScrollView>,
    pub view_seg: Retained<NSSegmentedControl>,
    pub pane: Retained<NSView>,
    pub accent: Retained<NSBox>,
}

pub struct Data {
    pub loc: Loc,
    pub back: Vec<Loc>,
    pub fwd: Vec<Loc>,
    pub rows: Vec<Row>,
    pub side: Vec<Side>,
    pub error: Option<String>,
    pub dir_mtime: Option<SystemTime>,
    pub search: Option<Search>,
    pub renaming: Option<(PathBuf, String)>,
    pub status_msg: Option<(String, bool, Instant)>,
    /// Bumped by every load; a background load whose number is stale is thrown away.
    pub load_gen: u64,
    /// A folder is being read in the background.
    pub loading: bool,
    /// What each part of the path bar points to (None = "此电脑").
    pub crumbs: Vec<Option<PathBuf>>,
    pub mode: ViewMode,
    /// Groups the person folded away.
    pub collapsed: std::collections::HashSet<String>,
}

pub struct Browser {
    pub id: usize,
    pub v: OnceCell<Views>,
    pub d: RefCell<Data>,
    /// Set while the code (not the person) changes the sidebar selection.
    pub syncing: Cell<bool>,
    /// Bumped by each keyboard move in the sidebar (only the last one opens a folder).
    pub side_gen: Cell<u64>,
}

impl Browser {
    pub fn v(&self) -> &Views {
        self.v.get().expect("views are built")
    }
    pub fn loc(&self) -> Loc {
        self.d.borrow().loc.clone()
    }
    pub fn cwd(&self) -> Option<PathBuf> {
        self.d.borrow().loc.dir().map(|p| p.to_path_buf())
    }
}

thread_local! {
    pub static BROWSERS: RefCell<Vec<Rc<Browser>>> = const { RefCell::new(Vec::new()) };
    static NEXT_ID: Cell<usize> = const { Cell::new(1) };
}

pub fn browser(id: usize) -> Option<Rc<Browser>> {
    BROWSERS.with(|b| b.borrow().iter().find(|x| x.id == id).cloned())
}

pub fn all_browsers() -> Vec<Rc<Browser>> {
    BROWSERS.with(|b| b.borrow().clone())
}

/// The browser in the key window (or the first one).
pub fn key_browser() -> Option<Rc<Browser>> {
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm());
    let key = app.keyWindow().map(|w| Retained::as_ptr(&w) as usize);
    let all = all_browsers();
    key.and_then(|k| all.iter().find(|b| b.v.get().map(|v| Retained::as_ptr(&v.window) as usize) == Some(k)).cloned())
        .or_else(|| all.first().cloned())
        .and_then(|b| active_of(b.id))
}

pub fn by_window(w: Option<Retained<NSWindow>>) -> Option<Rc<Browser>> {
    let k = Retained::as_ptr(&w?) as usize;
    let b = all_browsers().into_iter().find(|b| b.v.get().map(|v| Retained::as_ptr(&v.window) as usize) == Some(k))?;
    active_of(b.id)
}

/// The pane a file list or icon view belongs to.
pub fn by_view(view: &NSView) -> Option<Rc<Browser>> {
    let k = view as *const NSView as usize;
    all_browsers().into_iter().find(|b| {
        b.v.get()
            .map(|v| Retained::as_ptr(&v.table) as *const NSView as usize == k || Retained::as_ptr(&v.grid) as *const NSView as usize == k)
            .unwrap_or(false)
    })
}

/// Tab moves between the two panes of a split window.
pub fn switch_pane(b: &Rc<Browser>) -> bool {
    match other_pane(b) {
        Some(o) => {
            set_active(&o);
            focus_files(&o);
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// The file table: a native table view that also answers Return, Space, Backspace and F2.

define_class!(
    #[unsafe(super(NSTableView, NSControl, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXFileTable"]
    pub struct FileTable;

    impl FileTable {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            let flags = event.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let opt = flags.contains(NSEventModifierFlags::Option);
            let b = by_view(self);
            if let Some(b) = b {
                match code {
                    48 if !cmd && !opt && !flags.contains(NSEventModifierFlags::Control) => {
                        if switch_pane(&b) {
                            return;
                        }
                    }
                    36 | 76 if !cmd => return open_selection(&b),
                    49 if !cmd => return actions::quick_look(selected_paths(&b)),
                    51 if !cmd && !opt => return go_up(&b),
                    120 => return start_rename_selected(&b),
                    125 if cmd => return open_selection(&b),
                    _ => {}
                }
            }
            unsafe {
                let _: () = msg_send![super(self), keyDown: event];
            }
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first(&self) -> bool {
            let ok: bool = unsafe { msg_send![super(self), becomeFirstResponder] };
            if ok {
                if let Some(b) = by_view(self) {
                    set_active(&b);
                }
            }
            ok
        }

        #[unsafe(method(acceptsPreviewPanelControl:))]
        fn accepts_preview(&self, _panel: Option<&objc2_quick_look_ui::QLPreviewPanel>) -> bool {
            crate::preview::accepts()
        }

        #[unsafe(method(beginPreviewPanelControl:))]
        fn begin_preview(&self, panel: &objc2_quick_look_ui::QLPreviewPanel) {
            crate::preview::begin(panel);
        }

        #[unsafe(method(endPreviewPanelControl:))]
        fn end_preview(&self, panel: &objc2_quick_look_ui::QLPreviewPanel) {
            crate::preview::end(panel);
        }
    }
);

// ---------------------------------------------------------------------------
// A pane's address row: the search box gives way to the path when the pane is narrow.

define_class!(
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXNavRow"]
    pub struct NavRow;

    impl NavRow {
        #[unsafe(method(resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, _old: objc2_foundation::NSSize) {
            layout_nav(self);
        }
    }
);

/// Buttons, address box, copy button and search field, laid out for the row's width.
fn layout_nav(nav: &NSView) {
    let views = nav.subviews();
    if views.len() < 7 {
        return;
    }
    let w = nav.frame().size.width;
    // In a narrow (split) pane the refresh and copy buttons step aside for the path.
    let narrow = w < 560.0;
    let search_w = if narrow { (w * 0.26).clamp(100.0, 160.0) } else { (w * 0.3).clamp(120.0, 240.0) };
    let x = 10.0 + if narrow { 3.0 } else { 4.0 } * 32.0;
    views.objectAtIndex(3).setHidden(narrow);
    views.objectAtIndex(5).setHidden(narrow);
    let copy_w = if narrow { 0.0 } else { 36.0 };
    let addr_w = (w - x - 6.0 - search_w - 16.0 - copy_w).max(60.0);
    views.objectAtIndex(4).setFrame(rect(x + 6.0, 6.0, addr_w, 28.0));
    views.objectAtIndex(5).setFrame(rect(x + 6.0 + addr_w + 4.0, 6.0, 30.0, 28.0));
    views.objectAtIndex(6).setFrame(rect(w - search_w - 10.0, 6.0, search_w, 28.0));
}

// ---------------------------------------------------------------------------
// Sidebar rows: always the quiet gray highlight, focused or not (like Finder's sidebar).

define_class!(
    #[unsafe(super(objc2_app_kit::NSTableRowView, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXSideRowView"]
    pub struct SideRowView;

    impl SideRowView {
        #[unsafe(method(isEmphasized))]
        fn is_emphasized(&self) -> bool {
            false
        }

        #[unsafe(method(setEmphasized:))]
        fn set_emphasized(&self, _emphasized: bool) {}

        // A soft gray rounded highlight, the same whether or not the window or sidebar is focused.
        #[unsafe(method(drawSelectionInRect:))]
        fn draw_selection(&self, _dirty: objc2_foundation::NSRect) {
            let b = self.bounds();
            let r = rect(b.origin.x, b.origin.y + 1.0, b.size.width.max(0.0), (b.size.height - 2.0).max(0.0));
            let path = objc2_app_kit::NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, 6.0, 6.0);
            NSColor::labelColor().colorWithAlphaComponent(0.1).setFill();
            path.fill();
        }
    }
);

define_class!(
    #[unsafe(super(NSTableView, NSControl, NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXSideTable"]
    pub struct SideTable;

    impl SideTable {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            false
        }
    }
);

pub fn side_row_view() -> Retained<objc2_app_kit::NSTableRowView> {
    let this = SideRowView::alloc(mtm()).set_ivars(());
    let v: Retained<SideRowView> = unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, 200.0, 26.0)] };
    Retained::into_super(v)
}

// ---------------------------------------------------------------------------
// The delegate of every view in one window.

pub struct DelegateIvars {
    id: usize,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXBrowserDelegate"]
    #[ivars = DelegateIvars]
    pub struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSTableViewDataSource for Delegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, tv: &NSTableView) -> isize {
            let Some(b) = self.b() else { return 0 };
            let d = b.d.borrow();
            if self.is_side(tv) { d.side.len() as isize } else { d.rows.len() as isize }
        }

        #[unsafe(method(tableView:sortDescriptorsDidChange:))]
        fn sort_changed(&self, tv: &NSTableView, _old: &NSArray<NSSortDescriptor>) {
            if self.is_side(tv) {
                return;
            }
            if let Some(sd) = tv.sortDescriptors().firstObject() {
                let key = sd.key().map(|k| k.to_string()).unwrap_or_default();
                let col = match key.as_str() {
                    "date" => SortCol::Date,
                    "kind" => SortCol::Kind,
                    "size" => SortCol::Size,
                    _ => SortCol::Name,
                };
                let asc = sd.ascending();
                g(|g| g.sort = (col, asc));
                for b in all_browsers() {
                    resort(&b);
                }
            }
        }

        #[unsafe(method_id(tableView:pasteboardWriterForRow:))]
        fn writer_for_row(&self, tv: &NSTableView, row: isize) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            (|| -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
                let b = self.b()?;
                let path = if self.is_side(tv) {
                    None
                } else {
                    b.d.borrow().rows.get(row as usize).filter(|r| matches!(r.what, RowWhat::File | RowWhat::Volume(_) | RowWhat::Cloud(_))).map(|r| r.entry.path.clone())
                }?;
                let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
                Some(ProtocolObject::from_retained(url))
            })()
        }

        #[unsafe(method(tableView:validateDrop:proposedRow:proposedDropOperation:))]
        fn validate_drop(&self, tv: &NSTableView, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize, op: NSTableViewDropOperation) -> NSDragOperation {
            (|| -> NSDragOperation {
                let Some(b) = self.b() else { return NSDragOperation::None };
                let paths = crate::mac::files_from_pasteboard(&info.draggingPasteboard());
                if paths.is_empty() {
                    return NSDragOperation::None;
                }
                let target = self.drop_target(&b, tv, row, op);
                let Some(target) = target else { return NSDragOperation::None };
                if paths.iter().all(|p| p.parent() == Some(target.as_path()) || *p == target) {
                    return NSDragOperation::None;
                }
                drag_operation(info.draggingSourceOperationMask(), &paths, &target)
            })()
        }

        #[unsafe(method(tableView:acceptDrop:row:dropOperation:))]
        fn accept_drop(&self, tv: &NSTableView, info: &ProtocolObject<dyn NSDraggingInfo>, row: isize, op: NSTableViewDropOperation) -> bool {
            (|| -> bool {
                let Some(b) = self.b() else { return false };
                let paths = crate::mac::files_from_pasteboard(&info.draggingPasteboard());
                let Some(target) = self.drop_target_existing(&b, tv, row, op) else { return false };
                let opn = drag_operation(info.draggingSourceOperationMask(), &paths, &target);
                if opn == NSDragOperation::None {
                    return false;
                }
                let kind = if opn == NSDragOperation::Copy { fsops::JobKind::Copy } else { fsops::JobKind::Move };
                let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.parent() != Some(target.as_path()) && *p != target).collect();
                actions::start_job(kind, paths, target);
                true
            })()
        }
    }

    unsafe impl NSTableViewDelegate for Delegate {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(&self, tv: &NSTableView, col: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSView>> {
            (|| -> Option<Retained<NSView>> {
                let b = self.b()?;
                if self.is_side(tv) {
                    return side_cell(&b, tv, row as usize);
                }
                let ident = col.map(|c| c.identifier().to_string()).unwrap_or_default();
                file_cell(&b, tv, &ident, row as usize)
            })()
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view_for(&self, tv: &NSTableView, _row: isize) -> Option<Retained<objc2_app_kit::NSTableRowView>> {
            if self.is_side(tv) { Some(side_row_view()) } else { None }
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height_of_row(&self, tv: &NSTableView, row: isize) -> f64 {
            if !self.is_side(tv) {
                return ROW_H;
            }
            let tall = self.b().map(|b| matches!(b.d.borrow().side.get(row as usize), Some(Side::Volume(_)))).unwrap_or(false);
            if tall { 34.0 } else { 26.0 }
        }

        #[unsafe(method(tableView:isGroupRow:))]
        fn is_group_row(&self, tv: &NSTableView, row: isize) -> bool {
            (|| -> bool {
                let Some(b) = self.b() else { return false };
                if !self.is_side(tv) {
                    return matches!(b.d.borrow().rows.get(row as usize).map(|r| &r.what), Some(RowWhat::Group { .. }));
                }
                matches!(b.d.borrow().side.get(row as usize), Some(Side::Header(_)))
            })()
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, tv: &NSTableView, row: isize) -> bool {
            (|| -> bool {
                if !self.is_side(tv) {
                    let Some(b) = self.b() else { return false };
                    let label = match b.d.borrow().rows.get(row as usize).map(|r| r.what.clone()) {
                        Some(RowWhat::Group { label, .. }) => label,
                        _ => return true,
                    };
                    // Clicking a group header folds it (keyboard moves just skip it).
                    if mouse_click_now() {
                        let id = b.id;
                        kit::defer(move || with(id, |b| toggle_group(b, &label)));
                    }
                    return false;
                }
                let Some(b) = self.b() else { return false };
                !matches!(b.d.borrow().side.get(row as usize), Some(Side::Header(_)) | Some(Side::Note(_)) | None)
            })()
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, n: &NSNotification) {
            let Some(b) = self.b() else { return };
            let obj = n.object().map(|o| Retained::as_ptr(&o) as usize).unwrap_or(0);
            if obj == Retained::as_ptr(&b.v().side) as usize {
                if !b.syncing.get() {
                    side_clicked(&b);
                }
            } else {
                update_status(&b);
            }
        }

        #[unsafe(method_id(tableView:typeSelectStringForTableColumn:row:))]
        fn type_select(&self, tv: &NSTableView, col: Option<&NSTableColumn>, row: isize) -> Option<Retained<NSString>> {
            (|| -> Option<Retained<NSString>> {
                if self.is_side(tv) || col.map(|c| c.identifier().to_string()) != Some("name".into()) {
                    return None;
                }
                let b = self.b()?;
                let name = b.d.borrow().rows.get(row as usize).filter(|r| !matches!(r.what, RowWhat::Group { .. })).map(|r| r.entry.name.clone())?;
                Some(ns(&name))
            })()
        }
    }

    unsafe impl NSCollectionViewDataSource for Delegate {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn cv_count(&self, _cv: &NSCollectionView, _section: isize) -> isize {
            self.b().map(|b| b.d.borrow().rows.len() as isize).unwrap_or(0)
        }

        #[unsafe(method_id(collectionView:itemForRepresentedObjectAtIndexPath:))]
        fn cv_item(&self, cv: &NSCollectionView, ip: &NSIndexPath) -> Retained<NSCollectionViewItem> {
            grid::item_for(self.b(), cv, ip)
        }
    }

    unsafe impl NSCollectionViewDelegateFlowLayout for Delegate {
        #[unsafe(method(collectionView:layout:sizeForItemAtIndexPath:))]
        fn cv_size(&self, cv: &NSCollectionView, _layout: &NSCollectionViewLayout, ip: &NSIndexPath) -> objc2_foundation::NSSize {
            match self.b() {
                Some(b) => grid::size_for(&b, cv, ip.indexAtPosition(1)),
                None => objc2_foundation::NSSize::new(100.0, 100.0),
            }
        }
    }

    unsafe impl NSCollectionViewDelegate for Delegate {
        #[unsafe(method_id(collectionView:shouldSelectItemsAtIndexPaths:))]
        fn cv_should_select(&self, _cv: &NSCollectionView, ips: &NSSet<NSIndexPath>) -> Retained<NSSet<NSIndexPath>> {
            self.grid_selectable(ips)
        }

        #[unsafe(method(collectionView:didSelectItemsAtIndexPaths:))]
        fn cv_did_select(&self, _cv: &NSCollectionView, _ips: &NSSet<NSIndexPath>) {
            if let Some(b) = self.b() {
                update_status(&b);
            }
        }

        #[unsafe(method(collectionView:didDeselectItemsAtIndexPaths:))]
        fn cv_did_deselect(&self, _cv: &NSCollectionView, _ips: &NSSet<NSIndexPath>) {
            if let Some(b) = self.b() {
                update_status(&b);
            }
        }

        #[unsafe(method(collectionView:canDragItemsAtIndexPaths:withEvent:))]
        fn cv_can_drag(&self, _cv: &NSCollectionView, _ips: &NSSet<NSIndexPath>, _e: &NSEvent) -> bool {
            true
        }

        #[unsafe(method_id(collectionView:pasteboardWriterForItemAtIndexPath:))]
        fn cv_writer(&self, _cv: &NSCollectionView, ip: &NSIndexPath) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
            self.writer_for_index(ip.indexAtPosition(1))
        }

        #[unsafe(method(collectionView:validateDrop:proposedIndexPath:dropOperation:))]
        fn cv_validate_drop(
            &self,
            _cv: &NSCollectionView,
            info: &ProtocolObject<dyn NSDraggingInfo>,
            ip: NonNull<NonNull<NSIndexPath>>,
            op: NonNull<NSCollectionViewDropOperation>,
        ) -> NSDragOperation {
            let idx = unsafe { ip.as_ref().as_ref() }.indexAtPosition(1);
            let on = unsafe { *op.as_ptr() } == NSCollectionViewDropOperation::On;
            self.grid_drop(info, idx, on, false)
        }

        #[unsafe(method(collectionView:acceptDrop:indexPath:dropOperation:))]
        fn cv_accept_drop(&self, _cv: &NSCollectionView, info: &ProtocolObject<dyn NSDraggingInfo>, ip: &NSIndexPath, op: NSCollectionViewDropOperation) -> bool {
            self.grid_drop(info, ip.indexAtPosition(1), op == NSCollectionViewDropOperation::On, true) != NSDragOperation::None
        }
    }

    unsafe impl NSMenuDelegate for Delegate {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            let Some(b) = self.b() else { return };
            if Retained::as_ptr(&b.v().side_menu) as usize == menu as *const NSMenu as usize {
                let row = b.v().side.clickedRow();
                let act = active_of(b.id).unwrap_or(b.clone());
                let mb = crate::menus::side_menu(&act, row);
                kit::fill_menu(menu, mb);
            } else {
                let mb = crate::menus::table_menu(&b);
                kit::fill_menu(menu, mb);
            }
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {
        #[unsafe(method(controlTextDidEndEditing:))]
        fn text_did_end(&self, n: &NSNotification) {
            let Some(b) = self.b() else { return };
            let obj = n.object().map(|o| Retained::as_ptr(&o) as usize).unwrap_or(0);
            if obj == Retained::as_ptr(&b.v().addr) as usize {
                end_address_edit(&b);
                return;
            }
            if obj == Retained::as_ptr(&b.v().search) as usize {
                return;
            }
            // The name field of the row being renamed.
            if b.d.borrow().renaming.is_some() {
                let text: String = n
                    .object()
                    .map(|o| unsafe { msg_send![&*o, stringValue] })
                    .map(|s: Retained<NSString>| s.to_string())
                    .unwrap_or_default();
                commit_rename(&b, Some(text));
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn do_command(&self, control: &NSControl, _tv: &NSTextView, cmd: Sel) -> bool {
            (|| -> bool {
                let Some(b) = self.b() else { return false };
                let is_addr = control as *const NSControl as usize == Retained::as_ptr(&b.v().addr) as usize;
                if is_addr {
                    if cmd == sel!(insertNewline:) {
                        let text = b.v().addr.stringValue().to_string();
                        end_address_edit(&b);
                        navigate_text(&b, &text);
                        return true;
                    }
                    if cmd == sel!(cancelOperation:) {
                        end_address_edit(&b);
                        return true;
                    }
                    if cmd == sel!(insertTab:) {
                        complete_address(&b);
                        return true;
                    }
                    return false;
                }
                let is_search = control as *const NSControl as usize == Retained::as_ptr(&b.v().search) as usize;
                if is_search {
                    return false;
                }
                if cmd == sel!(cancelOperation:) && b.d.borrow().renaming.is_some() {
                    commit_rename(&b, None);
                    return true;
                }
                false
            })()
        }
    }

    unsafe impl NSTextFieldDelegate for Delegate {}
    unsafe impl NSSearchFieldDelegate for Delegate {}

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, n: &NSNotification) {
            if let Some(w) = n.object().and_then(|o| o.downcast::<NSWindow>().ok()) {
                crate::terminal::window_closed(&w);
            }
            let id = self.ivars().id;
            let k = browser(id).and_then(|b| b.v.get().map(|v| win_key(&v.window)));
            let panes = WINDOWS.with(|ws| {
                let mut ws = ws.borrow_mut();
                let panes = ws.iter().find(|w| Some(win_key(&w.window)) == k).map(|w| w.panes.clone()).unwrap_or_default();
                ws.retain(|w| Some(win_key(&w.window)) != k);
                panes
            });
            BROWSERS.with(|bs| bs.borrow_mut().retain(|b| b.id != id && !panes.contains(&b.id)));
        }
    }

    // Menu-bar commands reach the key window's delegate through the responder chain.
    impl Delegate {
        #[unsafe(method(rowDoubleClicked:))]
        fn row_double_clicked(&self, _s: Option<&AnyObject>) {
            let Some(b) = self.b() else { return };
            if b.v().table.clickedRow() >= 0 {
                open_selection(&b);
            }
        }
        #[unsafe(method(newWindowForTab:))]
        fn new_window_for_tab(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                new_tab(&b, b.loc());
            }
        }
        #[unsafe(method(copy:))]
        fn copy(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::copy_files(selected_paths(&b));
            }
        }
        #[unsafe(method(cut:))]
        fn cut(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::cut_files(selected_paths(&b));
            }
        }
        #[unsafe(method(paste:))]
        fn paste(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                if let Some(c) = b.cwd() {
                    actions::paste_into(c, false);
                }
            }
        }
        #[unsafe(method(pasteMove:))]
        fn paste_move(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                if let Some(c) = b.cwd() {
                    actions::paste_into(c, true);
                }
            }
        }
        #[unsafe(method(moveToTrash:))]
        fn move_to_trash(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::trash(selected_paths(&b));
            }
        }
        #[unsafe(method(deleteForever:))]
        fn delete_forever(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::delete_forever(selected_paths(&b));
            }
        }
        #[unsafe(method(renameItem:))]
        fn rename_item(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                start_rename_selected(&b);
            }
        }
        #[unsafe(method(getInfo:))]
        fn get_info(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                let mut ps = selected_paths(&b);
                if ps.is_empty() {
                    ps.extend(b.cwd());
                }
                crate::dialogs::properties(ps);
            }
        }
        #[unsafe(method(openItem:))]
        fn open_item(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                open_selection(&b);
            }
        }
        #[unsafe(method(copyPath:))]
        fn copy_path(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                let ps = selected_paths(&b);
                let text = if ps.is_empty() {
                    b.cwd().map(|c| c.to_string_lossy().to_string()).unwrap_or_default()
                } else {
                    ps.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>().join("\n")
                };
                actions::copy_text(&text);
            }
        }
        #[unsafe(method(quickLook:))]
        fn quick_look(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::quick_look(selected_paths(&b));
            }
        }
        #[unsafe(method(goBack:))]
        fn go_back_action(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go_back(&b);
            }
        }
        #[unsafe(method(goForward:))]
        fn go_forward_action(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go_forward(&b);
            }
        }
        #[unsafe(method(goUp:))]
        fn go_up_action(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go_up(&b);
            }
        }
        #[unsafe(method(focusAddress:))]
        fn focus_address(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                begin_address_edit(&b);
            }
        }
        #[unsafe(method(focusSearch:))]
        fn focus_search(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                b.v().window.makeFirstResponder(Some(&b.v().search));
            }
        }
        #[unsafe(method(refresh:))]
        fn refresh(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                b.d.borrow_mut().search = None;
                reload(&b);
            }
        }
        #[unsafe(method(newFolder:))]
        fn new_folder(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::new_folder(&b);
            }
        }
        #[unsafe(method(newTextFile:))]
        fn new_text_file(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::new_file(&b);
            }
        }
        #[unsafe(method(openTerminal:))]
        fn open_terminal(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::terminal(tool_dir(&b));
            }
        }
        #[unsafe(method(openEditor:))]
        fn open_editor(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                let mut ps = selected_paths(&b);
                if ps.is_empty() {
                    ps.extend(b.cwd());
                }
                actions::editor(ps);
            }
        }
        #[unsafe(method(goThisPc:))]
        fn go_this_pc(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go(&b, Loc::ThisPc);
            }
        }
        #[unsafe(method(goHome:))]
        fn go_home(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go(&b, Loc::Dir(config::home()));
            }
        }
        #[unsafe(method(goDownloads:))]
        fn go_downloads(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                go(&b, Loc::Dir(config::home().join("Downloads")));
            }
        }
        #[unsafe(method(compressItems:))]
        fn compress_items(&self, _s: Option<&AnyObject>) {
            if let Some(b) = self.act() {
                actions::compress(selected_paths(&b));
            }
        }
    }
);

impl Delegate {
    /// Leaves group headers out of a proposed selection; a click on one folds it.
    fn grid_selectable(&self, ips: &NSSet<NSIndexPath>) -> Retained<NSSet<NSIndexPath>> {
        let Some(b) = self.b() else { return NSSet::new() };
        let all: Vec<usize> = ips.allObjects().iter().map(|ip| ip.indexAtPosition(1)).collect();
        let mut keep = vec![];
        let mut header: Option<String> = None;
        for i in &all {
            match b.d.borrow().rows.get(*i).map(|r| r.what.clone()) {
                Some(RowWhat::Group { label, .. }) => header = Some(label),
                Some(_) => keep.push(*i),
                None => {}
            }
        }
        if let (Some(label), 1) = (header, all.len()) {
            if mouse_click_now() {
                let id = b.id;
                kit::defer(move || with(id, |b| toggle_group(b, &label)));
            }
        }
        grid::index_set(&keep)
    }

    fn writer_for_index(&self, i: usize) -> Option<Retained<ProtocolObject<dyn NSPasteboardWriting>>> {
        let b = self.b()?;
        let path = b.d.borrow().rows.get(i).filter(|r| matches!(r.what, RowWhat::File | RowWhat::Volume(_) | RowWhat::Cloud(_))).map(|r| r.entry.path.clone())?;
        let url = NSURL::fileURLWithPath(&ns(&path.to_string_lossy()));
        Some(ProtocolObject::from_retained(url))
    }

    /// Drop on the icon view: onto a folder item, else into the current folder.
    fn grid_drop(&self, info: &ProtocolObject<dyn NSDraggingInfo>, idx: usize, on: bool, accept: bool) -> NSDragOperation {
        let Some(b) = self.b() else { return NSDragOperation::None };
        let paths = crate::mac::files_from_pasteboard(&info.draggingPasteboard());
        if paths.is_empty() {
            return NSDragOperation::None;
        }
        let folder = if on { b.d.borrow().rows.get(idx).filter(|r| row_is_folder(r)).map(|r| r.entry.path.clone()) } else { None };
        let Some(target) = folder.or_else(|| b.cwd()) else { return NSDragOperation::None };
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.parent() != Some(target.as_path()) && *p != target).collect();
        if paths.is_empty() {
            return NSDragOperation::None;
        }
        let opn = drag_operation(info.draggingSourceOperationMask(), &paths, &target);
        if accept && opn != NSDragOperation::None {
            let kind = if opn == NSDragOperation::Copy { fsops::JobKind::Copy } else { fsops::JobKind::Move };
            actions::start_job(kind, paths, target);
        }
        opn
    }

    fn new(id: usize) -> Retained<Self> {
        let this = Self::alloc(mtm()).set_ivars(DelegateIvars { id });
        unsafe { msg_send![super(this), init] }
    }

    fn b(&self) -> Option<Rc<Browser>> {
        let b = browser(self.ivars().id)?;
        b.v.get()?;
        Some(b)
    }

    /// The pane the person is working in (window-level commands act on it).
    fn act(&self) -> Option<Rc<Browser>> {
        let b = active_of(self.ivars().id)?;
        b.v.get()?;
        Some(b)
    }

    fn is_side(&self, tv: &NSTableView) -> bool {
        self.b().map(|b| Retained::as_ptr(&b.v().side) as usize == tv as *const NSTableView as usize).unwrap_or(false)
    }

    /// Where a drop would land, re-aiming the table at "the whole folder" when not over a folder row.
    fn drop_target(&self, b: &Browser, tv: &NSTableView, row: isize, op: NSTableViewDropOperation) -> Option<PathBuf> {
        if self.is_side(tv) {
            if op != NSTableViewDropOperation::On {
                return None;
            }
            return side_path(b, row as usize);
        }
        if op == NSTableViewDropOperation::On && row >= 0 {
            let folder = b.d.borrow().rows.get(row as usize).filter(|r| row_is_folder(r)).map(|r| r.entry.path.clone());
            if folder.is_some() {
                return folder;
            }
        }
        let cwd = b.cwd()?;
        tv.setDropRow_dropOperation(-1, NSTableViewDropOperation::On);
        Some(cwd)
    }

    fn drop_target_existing(&self, b: &Browser, tv: &NSTableView, row: isize, op: NSTableViewDropOperation) -> Option<PathBuf> {
        if self.is_side(tv) {
            return side_path(b, row as usize);
        }
        if row >= 0 && op == NSTableViewDropOperation::On {
            let folder = b.d.borrow().rows.get(row as usize).filter(|r| row_is_folder(r)).map(|r| r.entry.path.clone());
            if folder.is_some() {
                return folder;
            }
        }
        b.cwd()
    }
}

fn side_path(b: &Browser, row: usize) -> Option<PathBuf> {
    match b.d.borrow().side.get(row)? {
        Side::Place { path, .. } => Some(path.clone()),
        Side::Volume(v) => Some(v.path.clone()),
        _ => None,
    }
}

fn row_is_folder(r: &Row) -> bool {
    match &r.what {
        RowWhat::File => r.entry.is_folder(),
        RowWhat::Volume(_) | RowWhat::Cloud(_) => true,
        _ => false,
    }
}

/// Finder's rule: move on the same disk, copy to another disk; ⌥ forces copy, ⌘ forces move.
fn drag_operation(mask: NSDragOperation, paths: &[PathBuf], target: &Path) -> NSDragOperation {
    let move_ok = mask.intersects(NSDragOperation::Move | NSDragOperation::Generic);
    let copy_ok = mask.contains(NSDragOperation::Copy);
    let same = paths.iter().all(|p| fsops::same_device(p, target));
    if move_ok && (same || !copy_ok) {
        NSDragOperation::Move
    } else if copy_ok {
        NSDragOperation::Copy
    } else {
        NSDragOperation::None
    }
}

// ---------------------------------------------------------------------------
// Building a window

const ROW_H: f64 = 24.0;
/// NSNotFound (NSIntegerMax), what NSIndexSet returns past the last index.
const NOT_FOUND: usize = isize::MAX as usize;

/// One window: the sidebar and command bar, and one or two file panes side by side.
pub struct WinInfo {
    pub window: Retained<NSWindow>,
    pub panes: Vec<usize>,
    pub active: usize,
    pub split: Retained<objc2_app_kit::NSSplitView>,
    pub owner: usize,
}

thread_local! {
    pub static WINDOWS: RefCell<Vec<WinInfo>> = const { RefCell::new(Vec::new()) };
}

fn win_key(w: &NSWindow) -> usize {
    w as *const NSWindow as usize
}

/// The pane the person is working in, in the window that holds pane `id`.
pub fn active_of(id: usize) -> Option<Rc<Browser>> {
    let b = browser(id)?;
    let k = win_key(&b.v.get()?.window);
    let a = WINDOWS.with(|ws| ws.borrow().iter().find(|w| win_key(&w.window) == k).map(|w| w.active))?;
    browser(a).or(Some(b))
}

/// Runs `f` on the active pane of the window that holds pane `id`.
pub fn with_active(id: usize, f: impl FnOnce(&Rc<Browser>)) {
    if let Some(b) = active_of(id) {
        f(&b);
    }
}

pub fn is_active(b: &Browser) -> bool {
    active_of(b.id).map(|a| a.id == b.id).unwrap_or(true)
}

/// The other pane of a split window.
pub fn other_pane(b: &Browser) -> Option<Rc<Browser>> {
    let k = win_key(&b.v.get()?.window);
    let other = WINDOWS.with(|ws| ws.borrow().iter().find(|w| win_key(&w.window) == k).and_then(|w| w.panes.iter().copied().find(|p| *p != b.id)))?;
    browser(other)
}

/// Makes `b` the pane the sidebar, command bar and menus act on.
pub fn set_active(b: &Rc<Browser>) {
    let Some(v) = b.v.get() else { return };
    let k = win_key(&v.window);
    let changed = WINDOWS.with(|ws| {
        let mut ws = ws.borrow_mut();
        match ws.iter_mut().find(|w| win_key(&w.window) == k) {
            Some(w) if w.active != b.id => {
                w.active = b.id;
                true
            }
            _ => false,
        }
    });
    show_active_marks(&v.window);
    if changed {
        update_chrome(b);
    }
}

/// A thin accent line over the active pane while the window is split.
fn show_active_marks(window: &NSWindow) {
    let k = win_key(window);
    let (panes, active) = WINDOWS.with(|ws| ws.borrow().iter().find(|w| win_key(&w.window) == k).map(|w| (w.panes.clone(), w.active))).unwrap_or_default();
    for id in &panes {
        if let Some(p) = browser(*id) {
            p.v().accent.setHidden(panes.len() < 2 || *id != active);
        }
    }
}

pub fn open_window(loc: Loc, tab_of: Option<&Rc<Browser>>) -> Rc<Browser> {
    let m = mtm();
    let id = NEXT_ID.with(|n| n.get());
    let delegate = Delegate::new(id);
    let bid = id;

    let (w, h) = (1180.0, 740.0);
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(m), rect(0.0, 0.0, w, h), style, NSBackingStoreType::Buffered, false) };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTabbingMode(NSWindowTabbingMode::Preferred);
    window.setTabbingIdentifier(&ns("WinExplorer"));
    window.setMinSize(objc2_foundation::NSSize::new(720.0, 420.0));
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    // --- Row 2: commands
    let cmd_bar = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w, 34.0));
    let stack = NSStackView::initWithFrame(NSStackView::alloc(m), rect(0.0, 0.0, w, 34.0));
    stack.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    stack.setSpacing(2.0);
    stack.setEdgeInsets(objc2_foundation::NSEdgeInsets { top: 0.0, left: 8.0, bottom: 0.0, right: 10.0 });
    stack.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    let new_btn: Rc<RefCell<Option<Retained<NSButton>>>> = Rc::new(RefCell::new(None));
    let nb2 = new_btn.clone();
    let newb = kit::icon_button("plus", "新建", "新建文件夹、文本文档或标签页", move || {
        with_active(bid, |b| {
            if let Some(btn) = nb2.borrow().clone() {
                kit::popup_below(&btn, crate::menus::new_menu(b));
            }
        })
    });
    *new_btn.borrow_mut() = Some(newb.clone());
    stack.addView_inGravity(&newb, NSStackViewGravity::Leading);
    stack.addView_inGravity(&separator(), NSStackViewGravity::Leading);
    let simple: Vec<(&str, &str, Box<dyn Fn(&Rc<Browser>)>)> = vec![
        ("scissors", "剪切 (⌘X)", Box::new(|b: &Rc<Browser>| actions::cut_files(selected_paths(b)))),
        ("doc.on.doc", "复制 (⌘C)", Box::new(|b: &Rc<Browser>| actions::copy_files(selected_paths(b)))),
        ("doc.on.clipboard", "粘贴 (⌘V，⌥⌘V 移动)", Box::new(|b: &Rc<Browser>| {
            if let Some(c) = b.cwd() {
                actions::paste_into(c, false)
            }
        })),
        ("pencil", "重命名 (F2)", Box::new(|b: &Rc<Browser>| start_rename_selected(b))),
        ("trash", "移到废纸篓 (⌘⌫)", Box::new(|b: &Rc<Browser>| actions::trash(selected_paths(b)))),
        ("info.circle", "属性 (⌘I)", Box::new(|b: &Rc<Browser>| {
            let mut ps = selected_paths(b);
            if ps.is_empty() {
                ps.extend(b.cwd());
            }
            crate::dialogs::properties(ps)
        })),
    ];
    for (sym, tip, f) in simple {
        let f = Rc::new(f);
        let btn = kit::icon_button(sym, "", tip, move || {
            let f = f.clone();
            with_active(bid, move |b| f(b))
        });
        stack.addView_inGravity(&btn, NSStackViewGravity::Leading);
    }
    stack.addView_inGravity(&separator(), NSStackViewGravity::Leading);
    let sort_btn: Rc<RefCell<Option<Retained<NSButton>>>> = Rc::new(RefCell::new(None));
    let sb2 = sort_btn.clone();
    let sortb = kit::icon_button("arrow.up.arrow.down", "排序", "排序方式", move || {
        if let Some(btn) = sb2.borrow().clone() {
            kit::popup_below(&btn, crate::menus::sort_menu());
        }
    });
    *sort_btn.borrow_mut() = Some(sortb.clone());
    stack.addView_inGravity(&sortb, NSStackViewGravity::Leading);
    let view_btn: Rc<RefCell<Option<Retained<NSButton>>>> = Rc::new(RefCell::new(None));
    let vb2 = view_btn.clone();
    let viewb = kit::icon_button("square.grid.2x2", "查看", "超大图标、大图标、中等图标、小图标、列表、详细信息、平铺", move || {
        with_active(bid, |b| {
            if let Some(btn) = vb2.borrow().clone() {
                kit::popup_below(&btn, crate::menus::view_menu(b));
            }
        })
    });
    *view_btn.borrow_mut() = Some(viewb.clone());
    stack.addView_inGravity(&viewb, NSStackViewGravity::Leading);
    let hidden_b = kit::icon_button("eye", "隐藏项目", "显示 / 隐藏隐藏的文件 (⇧⌘.)", actions::toggle_hidden);
    stack.addView_inGravity(&hidden_b, NSStackViewGravity::Leading);
    stack.addView_inGravity(&separator(), NSStackViewGravity::Leading);
    let term = kit::icon_button("apple.terminal", "终端", "显示 / 收起窗口里的终端 (⌃`)。右键菜单里的“在此处打开终端”打开外部终端 App。", move || {
        with_active(bid, crate::terminal::toggle)
    });
    stack.addView_inGravity(&term, NSStackViewGravity::Leading);
    let editor_name = g(|g| crate::menus::short_app(&g.cfg.editor));
    let ed = kit::icon_button("chevron.left.forwardslash.chevron.right", &editor_name, "用代码编辑器打开", move || {
        with_active(bid, |b| {
            let mut ps = selected_paths(b);
            if ps.is_empty() {
                ps.extend(b.cwd());
            }
            actions::editor(ps)
        })
    });
    stack.addView_inGravity(&ed, NSStackViewGravity::Leading);
    let split_b = kit::icon_button("rectangle.split.2x1", "分屏", "左右分屏 (⌘\\)：两个文件夹并排，可以互相拖放、复制到另一侧", move || with(bid, toggle_split));
    stack.addView_inGravity(&split_b, NSStackViewGravity::Leading);
    let settings = kit::icon_button("gearshape", "", "设置", crate::dialogs::settings);
    stack.addView_inGravity(&settings, NSStackViewGravity::Trailing);
    let connect = kit::icon_button("network", "", "连接服务器（SMB / AFP / NFS / WebDAV）", crate::dialogs::connect_server);
    stack.addView_inGravity(&connect, NSStackViewGravity::Trailing);
    cmd_bar.addSubview(&stack);
    add_accessory(&window, &cmd_bar);

    // --- Sidebar: a native source list
    let side: Retained<NSTableView> = {
        let this = SideTable::alloc(m).set_ivars(());
        let t: Retained<SideTable> = unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, 220.0, 600.0)] };
        Retained::into_super(t)
    };
    // Plain style: the sidebar's frosted background comes from the split view, and the
    // selection is drawn by our row views (the source-list style draws its own).
    side.setStyle(NSTableViewStyle::Plain);
    side.setBackgroundColor(&NSColor::clearColor());
    side.setIntercellSpacing(objc2_foundation::NSSize::new(0.0, 0.0));
    // Our row views draw the highlight themselves (see SideRowView).
    side.setSelectionHighlightStyle(NSTableViewSelectionHighlightStyle::Regular);
    // Like Finder: clicking a place doesn't take keyboard focus from the file list.
    side.setRefusesFirstResponder(true);
    side.setHeaderView(None);
    let scol = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(m), &ns("side"));
    scol.setWidth(200.0);
    side.addTableColumn(&scol);
    side.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::UniformColumnAutoresizingStyle);
    side.setRowHeight(26.0);
    side.setFloatsGroupRows(false);
    side.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
    side.setDraggingDestinationFeedbackStyle(objc2_app_kit::NSTableViewDraggingDestinationFeedbackStyle::SourceList);
    let side_menu = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(""));
    side_menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    unsafe { side.setMenu(Some(&side_menu)); }
    let side_scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0.0, 0.0, 220.0, 600.0));
    side_scroll.setDocumentView(Some(&side));
    side_scroll.setHasVerticalScroller(true);
    side_scroll.setAutohidesScrollers(true);
    side_scroll.setDrawsBackground(false);
    // Margins around the places (the plain table style has none).
    side_scroll.setAutomaticallyAdjustsContentInsets(false);
    side_scroll.setContentInsets(objc2_foundation::NSEdgeInsets { top: 6.0, left: 10.0, bottom: 6.0, right: 10.0 });

    // --- The panes sit side by side in a split view
    let panes = objc2_app_kit::NSSplitView::initWithFrame(objc2_app_kit::NSSplitView::alloc(m), rect(0.0, 0.0, w - 220.0, h));
    panes.setVertical(true);
    panes.setDividerStyle(objc2_app_kit::NSSplitViewDividerStyle::Thin);

    // --- Split view: sidebar + content
    let split = NSSplitViewController::new(m);
    let side_vc = NSViewController::new(m);
    side_vc.setView(&side_scroll);
    let main_vc = NSViewController::new(m);
    // Files above, the built-in terminal panel below (when shown).
    let outer = objc2_app_kit::NSSplitView::initWithFrame(objc2_app_kit::NSSplitView::alloc(m), rect(0.0, 0.0, w - 220.0, h));
    outer.setVertical(false);
    outer.setDividerStyle(objc2_app_kit::NSSplitViewDividerStyle::Thin);
    outer.addSubview(&panes);
    main_vc.setView(&outer);
    crate::terminal::attach(&window, &outer);
    let side_item = NSSplitViewItem::sidebarWithViewController(&side_vc);
    side_item.setMinimumThickness(170.0);
    side_item.setMaximumThickness(420.0);
    side_item.setCanCollapse(true);
    let main_item = NSSplitViewItem::splitViewItemWithViewController(&main_vc);
    split.addSplitViewItem(&side_item);
    split.addSplitViewItem(&main_item);
    window.setContentViewController(Some(&split));
    window.setContentSize(objc2_foundation::NSSize::new(w, h));

    WINDOWS.with(|ws| ws.borrow_mut().push(WinInfo { window: window.clone(), panes: vec![], active: id, split: panes.clone(), owner: id }));
    let b = add_pane(&window, &side, &side_menu, &delegate, loc);
    unsafe { side.setDelegate(Some(ProtocolObject::from_ref(&*delegate))); }
    unsafe { side.setDataSource(Some(ProtocolObject::from_ref(&*delegate))); }
    rebuild_side(&b);

    let shot = g(|g| g.shot.is_some());
    match tab_of {
        Some(parent) => {
            parent.v().window.addTabbedWindow_ordered(&window, NSWindowOrderingMode::Above);
            window.makeKeyAndOrderFront(None);
        }
        None => {
            window.center();
            if shot {
                window.orderFront(None);
            } else {
                window.makeKeyAndOrderFront(None);
            }
        }
    }
    // Keep the tab bar (with its "+") always visible, like Windows' tabs.
    if let Some(group) = window.tabGroup() {
        if !group.isTabBarVisible() {
            window.toggleTabBar(None);
        }
    }
    focus_files(&b);
    b
}

/// Builds one file pane (address row, list / icons, status line) and adds it to the window.
fn add_pane(window: &Retained<NSWindow>, side: &Retained<NSTableView>, side_menu: &Retained<NSMenu>, owner_delegate: &Retained<Delegate>, loc: Loc) -> Rc<Browser> {
    let m = mtm();
    let id = NEXT_ID.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let bid = id;
    let k = win_key(window);
    let first = WINDOWS.with(|ws| ws.borrow().iter().find(|x| win_key(&x.window) == k).map(|x| x.panes.is_empty()).unwrap_or(true));
    let delegate = if first { owner_delegate.clone() } else { Delegate::new(id) };
    let panes_view = WINDOWS.with(|ws| ws.borrow().iter().find(|x| win_key(&x.window) == k).map(|x| x.split.clone())).expect("window is registered");
    let w = (panes_view.frame().size.width).max(400.0);
    let h = (panes_view.frame().size.height).max(300.0);
    let b = Rc::new(Browser {
        id,
        v: OnceCell::new(),
        d: RefCell::new(Data {
            loc: loc.clone(),
            back: vec![],
            fwd: vec![],
            rows: vec![],
            side: vec![],
            error: None,
            dir_mtime: None,
            search: None,
            renaming: None,
            status_msg: None,
            crumbs: vec![],
            collapsed: Default::default(),
            load_gen: 0,
            loading: false,
            mode: std::env::var("WX_VIEW_MODE").ok().map(|m| ViewMode::from_key(&m)).unwrap_or_else(|| g(|g| ViewMode::from_key(&g.state.view_mode))),
        }),
        syncing: Cell::new(false),
        side_gen: Cell::new(0),
    });
    BROWSERS.with(|bs| bs.borrow_mut().push(b.clone()));
    let pane = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, w, h));

    // --- Row 1: back / forward / up / refresh, the address bar, copy path, search
    let nav: Retained<NavRow> = {
        let this = NavRow::alloc(m).set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: rect(0.0, h - 40.0, w, 40.0)] }
    };
    nav.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    let back = kit::icon_button("chevron.left", "", "后退 (⌘[)", move || with(bid, go_back));
    let fwd = kit::icon_button("chevron.right", "", "前进 (⌘])", move || with(bid, go_forward));
    let up = kit::icon_button("arrow.up", "", "上一级 (⌘↑)", move || with(bid, go_up));
    let refresh = kit::icon_button("arrow.clockwise", "", "刷新 (⌘R)", move || {
        with(bid, |b| {
            b.d.borrow_mut().search = None;
            reload(b)
        })
    });
    let mut x = 10.0;
    for btn in [&back, &fwd, &up, &refresh] {
        btn.setFrame(rect(x, 6.0, 30.0, 28.0));
        nav.addSubview(btn);
        x += 32.0;
    }
    let search_w = 240.0;
    let addr_box = NSBox::initWithFrame(NSBox::alloc(m), rect(x + 6.0, 6.0, w - x - 6.0 - search_w - 52.0, 28.0));
    addr_box.setBoxType(NSBoxType::Custom);
    addr_box.setCornerRadius(6.0);
    addr_box.setBorderWidth(1.0);
    addr_box.setBorderColor(&NSColor::separatorColor());
    addr_box.setFillColor(&NSColor::textBackgroundColor());
    addr_box.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    addr_box.setContentViewMargins(objc2_foundation::NSSize::new(0.0, 0.0));
    addr_box.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    let inner_w = addr_box.frame().size.width;
    let path = NSPathControl::initWithFrame(NSPathControl::alloc(m), rect(4.0, 2.0, inner_w - 8.0, 24.0));
    path.setPathStyle(NSPathStyle::Standard);
    path.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    path.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    path.setToolTip(Some(&ns("点击路径中的文件夹跳转；点击当前文件夹或按 ⌘L 输入地址")));
    kit::on_action(&path, move || with(bid, path_clicked));
    let addr = NSTextField::initWithFrame(NSTextField::alloc(m), rect(8.0, 4.0, inner_w - 16.0, 20.0));
    addr.setBezeled(false);
    addr.setDrawsBackground(false);
    addr.setFocusRingType(objc2_app_kit::NSFocusRingType::None);
    addr.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    addr.setPlaceholderString(Some(&ns("输入路径，回车跳转（支持 ~，Tab 补全）")));
    addr.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    addr.setHidden(true);
    unsafe { addr.setDelegate(Some(ProtocolObject::from_ref(&*delegate))); }
    if let Some(cv) = addr_box.contentView() {
        cv.addSubview(&path);
        cv.addSubview(&addr);
    }
    nav.addSubview(&addr_box);
    let copy = kit::icon_button("doc.on.doc", "", "复制当前路径", move || {
        with(bid, |b| {
            let text = address_text(&b.loc());
            actions::copy_text(&text);
        })
    });
    copy.setFrame(rect(w - search_w - 46.0, 6.0, 30.0, 28.0));
    copy.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    nav.addSubview(&copy);
    let search = NSSearchField::initWithFrame(NSSearchField::alloc(m), rect(w - search_w - 12.0, 7.0, search_w, 26.0));
    search.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    search.setSendsWholeSearchString(true);
    unsafe { search.setDelegate(Some(ProtocolObject::from_ref(&*delegate))); }
    kit::on_action(&search, move || with(bid, search_entered));
    nav.addSubview(&search);
    pane.addSubview(&nav);
    layout_nav(&nav);
    let accent = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, h - 2.0, w, 2.0));
    accent.setBoxType(NSBoxType::Custom);
    accent.setBorderWidth(0.0);
    accent.setFillColor(&NSColor::controlAccentColor());
    accent.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    accent.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    accent.setHidden(true);
    pane.addSubview(&accent);

    // --- File table
    let table: Retained<FileTable> = {
        let this = FileTable::alloc(m).set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, w, h - 66.0)] }
    };
    for (cid, title, width, minw) in [("name", "名称", 380.0, 140.0), ("date", "修改日期", 150.0, 80.0), ("kind", "类型", 130.0, 60.0), ("size", "大小", 90.0, 50.0)] {
        let col = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(m), &ns(cid));
        col.setTitle(&ns(title));
        col.setWidth(width);
        col.setMinWidth(minw);
        col.setSortDescriptorPrototype(Some(&NSSortDescriptor::sortDescriptorWithKey_ascending(Some(&ns(cid)), true)));
        if cid == "size" {
            col.headerCell().setAlignment(NSTextAlignment::Right);
        }
        table.addTableColumn(&col);
    }
    table.setStyle(NSTableViewStyle::Inset);
    table.setUsesAlternatingRowBackgroundColors(true);
    table.setAllowsMultipleSelection(true);
    table.setColumnAutoresizingStyle(NSTableViewColumnAutoresizingStyle::FirstColumnOnlyAutoresizingStyle);
    table.setRowHeight(ROW_H);
    table.setAllowsTypeSelect(true);
    unsafe {
        table.setTarget(Some(&delegate));
        table.setDoubleAction(Some(sel!(rowDoubleClicked:)));
    }
    table.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
    table.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Link | NSDragOperation::Generic, false);
    table.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Generic, true);
    table.setSortDescriptors(&NSArray::from_retained_slice(&[NSSortDescriptor::sortDescriptorWithKey_ascending(Some(&ns("name")), true)]));
    let table_menu = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(""));
    table_menu.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    unsafe { table.setMenu(Some(&table_menu)); }
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0.0, 26.0, w, h - 66.0));
    scroll.setDocumentView(Some(&table));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    pane.addSubview(&scroll);
    let grid_view = grid::new_grid();
    grid_view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { NSPasteboardTypeFileURL }]));
    grid_view.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Link | NSDragOperation::Generic, false);
    grid_view.setDraggingSourceOperationMask_forLocal(NSDragOperation::Copy | NSDragOperation::Move | NSDragOperation::Generic, true);
    grid_view.setBackgroundColors(Some(&NSArray::from_retained_slice(&[NSColor::controlBackgroundColor()])));
    let grid_menu = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(""));
    let grid_scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0.0, 26.0, w, h - 66.0));
    grid_scroll.setDocumentView(Some(&grid_view));
    grid_scroll.setHasVerticalScroller(true);
    grid_scroll.setHasHorizontalScroller(true);
    grid_scroll.setAutohidesScrollers(true);
    grid_scroll.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    grid_scroll.setHidden(true);
    pane.addSubview(&grid_scroll);

    // --- Status bar
    let status_bar = NSStackView::initWithFrame(NSStackView::alloc(m), rect(0.0, 0.0, w, 26.0));
    status_bar.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    status_bar.setEdgeInsets(objc2_foundation::NSEdgeInsets { top: 0.0, left: 12.0, bottom: 0.0, right: 12.0 });
    status_bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMaxYMargin);
    let status = kit::secondary_label("", 11.5);
    status_bar.addView_inGravity(&status, NSStackViewGravity::Leading);
    let search_box = NSStackView::initWithFrame(NSStackView::alloc(m), rect(0.0, 0.0, 400.0, 22.0));
    search_box.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    let scope_seg = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&[ns("当前文件夹"), ns("整台 Mac")]),
            NSSegmentSwitchTracking::SelectOne,
            None,
            None,
            m,
        )
    };
    scope_seg.setControlSize(objc2_app_kit::NSControlSize::Small);
    kit::on_action(&scope_seg, move || with(bid, search_options_changed));
    let match_seg = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &NSArray::from_retained_slice(&[ns("文件名"), ns("文件名和内容")]),
            NSSegmentSwitchTracking::SelectOne,
            None,
            None,
            m,
        )
    };
    match_seg.setControlSize(objc2_app_kit::NSControlSize::Small);
    kit::on_action(&match_seg, move || with(bid, search_options_changed));
    search_box.addView_inGravity(&kit::secondary_label("范围", 11.0), NSStackViewGravity::Leading);
    search_box.addView_inGravity(&scope_seg, NSStackViewGravity::Leading);
    search_box.addView_inGravity(&kit::secondary_label("匹配", 11.0), NSStackViewGravity::Leading);
    search_box.addView_inGravity(&match_seg, NSStackViewGravity::Leading);
    search_box.setHidden(true);
    status_bar.addView_inGravity(&search_box, NSStackViewGravity::Trailing);
    let job_box = NSStackView::initWithFrame(NSStackView::alloc(m), rect(0.0, 0.0, 300.0, 22.0));
    job_box.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
    let job_label = kit::secondary_label("", 11.0);
    let progress = NSProgressIndicator::initWithFrame(NSProgressIndicator::alloc(m), rect(0.0, 0.0, 120.0, 12.0));
    progress.setStyle(NSProgressIndicatorStyle::Bar);
    progress.setIndeterminate(false);
    progress.setControlSize(objc2_app_kit::NSControlSize::Small);
    progress.setMinValue(0.0);
    progress.setMaxValue(1.0);
    unsafe {
        let _: () = msg_send![&*progress, setTranslatesAutoresizingMaskIntoConstraints: false];
    }
    progress.widthAnchor().constraintEqualToConstant(120.0).setActive(true);
    let cancel = kit::icon_button("xmark.circle.fill", "", "取消", actions::cancel_jobs);
    job_box.addView_inGravity(&job_label, NSStackViewGravity::Leading);
    job_box.addView_inGravity(&progress, NSStackViewGravity::Leading);
    job_box.addView_inGravity(&cancel, NSStackViewGravity::Leading);
    job_box.setHidden(true);
    status_bar.addView_inGravity(&job_box, NSStackViewGravity::Trailing);
    let view_seg = unsafe {
        NSSegmentedControl::segmentedControlWithImages_trackingMode_target_action(
            &NSArray::from_retained_slice(&[
                kit::symbol("list.bullet.rectangle").unwrap_or_else(objc2_app_kit::NSImage::new),
                kit::symbol("square.grid.2x2").unwrap_or_else(objc2_app_kit::NSImage::new),
            ]),
            NSSegmentSwitchTracking::SelectOne,
            None,
            None,
            m,
        )
    };
    view_seg.setControlSize(objc2_app_kit::NSControlSize::Small);
    view_seg.setToolTip_forSegment(Some(&ns("详细信息")), 0);
    view_seg.setToolTip_forSegment(Some(&ns("大图标")), 1);
    kit::on_action(&view_seg, move || {
        with(bid, |b| {
            let mode = if b.v().view_seg.selectedSegment() == 0 { ViewMode::Details } else { ViewMode::Large };
            set_mode(b, mode)
        })
    });
    status_bar.addView_inGravity(&view_seg, NSStackViewGravity::Trailing);
    pane.addSubview(&status_bar);


    let views = Views {
        window: window.clone(),
        table: table.clone(),
        side: side.clone(),
        path,
        addr,
        search,
        status,
        scope_seg,
        match_seg,
        search_box,
        progress,
        job_label,
        job_box,
        back,
        fwd,
        up,
        table_menu,
        side_menu: side_menu.clone(),
        delegate: delegate.clone(),
        grid: grid_view.clone(),
        grid_menu,
        grid_scroll,
        table_scroll: scroll.clone(),
        view_seg,
        pane: pane.clone(),
        accent,
    };
    let _ = b.v.set(views);
    unsafe { table.setDelegate(Some(ProtocolObject::from_ref(&*delegate))); }
    unsafe { table.setDataSource(Some(ProtocolObject::from_ref(&*delegate))); }
    grid_view.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    grid_view.setDataSource(Some(ProtocolObject::from_ref(&*delegate)));
    let mode = b.d.borrow().mode;
    show_mode(&b, mode);
    panes_view.addSubview(&pane);
    panes_view.adjustSubviews();
    WINDOWS.with(|ws| {
        if let Some(x) = ws.borrow_mut().iter_mut().find(|x| win_key(&x.window) == k) {
            x.panes.push(id);
        }
    });
    b.d.borrow_mut().side = browser(WINDOWS.with(|ws| ws.borrow().iter().find(|x| win_key(&x.window) == k).map(|x| x.owner)).unwrap_or(id))
        .map(|o| o.d.borrow().side.clone())
        .unwrap_or_default();
    reload(&b);
    b
}

/// Shows a second pane next to the first, or closes it again.
pub fn toggle_split(b: &Rc<Browser>) {
    let window = b.v().window.clone();
    let k = win_key(&window);
    let Some((panes, owner)) = WINDOWS.with(|ws| ws.borrow().iter().find(|x| win_key(&x.window) == k).map(|x| (x.panes.clone(), x.owner))) else { return };
    let Some(first) = browser(owner) else { return };
    if panes.len() >= 2 {
        // Close the right pane; the left one stays.
        let right = panes[1];
        if let Some(r) = browser(right) {
            r.v().pane.removeFromSuperview();
        }
        BROWSERS.with(|bs| bs.borrow_mut().retain(|x| x.id != right));
        WINDOWS.with(|ws| {
            if let Some(x) = ws.borrow_mut().iter_mut().find(|x| win_key(&x.window) == k) {
                x.panes.retain(|p| *p != right);
                x.active = owner;
            }
        });
        show_active_marks(&window);
        update_chrome(&first);
        focus_files(&first);
        return;
    }
    let loc = active_of(b.id).map(|a| a.loc()).unwrap_or_else(|| b.loc());
    let fv = first.v();
    let right = add_pane(&window, &fv.side, &fv.side_menu, &fv.delegate, loc);
    let split = WINDOWS.with(|ws| ws.borrow().iter().find(|x| win_key(&x.window) == k).map(|x| x.split.clone()));
    if let Some(sv) = split {
        let half = sv.frame().size.width / 2.0;
        sv.setPosition_ofDividerAtIndex(half, 0);
    }
    set_active(&right);
    focus_files(&right);
}

fn add_accessory(window: &NSWindow, view: &NSView) {
    let vc = NSTitlebarAccessoryViewController::new(mtm());
    vc.setView(view);
    vc.setLayoutAttribute(NSLayoutAttribute::Bottom);
    window.addTitlebarAccessoryViewController(&vc);
}

fn separator() -> Retained<NSBox> {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm()), rect(0.0, 0.0, 1.0, 20.0));
    b.setBoxType(NSBoxType::Separator);
    b
}

/// Runs `f` on browser `id` if it still exists.
pub fn with(id: usize, f: impl FnOnce(&Rc<Browser>)) {
    if let Some(b) = browser(id) {
        f(&b);
    }
}

// ---------------------------------------------------------------------------
// Cells

fn make_cell(tv: &NSTableView, ident: &str, with_image: bool, right: bool) -> Retained<NSTableCellView> {
    if let Some(v) = unsafe { tv.makeViewWithIdentifier_owner(&ns(ident), None) } {
        if let Ok(c) = v.downcast::<NSTableCellView>() {
            return c;
        }
    }
    let m = mtm();
    let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(m), rect(0.0, 0.0, 200.0, ROW_H));
    let mut x = 2.0;
    if with_image {
        let iv = NSImageView::initWithFrame(NSImageView::alloc(m), rect(2.0, 3.0, 18.0, 18.0));
        iv.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyUpOrDown);
        cell.addSubview(&iv);
        unsafe { cell.setImageView(Some(&iv)); }
        x = 26.0;
    }
    let tf = kit::label("");
    tf.setFrame(rect(x, 3.5, 200.0 - x - 4.0, 17.0));
    tf.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    tf.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    if right {
        tf.setAlignment(NSTextAlignment::Right);
    }
    cell.addSubview(&tf);
    unsafe { cell.setTextField(Some(&tf)); }
    cell.setIdentifier(Some(&ns(ident)));
    cell
}

fn group_cell(tv: &NSTableView, label: &str, count: usize, collapsed: bool) -> Retained<NSView> {
    let cell = make_cell(tv, "group", true, false);
    if let Some(tf) = unsafe { cell.textField() } {
        tf.setStringValue(&ns(&format!("{label}（{count}）")));
        tf.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
        tf.setTextColor(Some(&NSColor::controlAccentColor()));
    }
    if let Some(iv) = unsafe { cell.imageView() } {
        iv.setImage(kit::symbol(if collapsed { "chevron.right" } else { "chevron.down" }).as_deref());
        iv.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    }
    Retained::into_super(cell)
}

fn cap_cell(tv: &NSTableView, v: &Volume) -> Retained<NSView> {
    let cell = make_cell(tv, "cap", false, false);
    let w = cell.frame().size.width;
    let bar = cell.subviews().iter().find_map(|s| s.downcast::<objc2_app_kit::NSLevelIndicator>().ok()).unwrap_or_else(|| {
        let bar = kit::capacity_bar(rect(4.0, 8.0, 54.0, 8.0));
        cell.addSubview(&bar);
        bar
    });
    kit::set_usage(&bar, kit::used_fraction(v.free, v.total));
    if let Some(tf) = unsafe { cell.textField() } {
        tf.setFrame(rect(64.0, 3.5, (w - 66.0).max(40.0), 17.0));
        tf.setStringValue(&ns(&fsops::human_size(v.free)));
        tf.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    Retained::into_super(cell)
}

fn file_cell(b: &Browser, tv: &NSTableView, ident: &str, row: usize) -> Option<Retained<NSView>> {
    if let Some(RowWhat::Group { label, count, collapsed }) = b.d.borrow().rows.get(row).map(|r| r.what.clone()) {
        return Some(group_cell(tv, &label, count, collapsed));
    }
    if ident == "kind" {
        if let Some(RowWhat::Volume(v)) = b.d.borrow().rows.get(row).map(|r| r.what.clone()) {
            return Some(cap_cell(tv, &v));
        }
    }
    let (text, icon, dim, secondary, name_path) = {
        let d = b.d.borrow();
        let r = d.rows.get(row)?;
        let cut = g(|g| g.cut.as_ref().map(|(v, _)| v.contains(&r.entry.path)).unwrap_or(false));
        match ident {
            "name" => (r.entry.name.clone(), Some((r.entry.path.clone(), r.icon_key.clone())), r.entry.hidden || cut, false, Some(r.entry.path.clone())),
            "date" => (r.date.clone(), None, false, true, None),
            "kind" => (r.kind.clone(), None, false, true, None),
            _ => (r.size.clone(), None, false, true, None),
        }
    };
    let cell = make_cell(tv, ident, ident == "name", ident == "size");
    if let Some(tf) = unsafe { cell.textField() } {
        tf.setStringValue(&ns(&text));
        tf.setTextColor(Some(&*(if secondary || dim { NSColor::secondaryLabelColor() } else { NSColor::labelColor() })));
        tf.setEditable(false);
        if ident == "name" {
            unsafe { tf.setDelegate(Some(ProtocolObject::from_ref(&*b.v().delegate))) };
        }
    }
    if let (Some(iv), Some((path, key))) = (unsafe { cell.imageView() }, icon) {
        let img = match key.strip_prefix("sym:") {
            Some(s) => kit::symbol(s).unwrap_or_else(|| kit::file_icon(&path, &key)),
            None => kit::file_icon(&path, &key),
        };
        iv.setImage(Some(&img));
        iv.setAlphaValue(if dim { 0.5 } else { 1.0 });
        if key.starts_with("sym:") {
            iv.setContentTintColor(Some(&NSColor::controlAccentColor()));
        } else {
            iv.setContentTintColor(None);
        }
    }
    let _ = name_path;
    Some(Retained::into_super(cell))
}

fn side_cell(b: &Browser, tv: &NSTableView, row: usize) -> Option<Retained<NSView>> {
    let item = b.d.borrow().side.get(row)?.clone();
    let bid = b.id;
    match item {
        Side::Header(t) => {
            let cell = make_cell(tv, "header", false, false);
            if let Some(tf) = unsafe { cell.textField() } {
                tf.setStringValue(&ns(&t));
                tf.setFont(Some(&NSFont::boldSystemFontOfSize(11.0)));
                tf.setTextColor(Some(&NSColor::secondaryLabelColor()));
            }
            Some(Retained::into_super(cell))
        }
        Side::Note(t) => {
            let cell = make_cell(tv, "note", false, false);
            if let Some(tf) = unsafe { cell.textField() } {
                tf.setStringValue(&ns(&t));
                tf.setFont(Some(&NSFont::systemFontOfSize(11.0)));
                tf.setTextColor(Some(&NSColor::tertiaryLabelColor()));
            }
            Some(Retained::into_super(cell))
        }
        other => {
            let (title, sym, eject): (String, &str, Option<Volume>) = match &other {
                Side::Place { title, symbol, .. } => (title.clone(), symbol, None),
                Side::ThisPc => ("此电脑".into(), "desktopcomputer", None),
                Side::Volume(v) => (
                    v.name.clone(),
                    match v.kind {
                        VolKind::System | VolKind::Internal => "internaldrive",
                        VolKind::Network => "externaldrive.connected.to.line.below",
                        VolKind::Image => "opticaldiscdrive",
                        VolKind::External => "externaldrive",
                    },
                    if v.ejectable() { Some(v.clone()) } else { None },
                ),
                Side::Unmounted(u) => (format!("{}（未装载）", u.name), "externaldrive.badge.plus", None),
                Side::Connect => ("连接服务器…".into(), "network", None),
                _ => (String::new(), "folder", None),
            };
            let dim = matches!(other, Side::Unmounted(_));
            let vol = match &other {
                Side::Volume(v) => Some(v.clone()),
                _ => None,
            };
            let ident = if vol.is_some() { if eject.is_some() { "vol_eject" } else { "vol" } } else if dim { "item_dim" } else { "item" };
            let cell = make_cell(tv, ident, true, false);
            if let Some(v) = &vol {
                // Name on top, usage bar below (rows are taller for disks).
                let cw = cell.frame().size.width;
                let right = if eject.is_some() { 30.0 } else { 8.0 };
                let bar = cell.subviews().iter().find_map(|s| s.downcast::<objc2_app_kit::NSLevelIndicator>().ok()).unwrap_or_else(|| {
                    let bar = kit::capacity_bar(rect(26.0, 5.0, (cw - 26.0 - right).max(20.0), 5.0));
                    bar.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                    cell.addSubview(&bar);
                    bar
                });
                kit::set_usage(&bar, kit::used_fraction(v.free, v.total));
                bar.setToolTip(Some(&ns(&format!("{} 可用，共 {}", fsops::human_size(v.free), fsops::human_size(v.total)))));
                if let Some(tf) = unsafe { cell.textField() } {
                    tf.setFrame(rect(26.0, 13.0, (cw - 26.0 - right).max(20.0), 17.0));
                }
                if let Some(iv) = unsafe { cell.imageView() } {
                    iv.setFrame(rect(2.0, 8.0, 18.0, 18.0));
                }
            }
            if let Some(tf) = unsafe { cell.textField() } {
                tf.setStringValue(&ns(&title));
                if dim {
                    tf.setTextColor(Some(&NSColor::secondaryLabelColor()));
                }

            }
            if let Some(iv) = unsafe { cell.imageView() } {
                let img = kit::symbol(sym).or_else(|| kit::symbol("folder"));
                iv.setImage(img.as_deref());
                iv.setContentTintColor(Some(&NSColor::controlAccentColor()));
            }
            if let Some(v) = eject {
                // Reuse the eject button kept in the cell, or add one.
                let existing = cell.subviews().iter().find_map(|s| s.downcast::<NSButton>().ok());
                let btn = existing.unwrap_or_else(|| {
                    let btn = kit::icon_button("eject.fill", "", "推出", || {});
                    let cw = cell.frame().size.width;
                    btn.setFrame(rect(cw - 24.0, 7.0, 22.0, 20.0));
                    btn.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
                    cell.addSubview(&btn);
                    btn
                });
                let tip = format!("推出 · {} 可用，共 {}", fsops::human_size(v.free), fsops::human_size(v.total));
                btn.setToolTip(Some(&ns(&tip)));
                kit::on_action(&btn, move || {
                    let v = v.clone();
                    with(bid, move |b| {
                        leave_volume(b, &v.path);
                        actions::eject(&v);
                    })
                });
            }
            Some(Retained::into_super(cell))
        }
    }
}

// ---------------------------------------------------------------------------
// Filling the views

pub fn rebuild_side(b: &Rc<Browser>) {
    let home = config::home();
    let (snap, pinned, bookmarks) = g(|g| (g.snap.clone(), g.state.pinned.clone(), g.cfg.bookmarks.clone()));
    let mut v: Vec<Side> = vec![Side::Header("快速访问".into())];
    let quick: [(&str, PathBuf); 9] = [
        ("主目录", home.clone()),
        ("桌面", home.join("Desktop")),
        ("下载", home.join("Downloads")),
        ("文稿", home.join("Documents")),
        ("图片", home.join("Pictures")),
        ("影片", home.join("Movies")),
        ("音乐", home.join("Music")),
        ("应用程序", PathBuf::from("/Applications")),
        ("废纸篓", home.join(".Trash")),
    ];
    for (t, p) in quick {
        if p.exists() {
            v.push(Side::Place { title: t.into(), symbol: sidebar_symbol(&p), path: p, pinned: false });
        }
    }
    for s in pinned {
        let p = PathBuf::from(&s);
        let t = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(s.clone());
        v.push(Side::Place { title: t, path: p, symbol: "pin", pinned: true });
    }
    for bm in bookmarks {
        let p = config::expand_tilde(&bm.path);
        let t = if bm.name.is_empty() { p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default() } else { bm.name };
        v.push(Side::Place { title: t, path: p, symbol: "bookmark", pinned: false });
    }
    v.push(Side::Header("云盘".into()));
    if snap.clouds.is_empty() {
        v.push(Side::Note("登录 iCloud / OneDrive 等后显示在这里".into()));
    }
    for c in &snap.clouds {
        v.push(Side::Place { title: c.name.clone(), symbol: sidebar_symbol(&c.path), path: c.path.clone(), pinned: false });
    }
    v.push(Side::Header("位置".into()));
    v.push(Side::ThisPc);
    for vol in snap.volumes.iter().filter(|x| x.kind != VolKind::Network) {
        v.push(Side::Volume(vol.clone()));
    }
    for u in &snap.unmounted {
        v.push(Side::Unmounted(u.clone()));
    }
    v.push(Side::Header("网络".into()));
    for vol in snap.volumes.iter().filter(|x| x.kind == VolKind::Network) {
        v.push(Side::Volume(vol.clone()));
    }
    v.push(Side::Connect);
    for p in window_panes(b) {
        p.d.borrow_mut().side = v.clone();
    }
    let o = owner_of(b);
    o.syncing.set(true);
    o.v().side.reloadData();
    o.syncing.set(false);
    sync_side(b);
}

/// Every pane in `b`'s window.
fn window_panes(b: &Rc<Browser>) -> Vec<Rc<Browser>> {
    let Some(v) = b.v.get() else { return vec![b.clone()] };
    let k = win_key(&v.window);
    let ids = WINDOWS.with(|ws| ws.borrow().iter().find(|w| win_key(&w.window) == k).map(|w| w.panes.clone())).unwrap_or_default();
    let ps: Vec<Rc<Browser>> = ids.into_iter().filter_map(browser).collect();
    if ps.is_empty() { vec![b.clone()] } else { ps }
}

/// The pane whose delegate serves the window's sidebar.
fn owner_of(b: &Rc<Browser>) -> Rc<Browser> {
    let Some(v) = b.v.get() else { return b.clone() };
    let k = win_key(&v.window);
    WINDOWS.with(|ws| ws.borrow().iter().find(|w| win_key(&w.window) == k).map(|w| w.owner)).and_then(browser).unwrap_or_else(|| b.clone())
}

/// Highlights the sidebar entry for the current folder.
fn sync_side(b: &Rc<Browser>) {
    if !is_active(b) {
        return;
    }
    let loc = b.loc();
    let o = owner_of(b);
    let b = &o;
    let idx = b.d.borrow().side.iter().position(|s| match (s, &loc) {
        (Side::Place { path, .. }, Loc::Dir(d)) => path == d,
        (Side::Volume(v), Loc::Dir(d)) => &v.path == d,
        (Side::ThisPc, Loc::ThisPc) => true,
        _ => false,
    });
    b.syncing.set(true);
    match idx {
        Some(i) => b.v().side.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(i), false),
        None => unsafe { b.v().side.deselectAll(None) },
    }
    b.syncing.set(false);
}

fn side_clicked(b: &Rc<Browser>) {
    let row = b.v().side.selectedRow();
    if row < 0 {
        return;
    }
    let n = b.side_gen.get() + 1;
    b.side_gen.set(n);
    if !mouse_click_now() {
        // Arrow keys: wait until the person stops on an entry, so holding the key
        // doesn't open every folder on the way.
        let id = b.id;
        let when = dispatch2::DispatchTime::try_from(std::time::Duration::from_millis(180)).unwrap_or(dispatch2::DispatchTime::NOW);
        let _ = dispatch2::DispatchQueue::main().after(when, move || {
            with(id, |b| {
                if b.side_gen.get() == n && b.v().side.selectedRow() == row {
                    side_open(b, row);
                }
            })
        });
        return;
    }
    side_open(b, row);
}

fn side_open(b: &Rc<Browser>, row: isize) {
    let item = b.d.borrow().side.get(row as usize).cloned();
    let b = &active_of(b.id).unwrap_or_else(|| b.clone());
    match item {
        Some(Side::Place { path, .. }) => go(b, Loc::Dir(path)),
        Some(Side::Volume(v)) => go(b, Loc::Dir(v.path)),
        Some(Side::ThisPc) => go(b, Loc::ThisPc),
        Some(Side::Unmounted(u)) => {
            actions::mount_partition(&u.id, &u.name);
            sync_side(b);
        }
        Some(Side::Connect) => {
            sync_side(b);
            crate::dialogs::connect_server();
        }
        _ => {}
    }
}

pub fn sidebar_symbol(path: &Path) -> &'static str {
    let home = config::home();
    if path == home {
        return "house";
    }
    let tail = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    if path.parent() == Some(home.as_path()) {
        return match tail.as_str() {
            "Desktop" => "menubar.dock.rectangle",
            "Downloads" => "arrow.down.circle",
            "Documents" => "doc",
            "Pictures" => "photo",
            "Movies" => "film",
            "Music" => "music.note",
            ".Trash" => "trash",
            _ => "folder",
        };
    }
    if path == Path::new("/Applications") {
        return "square.grid.2x2";
    }
    if tail == "com~apple~CloudDocs" {
        return "icloud";
    }
    if path.parent().map(|p| p.ends_with("Library/CloudStorage")).unwrap_or(false) {
        return "cloud";
    }
    "folder"
}

fn icon_key(e: &Entry) -> String {
    let p = e.path.to_string_lossy();
    if e.is_dir {
        if e.is_package || special_dir(&e.path) {
            return format!("p:{p}");
        }
        return "dir".into();
    }
    match e.ext.as_str() {
        "" | "icns" | "ico" | "app" | "webloc" | "alias" | "prefpane" | "workflow" => format!("p:{p}"),
        ext => format!("e:{ext}"),
    }
}

fn special_dir(p: &Path) -> bool {
    let home = config::home();
    if p.parent() == Some(home.as_path()) || p == home {
        return true;
    }
    match p.parent() {
        Some(par) => par == Path::new("/") || par == Path::new("/Volumes") || par.ends_with("Library/CloudStorage"),
        None => true,
    }
}

fn file_row(e: Entry, search: bool) -> Row {
    let date = fsops::format_time(e.modified);
    let kind = if search { e.path.parent().map(config::tilde).unwrap_or_default() } else { e.kind.clone() };
    let size = if e.is_dir { String::new() } else { fsops::human_size(e.size) };
    let icon_key = icon_key(&e);
    Row { entry: e, date, kind, size, icon_key, what: RowWhat::File }
}

fn sort_rows(rows: &mut [Row]) {
    let ((col, asc), ff) = g(|g| (g.sort, g.cfg.folders_first));
    sort_rows_by(rows, col, asc, ff);
}

fn sort_rows_by(rows: &mut [Row], col: SortCol, asc: bool, ff: bool) {
    rows.sort_by(|a, b| {
        let (a, b) = (&a.entry, &b.entry);
        if ff && a.is_folder() != b.is_folder() {
            return b.is_folder().cmp(&a.is_folder());
        }
        let o = match col {
            SortCol::Name => crate::actions::natural_cmp(&a.name, &b.name),
            SortCol::Date => a.modified.cmp(&b.modified),
            SortCol::Kind => a.kind.cmp(&b.kind).then_with(|| crate::actions::natural_cmp(&a.name, &b.name)),
            SortCol::Size => a.size.cmp(&b.size),
        };
        if asc { o } else { o.reverse() }
    });
}

fn this_pc_rows() -> Vec<Row> {
    let snap = g(|g| g.snap.clone());
    let mut rows = vec![];
    let mk = |name: String, path: PathBuf, is_dir: bool, kind: String| Entry {
        name,
        path,
        is_dir,
        is_package: false,
        is_symlink: false,
        hidden: false,
        size: 0,
        modified: None,
        ext: String::new(),
        kind,
    };
    for v in snap.volumes.iter().filter(|v| v.kind != VolKind::Network).chain(snap.volumes.iter().filter(|v| v.kind == VolKind::Network)) {
        let e = mk(v.name.clone(), v.path.clone(), true, v.kind_label().into());
        let used = if v.total > 0 { 100 - (v.free * 100 / v.total) } else { 0 };
        rows.push(Row {
            date: format!("{} · {}", v.kind_label(), v.fs_type),
            kind: format!("{} 可用（已用 {used}%）", fsops::human_size(v.free)),
            size: fsops::human_size(v.total),
            icon_key: format!("p:{}", v.path.display()),
            entry: e,
            what: RowWhat::Volume(v.clone()),
        });
    }
    for u in &snap.unmounted {
        rows.push(Row {
            entry: mk(format!("{}（未装载）", u.name), PathBuf::from(format!("/dev/{}", u.id)), false, "未装载".into()),
            date: "外置磁盘 · 未装载".into(),
            kind: "双击装载".into(),
            size: fsops::human_size(u.size),
            icon_key: "sym:externaldrive.badge.plus".into(),
            what: RowWhat::Unmounted(u.clone()),
        });
    }
    for c in &snap.clouds {
        rows.push(Row {
            entry: mk(c.name.clone(), c.path.clone(), true, "云盘".into()),
            date: "云盘".into(),
            kind: config::tilde(&c.path),
            size: String::new(),
            icon_key: format!("p:{}", c.path.display()),
            what: RowWhat::Cloud(c.clone()),
        });
    }
    rows.push(Row {
        entry: mk("连接服务器…".into(), PathBuf::from("/Volumes"), false, String::new()),
        date: "网络位置".into(),
        kind: "SMB · AFP · NFS · WebDAV · FTP".into(),
        size: String::new(),
        icon_key: "sym:network".into(),
        what: RowWhat::Connect,
    });
    rows
}

/// How a folder's rows are made (all plain values, so it can run on another thread).
struct DirJob {
    path: PathBuf,
    show_hidden: bool,
    sort: (SortCol, bool),
    folders_first: bool,
    group: crate::groups::GroupBy,
    collapsed: std::collections::HashSet<String>,
}

type DirResult = (Vec<Row>, Option<String>, Option<SystemTime>);

impl DirJob {
    fn new(b: &Browser, path: &Path) -> DirJob {
        let (show_hidden, sort, folders_first, group) = g(|g| (g.cfg.show_hidden, g.sort, g.cfg.folders_first, g.group));
        DirJob { path: path.to_path_buf(), show_hidden, sort, folders_first, group, collapsed: b.d.borrow().collapsed.clone() }
    }

    fn run(self) -> DirResult {
        let mtime = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        match fsops::read_dir(&self.path, self.show_hidden) {
            Ok(v) => {
                let mut rows: Vec<Row> = v.into_iter().map(|e| file_row(e, false)).collect();
                sort_rows_by(&mut rows, self.sort.0, self.sort.1, self.folders_first);
                (crate::groups::group_rows(rows, self.group, &self.collapsed), None, mtime)
            }
            Err(e) => (vec![], Some(e), mtime),
        }
    }
}

/// Reads the folder on a background thread; the window keeps responding and shows the
/// result when it is ready (unless the person has gone somewhere else meanwhile).
pub fn reload_async(b: &Rc<Browser>, select: Vec<PathBuf>, scroll_top: bool) {
    let Loc::Dir(path) = b.loc() else {
        reload(b);
        after_load(b, &select, scroll_top);
        return;
    };
    let job = DirJob::new(b, &path);
    let ticket = {
        let mut d = b.d.borrow_mut();
        d.load_gen += 1;
        d.loading = true;
        d.load_gen
    };
    // The path bar, title and sidebar follow at once; the files follow when read.
    update_chrome(b);
    let id = b.id;
    std::thread::spawn(move || {
        let result = job.run();
        dispatch2::DispatchQueue::main().exec_async(move || {
            with(id, |b| finish_load(b, ticket, result, select, scroll_top));
        });
    });
}

fn finish_load(b: &Rc<Browser>, ticket: u64, (rows, error, mtime): DirResult, select: Vec<PathBuf>, scroll_top: bool) {
    let keep = if select.is_empty() && !scroll_top { selected_paths(b) } else { select.clone() };
    {
        let mut d = b.d.borrow_mut();
        if d.load_gen != ticket {
            return; // an older load finishing late
        }
        d.rows = rows;
        d.error = error;
        d.dir_mtime = mtime;
        d.loading = false;
    }
    let loc = b.loc();
    let v = b.v();
    set_columns(b, &loc);
    v.table.reloadData();
    v.grid.reloadData();
    request_thumbs(b);
    select_paths(b, &keep, !select.is_empty());
    after_load(b, &select, scroll_top);
    update_chrome(b);
}

fn after_load(b: &Rc<Browser>, select: &[PathBuf], scroll_top: bool) {
    if !select.is_empty() {
        select_paths(b, select, true);
    } else if scroll_top {
        b.v().table.scrollRowToVisible(0);
        b.v().grid.scrollPoint(objc2_foundation::NSPoint::new(0.0, 0.0));
    }
}

/// Reads the location again and refreshes everything that shows it, keeping the selection.
pub fn reload(b: &Rc<Browser>) {
    let keep: Vec<PathBuf> = selected_paths(b);
    let loc = b.loc();
    let show_hidden = g(|g| g.cfg.show_hidden);
    let (rows, error, mtime) = match &loc {
        Loc::Dir(p) => DirJob::new(b, p).run(),
        Loc::ThisPc => {
            // Like Windows' "This PC": devices, cloud drives, network locations.
            let rows = this_pc_rows();
            let (mut dev, mut cloud, mut net) = (vec![], vec![], vec![]);
            for r in rows {
                match &r.what {
                    RowWhat::Volume(v) if v.kind == VolKind::Network => net.push(r),
                    RowWhat::Connect => net.push(r),
                    RowWhat::Cloud(_) => cloud.push(r),
                    _ => dev.push(r),
                }
            }
            let collapsed = b.d.borrow().collapsed.clone();
            (crate::groups::sections(vec![("设备和驱动器", dev), ("云盘", cloud), ("网络位置", net)], &collapsed), None, None)
        }
        Loc::Search(spec) => {
            let needs_start = {
                let d = b.d.borrow();
                !d.search.as_ref().map(|s| s.query == spec.query && s.scope == spec.scope && s.content == spec.content).unwrap_or(false)
            };
            if needs_start {
                let s = Search::start(&spec.query, spec.scope.clone(), spec.content);
                b.d.borrow_mut().search = Some(s);
            }
            let results: Vec<PathBuf> = b.d.borrow().search.as_ref().map(|s| s.results.clone()).unwrap_or_default();
            let mut rows: Vec<Row> = results.iter().filter_map(|p| Entry::from_path(p)).filter(|e| show_hidden || !e.hidden).map(|e| file_row(e, true)).collect();
            sort_rows(&mut rows);
            (group(b, rows), None, None)
        }
    };
    {
        let mut d = b.d.borrow_mut();
        d.rows = rows;
        d.error = error;
        d.dir_mtime = mtime;
        // This read is newer than anything still running in the background.
        d.load_gen += 1;
        d.loading = false;
    }
    let v = b.v();
    set_columns(b, &loc);
    v.table.reloadData();
    v.grid.reloadData();
    request_thumbs(b);
    select_paths(b, &keep, false);
    update_chrome(b);
}

pub fn resort(b: &Rc<Browser>) {
    if matches!(b.loc(), Loc::ThisPc) {
        return;
    }
    // Groups depend on the order too, so build the list again (search keeps its results).
    reload(b);
}

fn group(b: &Browser, rows: Vec<Row>) -> Vec<Row> {
    let by = g(|g| g.group);
    let collapsed = b.d.borrow().collapsed.clone();
    crate::groups::group_rows(rows, by, &collapsed)
}

/// Folds or unfolds one group.
pub fn toggle_group(b: &Rc<Browser>, label: &str) {
    {
        let mut d = b.d.borrow_mut();
        if !d.collapsed.remove(label) {
            d.collapsed.insert(label.to_string());
        }
    }
    reload(b);
}

/// Folds every group (true) or opens them all (false).
pub fn fold_all(b: &Rc<Browser>, fold: bool) {
    let labels: Vec<String> = b.d.borrow().rows.iter().filter_map(|r| match &r.what {
        RowWhat::Group { label, .. } => Some(label.clone()),
        _ => None,
    }).collect();
    {
        let mut d = b.d.borrow_mut();
        if fold {
            d.collapsed.extend(labels);
        } else {
            d.collapsed.clear();
        }
    }
    reload(b);
}

/// True while handling a mouse click (not a key press).
pub fn mouse_click_now() -> bool {
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm());
    app.currentEvent()
        .map(|e| matches!(e.r#type(), objc2_app_kit::NSEventType::LeftMouseDown | objc2_app_kit::NSEventType::LeftMouseUp))
        .unwrap_or(false)
}

fn set_columns(b: &Browser, loc: &Loc) {
    let titles = match loc {
        Loc::ThisPc => ["名称", "类型", "可用空间", "总大小"],
        Loc::Search(_) => ["名称", "修改日期", "位置", "大小"],
        Loc::Dir(_) => ["名称", "修改日期", "类型", "大小"],
    };
    let cols = b.v().table.tableColumns();
    for (i, c) in cols.iter().enumerate() {
        if let Some(t) = titles.get(i) {
            c.setTitle(&ns(t));
        }
    }
    b.v().table.headerView().map(|h| h.setNeedsDisplay(true));
}

pub fn select_paths(b: &Browser, paths: &[PathBuf], scroll: bool) {
    let set = NSMutableIndexSet::new();
    let mut first: Option<usize> = None;
    {
        let d = b.d.borrow();
        for (i, r) in d.rows.iter().enumerate() {
            if paths.contains(&r.entry.path) {
                set.addIndex(i);
                first.get_or_insert(i);
            }
        }
    }
    if b.d.borrow().mode == ViewMode::Details {
        b.v().table.selectRowIndexes_byExtendingSelection(&set, false);
        if scroll {
            if let Some(i) = first {
                b.v().table.scrollRowToVisible(i as isize);
            }
        }
    } else {
        let mut idx = vec![];
        let mut i = set.firstIndex();
        while i != NOT_FOUND {
            idx.push(i);
            i = set.indexGreaterThanIndex(i);
        }
        let ips = grid::index_set(&idx);
        b.v().grid.setSelectionIndexPaths(&ips);
        if scroll && !idx.is_empty() {
            b.v().grid.scrollToItemsAtIndexPaths_scrollPosition(&ips, objc2_app_kit::NSCollectionViewScrollPosition::NearestHorizontalEdge | objc2_app_kit::NSCollectionViewScrollPosition::Top);
        }
    }
}

/// Row numbers selected in whichever view is showing.
pub fn selected_indices(b: &Browser) -> Vec<usize> {
    let Some(v) = b.v.get() else { return vec![] };
    if b.d.borrow().mode != ViewMode::Details {
        return grid::selected_indices(&v.grid);
    }
    let set = v.table.selectedRowIndexes();
    let mut out = vec![];
    let mut i = set.firstIndex();
    while i != NOT_FOUND {
        out.push(i);
        i = set.indexGreaterThanIndex(i);
    }
    out
}

pub fn selected_paths(b: &Browser) -> Vec<PathBuf> {
    selected_rows(b).into_iter().filter(|r| matches!(r.what, RowWhat::File | RowWhat::Volume(_) | RowWhat::Cloud(_))).map(|r| r.entry.path).collect()
}

pub fn selected_rows(b: &Browser) -> Vec<Row> {
    let idx = selected_indices(b);
    let d = b.d.borrow();
    idx.into_iter().filter_map(|i| d.rows.get(i).cloned()).collect()
}

// ---------------------------------------------------------------------------
// View modes

/// The view that shows the files right now.
pub fn focus_files(b: &Browser) {
    let v = b.v();
    if b.d.borrow().mode == ViewMode::Details {
        v.window.makeFirstResponder(Some(&*v.table));
    } else {
        v.window.makeFirstResponder(Some(&*v.grid));
    }
}

/// Shows the table or the icon grid for `mode` (without reading the folder again).
fn show_mode(b: &Browser, mode: ViewMode) {
    let v = b.v();
    let details = mode == ViewMode::Details;
    v.table_scroll.setHidden(!details);
    v.grid_scroll.setHidden(details);
    if !details {
        grid::apply_layout(&v.grid, mode);
    }
    v.view_seg.setSelectedSegment(if details { 0 } else if mode == ViewMode::Large { 1 } else { -1 });
}

pub fn set_mode(b: &Rc<Browser>, mode: ViewMode) {
    let keep = selected_paths(b);
    b.d.borrow_mut().mode = mode;
    g(|g| {
        g.state.view_mode = mode.key().to_string();
        if g.shot.is_none() {
            g.state.save();
        }
    });
    show_mode(b, mode);
    let v = b.v();
    v.table.reloadData();
    v.grid.reloadData();
    request_thumbs(b);
    select_paths(b, &keep, true);
    focus_files(b);
}

fn request_thumbs(b: &Browser) {
    if !b.d.borrow().mode.uses_thumbs() {
        return;
    }
    let paths: Vec<PathBuf> = b.d.borrow().rows.iter().take(600).filter(|r| matches!(r.what, RowWhat::File)).map(|r| r.entry.path.clone()).collect();
    crate::thumbs::request(paths);
}

/// Thumbnails that just arrived: redraw those items.
pub fn thumbs_ready(b: &Browser, done: &[PathBuf]) {
    if !b.d.borrow().mode.uses_thumbs() {
        return;
    }
    let idx: Vec<usize> = b.d.borrow().rows.iter().enumerate().filter(|(_, r)| done.contains(&r.entry.path)).map(|(i, _)| i).collect();
    if !idx.is_empty() {
        b.v().grid.reloadItemsAtIndexPaths(&grid::index_set(&idx));
        // Reloading drops the items' selection look; put it back.
        let keep = grid::selected_indices(&b.v().grid);
        b.v().grid.setSelectionIndexPaths(&grid::index_set(&keep));
    }
}

/// Title, path bar, back/forward buttons, search options and status line.
pub fn update_chrome(b: &Rc<Browser>) {
    let v = b.v();
    let (loc, can_back, can_fwd) = {
        let d = b.d.borrow();
        (d.loc.clone(), !d.back.is_empty(), !d.fwd.is_empty())
    };
    v.back.setEnabled(can_back);
    v.fwd.setEnabled(can_fwd);
    v.up.setEnabled(!matches!(loc, Loc::ThisPc));
    let title = loc_title(&loc);
    let active = is_active(b);
    if active {
        v.window.setTitle(&ns(&title));
    }
    match &loc {
        Loc::Dir(p) => {
            if active {
                let url = NSURL::fileURLWithPath_isDirectory(&ns(&p.to_string_lossy()), true);
                v.window.setRepresentedURL(Some(&url));
            }
            v.search.setPlaceholderString(Some(&ns(&format!("在“{title}”中搜索"))));
        }
        Loc::ThisPc => {
            if active {
                v.window.setRepresentedURL(None);
            }
            v.search.setPlaceholderString(Some(&ns("搜索整台 Mac")));
        }
        Loc::Search(_) => {
            if active {
                v.window.setRepresentedURL(None);
            }
        }
    }
    set_crumbs(b, &loc);
    let searching = matches!(loc, Loc::Search(_));
    v.search_box.setHidden(!searching);
    if let Loc::Search(s) = &loc {
        v.scope_seg.setSelectedSegment(if s.scope.is_some() { 0 } else { 1 });
        v.scope_seg.setEnabled_forSegment(s.scope.is_some() || b.d.borrow().back.iter().any(|l| l.dir().is_some()), 0);
        v.match_seg.setSelectedSegment(if s.content { 1 } else { 0 });
        v.search.setStringValue(&ns(&s.query));
    } else {
        v.search.setStringValue(&ns(""));
    }
    sync_side(b);
    update_status(b);
}

pub fn update_status(b: &Rc<Browser>) {
    let Some(v) = b.v.get() else { return };
    crate::preview::follow_selection(selected_paths(b));
    let (text, err) = {
        let d = b.d.borrow();
        if let Some((m, e, at)) = &d.status_msg {
            if at.elapsed().as_secs_f32() < if *e { 6.0 } else { 3.5 } {
                (m.clone(), *e)
            } else {
                (String::new(), false)
            }
        } else {
            (String::new(), false)
        }
    };
    let text = if !text.is_empty() {
        text
    } else {
        let sel = selected_rows(b);
        let d = b.d.borrow();
        let n = d.rows.iter().filter(|r| !matches!(r.what, RowWhat::Group { .. })).count();
        let mut s = match &d.loc {
            Loc::ThisPc => format!("{} 个位置", n),
            Loc::Search(_) => match &d.search {
                Some(se) if !se.done => format!("正在用 Spotlight 搜索… 已找到 {n} 个"),
                _ => format!("{n} 个结果"),
            },
            Loc::Dir(_) if d.loading => "正在读取…".to_string(),
            Loc::Dir(_) => match &d.error {
                Some(e) => e.clone(),
                None => format!("{n} 个项目"),
            },
        };
        if !sel.is_empty() {
            s.push_str(&format!("，已选择 {} 个", sel.len()));
            let files: Vec<&Row> = sel.iter().filter(|r| matches!(r.what, RowWhat::File) && !r.entry.is_dir).collect();
            if !files.is_empty() {
                s.push_str(&format!("（{}）", fsops::human_size(files.iter().map(|r| r.entry.size).sum())));
            }
        }
        if let Loc::Dir(dir) = &d.loc {
            let free = g(|g| g.snap.volumes.iter().filter(|v| dir.starts_with(&v.path)).max_by_key(|v| v.path.as_os_str().len()).map(|v| v.free));
            if let Some(f) = free {
                s.push_str(&format!("，{} 可用", fsops::human_size(f)));
            }
        }
        s
    };
    v.status.setStringValue(&ns(&text));
    v.status.setTextColor(Some(&*(if err { NSColor::systemRedColor() } else { NSColor::secondaryLabelColor() })));
    if b.d.borrow().error.is_some() {
        v.status.setTextColor(Some(&NSColor::systemOrangeColor()));
    }
}

pub fn loc_title(loc: &Loc) -> String {
    match loc {
        Loc::Dir(p) => {
            if *p == config::home() {
                "主目录".into()
            } else {
                crate::mac::display_name(p)
            }
        }
        Loc::ThisPc => "此电脑".into(),
        Loc::Search(s) => format!("搜索“{}”", s.query),
    }
}

pub fn address_text(loc: &Loc) -> String {
    match loc {
        Loc::Dir(d) => d.to_string_lossy().to_string(),
        Loc::ThisPc => "此电脑".into(),
        Loc::Search(s) => s.scope.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "此电脑".into()),
    }
}

// ---------------------------------------------------------------------------
// Navigation

pub fn go(b: &Rc<Browser>, loc: Loc) {
    go_with(b, loc, vec![]);
}

/// Goes to `loc` and selects `select` there once it is shown.
pub fn go_with(b: &Rc<Browser>, loc: Loc, select: Vec<PathBuf>) {
    {
        let mut d = b.d.borrow_mut();
        if d.loc == loc {
            return;
        }
        let old = std::mem::replace(&mut d.loc, loc.clone());
        d.back.push(old);
        d.fwd.clear();
        if !matches!(loc, Loc::Search(_)) {
            d.search = None;
        }
        d.renaming = None;
    }
    after_nav(b, select);
}

/// After moving somewhere: load it in the background. Keyboard focus stays where the
/// person is (the sidebar after a sidebar click, the files after opening a folder).
fn after_nav(b: &Rc<Browser>, select: Vec<PathBuf>) {
    unsafe { b.v().table.deselectAll(None) };
    b.v().grid.setSelectionIndexPaths(&NSSet::new());
    reload_async(b, select, true);
}

pub fn go_back(b: &Rc<Browser>) {
    let from = {
        let mut d = b.d.borrow_mut();
        let Some(l) = d.back.pop() else { return };
        let cur = std::mem::replace(&mut d.loc, l);
        d.fwd.push(cur.clone());
        cur
    };
    let select = match from {
        Loc::Dir(p) => vec![p],
        _ => vec![],
    };
    after_nav(b, select);
}

pub fn go_forward(b: &Rc<Browser>) {
    {
        let mut d = b.d.borrow_mut();
        let Some(l) = d.fwd.pop() else { return };
        let cur = std::mem::replace(&mut d.loc, l);
        d.back.push(cur);
    }
    after_nav(b, vec![]);
}

pub fn go_up(b: &Rc<Browser>) {
    match b.loc() {
        Loc::Dir(p) => match p.parent() {
            Some(parent) => go_with(b, Loc::Dir(parent.to_path_buf()), vec![p.clone()]),
            None => go(b, Loc::ThisPc),
        },
        Loc::Search(s) => go(b, s.scope.map(Loc::Dir).unwrap_or(Loc::ThisPc)),
        Loc::ThisPc => {}
    }
}

pub fn new_tab(b: &Rc<Browser>, loc: Loc) {
    open_window(loc, Some(b));
}

/// Opens `loc` in a right-hand pane (splitting the window first if needed).
pub fn open_in_split(b: &Rc<Browser>, loc: Loc) {
    if other_pane(b).is_none() {
        toggle_split(b);
    }
    if let Some(o) = other_pane(b) {
        go(&o, loc);
        set_active(&o);
        focus_files(&o);
    }
}

pub fn open_selection(b: &Rc<Browser>) {
    let rows = selected_rows(b);
    if rows.is_empty() {
        return;
    }
    if rows.len() == 1 {
        return open_row(b, &rows[0]);
    }
    for r in &rows {
        match &r.what {
            RowWhat::File if r.entry.is_folder() => new_tab(b, Loc::Dir(r.entry.path.clone())),
            RowWhat::File => actions::open_path(&r.entry.path),
            _ => {}
        }
    }
}

pub fn open_row(b: &Rc<Browser>, r: &Row) {
    match &r.what {
        RowWhat::File => {
            let e = &r.entry;
            if e.is_folder() {
                go(b, Loc::Dir(e.path.clone()));
            } else if matches!(e.ext.as_str(), "dmg" | "iso" | "sparsebundle" | "sparseimage") {
                actions::attach_image(&e.path);
            } else {
                actions::open_path(&e.path);
            }
        }
        RowWhat::Volume(v) => go(b, Loc::Dir(v.path.clone())),
        RowWhat::Cloud(c) => go(b, Loc::Dir(c.path.clone())),
        RowWhat::Unmounted(u) => actions::mount_partition(&u.id, &u.name),
        RowWhat::Connect => crate::dialogs::connect_server(),
        RowWhat::Group { label, .. } => toggle_group(b, label),
    }
}

/// Folder for "open terminal here": the selected folder, else the current one.
pub fn tool_dir(b: &Rc<Browser>) -> PathBuf {
    let sel = selected_paths(b);
    if sel.len() == 1 && sel[0].is_dir() && !crate::mac::is_package(&sel[0]) {
        return sel[0].clone();
    }
    b.cwd().unwrap_or_else(config::home)
}

pub fn leave_volume(b: &Rc<Browser>, vol: &Path) {
    for x in all_browsers() {
        if x.cwd().map(|c| c.starts_with(vol)).unwrap_or(false) {
            x.d.borrow_mut().loc = Loc::ThisPc;
            reload(&x);
        }
    }
    let _ = b;
}

pub fn navigate_text(b: &Rc<Browser>, text: &str) {
    let s = text.trim();
    if s.is_empty() {
        return;
    }
    let lower = s.to_lowercase();
    if s == "此电脑" || lower == "computer" || lower == "this pc" {
        return go(b, Loc::ThisPc);
    }
    if ["smb://", "afp://", "nfs://", "ftp://", "cifs://", "vnc://"].iter().any(|p| lower.starts_with(p)) {
        return actions::connect(s);
    }
    let s2 = s.strip_prefix("file://").unwrap_or(s);
    let mut p = config::expand_tilde(s2);
    if p.is_relative() {
        if let Some(c) = b.cwd() {
            p = c.join(p);
        }
    }
    if p.is_dir() {
        go(b, Loc::Dir(p));
    } else if p.exists() {
        if let Some(parent) = p.parent() {
            go_with(b, Loc::Dir(parent.to_path_buf()), vec![p.clone()]);
        }
        actions::open_path(&p);
    } else {
        actions::toast_err(&format!("找不到“{s}”。请检查拼写并重试。"));
    }
}

fn path_clicked(b: &Rc<Browser>) {
    set_active(b);
    let v = b.v();
    let Some(clicked) = v.path.clickedPathItem() else { return begin_address_edit(b) };
    let items = v.path.pathItems();
    let idx = items.iter().position(|it| Retained::as_ptr(&it) == Retained::as_ptr(&clicked));
    let target = idx.and_then(|i| b.d.borrow().crumbs.get(i).cloned());
    let last = idx.map(|i| i + 1 == items.len()).unwrap_or(true);
    match target {
        _ if last => begin_address_edit(b),
        Some(Some(p)) => go(b, Loc::Dir(p)),
        Some(None) => go(b, Loc::ThisPc),
        None => begin_address_edit(b),
    }
}

/// Path bar parts: 此电脑 › disk › folders… (a path on another disk starts at that disk).
fn crumbs_for(loc: &Loc) -> Vec<(String, Option<PathBuf>)> {
    let mut out: Vec<(String, Option<PathBuf>)> = vec![("此电脑".into(), None)];
    let add_path = |out: &mut Vec<(String, Option<PathBuf>)>, d: &Path| {
        let mut chain: Vec<PathBuf> = d.ancestors().map(|a| a.to_path_buf()).collect();
        chain.reverse();
        if chain.len() >= 3 && chain[1] == Path::new("/Volumes") {
            chain.drain(0..2);
        }
        for p in chain {
            let name = if p == config::home() { crate::mac::display_name(&p) } else { crate::mac::display_name(&p) };
            out.push((name, Some(p)));
        }
    };
    match loc {
        Loc::ThisPc => {}
        Loc::Dir(d) => add_path(&mut out, d),
        Loc::Search(s) => {
            if let Some(sc) = &s.scope {
                add_path(&mut out, sc);
            }
            out.push((format!("搜索“{}”", s.query), s.scope.clone()));
        }
    }
    out
}

fn set_crumbs(b: &Browser, loc: &Loc) {
    let parts = crumbs_for(loc);
    let mut items = vec![];
    for (i, (title, path)) in parts.iter().enumerate() {
        let it = objc2_app_kit::NSPathControlItem::new();
        it.setTitle(&ns(title));
        let img = match path {
            None => kit::symbol("desktopcomputer"),
            Some(_) if matches!(loc, Loc::Search(_)) && i + 1 == parts.len() => kit::symbol("magnifyingglass"),
            Some(p) => Some(objc2_app_kit::NSWorkspace::sharedWorkspace().iconForFile(&ns(&p.to_string_lossy()))),
        };
        if let Some(img) = img {
            img.setSize(objc2_foundation::NSSize::new(16.0, 16.0));
            it.setImage(Some(&img));
        }
        items.push(it);
    }
    b.d.borrow_mut().crumbs = parts.into_iter().map(|(_, p)| p).collect();
    b.v().path.setPathItems(&NSArray::from_retained_slice(&items));
}

pub fn begin_address_edit(b: &Rc<Browser>) {
    set_active(b);
    let v = b.v();
    let text = address_text(&b.loc());
    v.addr.setStringValue(&ns(&text));
    v.path.setHidden(true);
    v.addr.setHidden(false);
    v.window.makeFirstResponder(Some(&*v.addr));
    if let Some(ed) = v.addr.currentEditor() {
        unsafe { ed.selectAll(None) };
    }
}

fn end_address_edit(b: &Rc<Browser>) {
    let v = b.v();
    if v.addr.isHidden() {
        return;
    }
    v.addr.setHidden(true);
    v.path.setHidden(false);
    focus_files(b);
}

/// Tab in the address bar: complete the folder name.
fn complete_address(b: &Rc<Browser>) {
    let v = b.v();
    let text = v.addr.stringValue().to_string();
    let expanded = config::expand_tilde(text.trim());
    let s = expanded.to_string_lossy().to_string();
    let (dir, prefix) = if s.ends_with('/') {
        (PathBuf::from(&s), String::new())
    } else {
        match (expanded.parent(), expanded.file_name()) {
            (Some(par), Some(f)) => (par.to_path_buf(), f.to_string_lossy().to_lowercase()),
            _ => return,
        }
    };
    let mut subs: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .filter(|p| {
                    let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    n.starts_with(&prefix) && (prefix.starts_with('.') || !n.starts_with('.'))
                })
                .collect()
        })
        .unwrap_or_default();
    subs.sort_by(|a, c| actions::natural_cmp(&a.to_string_lossy(), &c.to_string_lossy()));
    if let Some(first) = subs.first() {
        let t = format!("{}/", first.to_string_lossy());
        v.addr.setStringValue(&ns(&t));
        if let Some(ed) = v.addr.currentEditor() {
            ed.setSelectedRange(objc2_foundation::NSRange::new(t.chars().count() * 0 + t.encode_utf16().count(), 0));
        }
    } else {
        objc2_app_kit::NSBeep();
    }
}

fn search_entered(b: &Rc<Browser>) {
    set_active(b);
    let q = b.v().search.stringValue().to_string();
    let q = q.trim().to_string();
    let loc = b.loc();
    if q.is_empty() {
        if let Loc::Search(s) = loc {
            go(b, s.scope.map(Loc::Dir).unwrap_or(Loc::ThisPc));
        }
        return;
    }
    let (scope, content) = match &loc {
        Loc::Dir(p) => (Some(p.clone()), false),
        Loc::Search(s) => (s.scope.clone(), s.content),
        Loc::ThisPc => (None, false),
    };
    go(b, Loc::Search(SearchSpec { query: q, scope, content }));
}

fn search_options_changed(b: &Rc<Browser>) {
    let Loc::Search(spec) = b.loc() else { return };
    let v = b.v();
    let whole_mac = v.scope_seg.selectedSegment() == 1;
    let content = v.match_seg.selectedSegment() == 1;
    let scope = if whole_mac {
        None
    } else {
        spec.scope.clone().or_else(|| b.d.borrow().back.iter().rev().find_map(|l| l.dir().map(|d| d.to_path_buf())))
    };
    {
        let mut d = b.d.borrow_mut();
        d.loc = Loc::Search(SearchSpec { query: spec.query.clone(), scope, content });
        d.search = None;
    }
    reload(b);
}

// ---------------------------------------------------------------------------
// Renaming in place

pub fn start_rename_selected(b: &Rc<Browser>) {
    let rows = selected_rows(b);
    if rows.len() != 1 || !matches!(rows[0].what, RowWhat::File) {
        return;
    }
    start_rename(b, &rows[0].entry.path);
}

pub fn start_rename(b: &Rc<Browser>, path: &Path) {
    let idx = b.d.borrow().rows.iter().position(|r| r.entry.path == path);
    let Some(i) = idx else { return };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    b.d.borrow_mut().renaming = Some((path.to_path_buf(), name.clone()));
    let v = b.v();
    select_paths(b, &[path.to_path_buf()], true);
    let tf = if b.d.borrow().mode == ViewMode::Details {
        let Some(view) = v.table.viewAtColumn_row_makeIfNecessary(0, i as isize, true) else { return };
        let Ok(cell) = view.downcast::<NSTableCellView>() else { return };
        unsafe { cell.textField() }
    } else {
        v.grid.layoutSubtreeIfNeeded();
        v.grid.itemAtIndex(i).and_then(|it| it.textField())
    };
    let Some(tf) = tf else { return };
    tf.setEditable(true);
    unsafe { tf.setDelegate(Some(ProtocolObject::from_ref(&*v.delegate))) };
    v.window.makeFirstResponder(Some(&tf));
    // Select the name without its extension, like Finder.
    let stem_units = match name.rfind('.') {
        Some(k) if k > 0 && !path.is_dir() => name[..k].encode_utf16().count(),
        _ => name.encode_utf16().count(),
    };
    if let Some(ed) = tf.currentEditor() {
        ed.setSelectedRange(objc2_foundation::NSRange::new(0, stem_units));
    }
}

/// Finishes a rename; `None` cancels it.
fn commit_rename(b: &Rc<Browser>, text: Option<String>) {
    let Some((path, _old)) = b.d.borrow_mut().renaming.take() else { return };
    match text {
        Some(t) => actions::rename(&path, &t),
        None => {}
    }
    reload(b);
    focus_files(b);
}

#[allow(dead_code)]
fn unused(_: &AnyObject) {}
