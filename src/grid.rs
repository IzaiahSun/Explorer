//! The icon views (extra large / large / medium / small icons, list, tiles): a native
//! NSCollectionView whose items show Finder icons or Quick Look thumbnails.

use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{ClassType, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBox, NSBoxType, NSCollectionView, NSCollectionViewFlowLayout, NSCollectionViewItem,
    NSCollectionViewScrollDirection, NSColor, NSEvent, NSEventModifierFlags, NSFont, NSImageScaling, NSImageView, NSLineBreakMode,
    NSMenu, NSTextAlignment, NSTextField, NSView,
};
use objc2_foundation::{NSIndexPath, NSSet, NSSize};

use crate::browser::{self, Browser, Row, RowWhat};
use crate::kit::{self, mtm, ns, rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    XLarge,
    Large,
    Medium,
    Small,
    List,
    Details,
    Tiles,
}

impl ViewMode {
    /// (mode, name, SF Symbol, menu shortcut)
    pub const ALL: [(ViewMode, &'static str, &'static str, &'static str); 7] = [
        (ViewMode::XLarge, "超大图标", "photo.on.rectangle", "⌘1"),
        (ViewMode::Large, "大图标", "square.grid.2x2", "⌘2"),
        (ViewMode::Medium, "中等图标", "square.grid.3x3", "⌘3"),
        (ViewMode::Small, "小图标", "square.grid.4x3.fill", "⌘4"),
        (ViewMode::List, "列表", "list.bullet.indent", "⌘5"),
        (ViewMode::Details, "详细信息", "list.bullet.rectangle", "⌘6"),
        (ViewMode::Tiles, "平铺", "rectangle.grid.1x2", "⌘7"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|m| m.0 == self).map(|m| m.1).unwrap_or("详细信息")
    }
    pub fn symbol(self) -> &'static str {
        Self::ALL.iter().find(|m| m.0 == self).map(|m| m.2).unwrap_or("list.bullet")
    }
    pub fn key(self) -> &'static str {
        match self {
            ViewMode::XLarge => "xlarge",
            ViewMode::Large => "large",
            ViewMode::Medium => "medium",
            ViewMode::Small => "small",
            ViewMode::List => "list",
            ViewMode::Details => "details",
            ViewMode::Tiles => "tiles",
        }
    }
    pub fn from_key(s: &str) -> ViewMode {
        Self::ALL.iter().map(|m| m.0).find(|m| m.key() == s).unwrap_or(ViewMode::Details)
    }
    /// Pictures, videos and documents show a preview instead of a plain icon.
    pub fn uses_thumbs(self) -> bool {
        matches!(self, ViewMode::XLarge | ViewMode::Large | ViewMode::Medium | ViewMode::Tiles)
    }
    pub fn item_size(self) -> NSSize {
        match self {
            ViewMode::XLarge => NSSize::new(236.0, 262.0),
            ViewMode::Large => NSSize::new(140.0, 160.0),
            ViewMode::Medium => NSSize::new(100.0, 108.0),
            ViewMode::Small => NSSize::new(210.0, 24.0),
            ViewMode::List => NSSize::new(250.0, 24.0),
            ViewMode::Tiles => NSSize::new(290.0, 68.0),
            ViewMode::Details => NSSize::new(100.0, 24.0),
        }
    }
    fn icon(self) -> f64 {
        match self {
            ViewMode::XLarge => 208.0,
            ViewMode::Large => 104.0,
            ViewMode::Medium => 56.0,
            ViewMode::Tiles => 52.0,
            _ => 16.0,
        }
    }
    pub fn is_icon_grid(self) -> bool {
        matches!(self, ViewMode::XLarge | ViewMode::Large | ViewMode::Medium)
    }
}

// ---------------------------------------------------------------------------
// One item. Its view's subviews are: [0] selection background, [1] picture, [2] name,
// [3] second line, [4] third line.

define_class!(
    #[unsafe(super(NSCollectionViewItem, objc2_app_kit::NSViewController, objc2_app_kit::NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXGridItem"]
    pub struct GridItem;

    impl GridItem {
        #[unsafe(method(loadView))]
        fn load_view(&self) {
            let m = mtm();
            let v = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, 100.0, 100.0));
            let bg = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, 0.0, 100.0, 100.0));
            bg.setBoxType(NSBoxType::Custom);
            bg.setBorderWidth(0.0);
            bg.setCornerRadius(8.0);
            bg.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
            bg.setFillColor(&NSColor::selectedContentBackgroundColor().colorWithAlphaComponent(0.25));
            bg.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
            bg.setHidden(true);
            v.addSubview(&bg);
            let iv = NSImageView::initWithFrame(NSImageView::alloc(m), rect(0.0, 0.0, 16.0, 16.0));
            iv.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            v.addSubview(&iv);
            let name = NSTextField::wrappingLabelWithString(&ns(""), m);
            v.addSubview(&name);
            for _ in 0..2 {
                let l = kit::secondary_label("", 11.0);
                v.addSubview(&l);
            }
            // [5] disk usage bar (disks only)
            let bar = kit::capacity_bar(rect(0.0, 0.0, 100.0, 8.0));
            bar.setHidden(true);
            v.addSubview(&bar);
            self.setView(&v);
            self.setImageView(Some(&iv));
            self.setTextField(Some(&name));
        }

        #[unsafe(method(setSelected:))]
        fn set_selected(&self, selected: bool) {
            unsafe {
                let _: () = msg_send![super(self), setSelected: selected];
            }
            show_selection(self, selected);
        }
    }
);

fn subviews(item: &NSCollectionViewItem) -> Vec<Retained<NSView>> {
    item.view().subviews().iter().collect()
}

fn show_selection(item: &NSCollectionViewItem, selected: bool) {
    if let Some(bg) = subviews(item).first() {
        bg.setHidden(!selected);
    }
}

/// Lays the item out for the view mode and fills it with a row.
fn fill(item: &NSCollectionViewItem, mode: ViewMode, r: &Row, dim: bool) {
    let subs = subviews(item);
    if subs.len() < 6 {
        return;
    }
    let bar = subs[5].clone().downcast::<objc2_app_kit::NSLevelIndicator>().ok();
    if let Some(bar) = &bar {
        bar.setHidden(true);
    }
    let vol = match &r.what {
        RowWhat::Volume(v) => Some(v.clone()),
        _ => None,
    };
    let size = mode.item_size();
    let (w, h) = (size.width, size.height);
    let s = mode.icon();
    let iv = subs[1].clone().downcast::<NSImageView>().ok();
    let name = subs[2].clone().downcast::<NSTextField>().ok();
    let d1 = subs[3].clone().downcast::<NSTextField>().ok();
    let d2 = subs[4].clone().downcast::<NSTextField>().ok();
    let (Some(iv), Some(name), Some(d1), Some(d2)) = (iv, name, d1, d2) else { return };

    if let RowWhat::Group { label, count, collapsed } = &r.what {
        // Group header: a chevron and "label（count）" across the whole width.
        let w = item.view().frame().size.width;
        let h = item.view().frame().size.height;
        iv.setImage(kit::symbol(if *collapsed { "chevron.right" } else { "chevron.down" }).as_deref());
        iv.setContentTintColor(Some(&*NSColor::secondaryLabelColor()));
        iv.setAlphaValue(1.0);
        iv.setFrame(rect(6.0, (h - 12.0) / 2.0, 12.0, 12.0));
        name.setStringValue(&ns(&format!("{label}（{count}）")));
        name.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        name.setTextColor(Some(&*NSColor::controlAccentColor()));
        name.setAlignment(NSTextAlignment::Left);
        name.setMaximumNumberOfLines(1);
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setFrame(rect(24.0, (h - 18.0) / 2.0, (w - 30.0).max(40.0), 18.0));
        d1.setHidden(true);
        d2.setHidden(true);
        show_selection(item, false);
        return;
    }

    // Picture: a thumbnail when there is one, else the Finder icon.
    let img = if mode.uses_thumbs() && matches!(r.what, RowWhat::File) {
        crate::thumbs::image(&r.entry.path)
    } else {
        None
    };
    let img = img.or_else(|| match r.icon_key.strip_prefix("sym:") {
        Some(sym) => kit::symbol(sym),
        None => Some(kit::file_icon(&r.entry.path, &r.icon_key)),
    });
    iv.setImage(img.as_deref());
    let accent = NSColor::controlAccentColor();
    iv.setContentTintColor(if r.icon_key.starts_with("sym:") { Some(&*accent) } else { None });
    iv.setAlphaValue(if dim { 0.5 } else { 1.0 });
    name.setStringValue(&ns(&r.entry.name));
    name.setTextColor(Some(&*if dim { NSColor::secondaryLabelColor() } else { NSColor::labelColor() }));

    if mode.is_icon_grid() {
        iv.setFrame(rect((w - s) / 2.0, h - s - 6.0, s, s));
        name.setFont(Some(&NSFont::systemFontOfSize(12.0)));
        name.setAlignment(NSTextAlignment::Center);
        name.setMaximumNumberOfLines(2);
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.cell().map(|c| c.setTruncatesLastVisibleLine(true));
        name.setFrame(rect(4.0, 2.0, w - 8.0, h - s - 12.0));
        d1.setHidden(true);
        d2.setHidden(true);
        if let (Some(v), Some(bar)) = (&vol, &bar) {
            name.setMaximumNumberOfLines(1);
            name.setFrame(rect(4.0, 14.0, w - 8.0, h - s - 24.0));
            bar.setFrame(rect(12.0, 4.0, w - 24.0, 7.0));
            kit::set_usage(&bar, kit::used_fraction(v.free, v.total));
            bar.setToolTip(Some(&ns(&format!("{} 可用，共 {}", crate::fsops::human_size(v.free), crate::fsops::human_size(v.total)))));
            bar.setHidden(false);
        }
    } else if mode == ViewMode::Tiles {
        iv.setFrame(rect(8.0, (h - s) / 2.0, s, s));
        name.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        name.setAlignment(NSTextAlignment::Left);
        name.setMaximumNumberOfLines(1);
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let x = s + 16.0;
        name.setFrame(rect(x, h - 25.0, w - x - 6.0, 18.0));
        let (l2, l3) = match &r.what {
            RowWhat::File => (r.entry.kind.clone(), if r.entry.is_dir { r.date.clone() } else { r.size.clone() }),
            _ => (r.date.clone(), r.kind.clone()),
        };
        d1.setStringValue(&ns(&l2));
        d2.setStringValue(&ns(&l3));
        d1.setFrame(rect(x, h - 42.0, w - x - 6.0, 15.0));
        d2.setFrame(rect(x, h - 58.0, w - x - 6.0, 15.0));
        d1.setHidden(false);
        d2.setHidden(false);
        if let (Some(v), Some(bar)) = (&vol, &bar) {
            // Like Windows' This PC: name, usage bar, "X free of Y".
            bar.setFrame(rect(x, h - 40.0, (w - x - 14.0).min(190.0), 9.0));
            kit::set_usage(&bar, kit::used_fraction(v.free, v.total));
            bar.setHidden(false);
            d1.setHidden(true);
            d2.setStringValue(&ns(&format!("{} 可用，共 {}", crate::fsops::human_size(v.free), crate::fsops::human_size(v.total))));
        }
    } else {
        iv.setFrame(rect(4.0, (h - s) / 2.0, s, s));
        name.setFont(Some(&NSFont::systemFontOfSize(13.0)));
        name.setAlignment(NSTextAlignment::Left);
        name.setMaximumNumberOfLines(1);
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        name.setFrame(rect(s + 10.0, (h - 17.0) / 2.0, w - s - 14.0, 17.0));
        d1.setHidden(true);
        d2.setHidden(true);
    }
    name.setEditable(false);
    show_selection(item, item.isSelected());
}

pub fn item_for(b: Option<Rc<Browser>>, cv: &NSCollectionView, ip: &NSIndexPath) -> Retained<NSCollectionViewItem> {
    let item = cv.makeItemWithIdentifier_forIndexPath(&ns("item"), ip);
    let Some(b) = b else { return item };
    let i = ip.indexAtPosition(1);
    let mode = b.d.borrow().mode;
    let row = b.d.borrow().rows.get(i).cloned();
    if let Some(r) = row {
        let cut = crate::actions::g(|g| g.cut.as_ref().map(|(v, _)| v.contains(&r.entry.path)).unwrap_or(false));
        fill(&item, mode, &r, cut || r.entry.hidden);
    }
    item
}

// ---------------------------------------------------------------------------
// The collection view: Return / Space / Backspace / F2, double-click and right-click.

define_class!(
    #[unsafe(super(NSCollectionView, NSView, objc2_app_kit::NSResponder, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXGrid"]
    pub struct Grid;

    impl Grid {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let code = event.keyCode();
            let flags = event.modifierFlags();
            let cmd = flags.contains(NSEventModifierFlags::Command);
            let opt = flags.contains(NSEventModifierFlags::Option);
            if let Some(b) = browser::by_view(self) {
                match code {
                    48 if !cmd && !opt && !flags.contains(NSEventModifierFlags::Control) => {
                        if browser::switch_pane(&b) {
                            return;
                        }
                    }
                    36 | 76 if !cmd => return browser::open_selection(&b),
                    49 if !cmd => return crate::actions::quick_look(browser::selected_paths(&b)),
                    51 if !cmd && !opt => return browser::go_up(&b),
                    120 => return browser::start_rename_selected(&b),
                    125 if cmd => return browser::open_selection(&b),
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
                if let Some(b) = browser::by_view(self) {
                    browser::set_active(&b);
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

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            unsafe {
                let _: () = msg_send![super(self), mouseDown: event];
            }
            if event.clickCount() == 2 {
                let p = self.convertPoint_fromView(event.locationInWindow(), None);
                if self.indexPathForItemAtPoint(p).is_some() {
                    if let Some(b) = browser::by_view(self) {
                        browser::open_selection(&b);
                    }
                }
            }
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            grid_context_menu(self, event)
        }
    }
);

fn grid_context_menu(grid: &Grid, event: &NSEvent) -> Option<Retained<NSMenu>> {
    let b = browser::by_view(grid)?;
    let p = grid.convertPoint_fromView(event.locationInWindow(), None);
    let clicked = grid.indexPathForItemAtPoint(p).map(|ip| ip.indexAtPosition(1) as isize).unwrap_or(-1);
    let mb = crate::menus::grid_menu(&b, clicked);
    let menu = b.v().grid_menu.clone();
    kit::fill_menu(&menu, mb);
    Some(menu)
}

pub fn new_grid() -> Retained<Grid> {
    let m = mtm();
    let g: Retained<Grid> = {
        let this = Grid::alloc(m).set_ivars(());
        unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, 800.0, 600.0)] }
    };
    unsafe {
        g.registerClass_forItemWithIdentifier(Some(GridItem::class()), &ns("item"));
    }
    g.setSelectable(true);
    g.setAllowsMultipleSelection(true);
    g.setAllowsEmptySelection(true);
    g
}

/// Size of item `i`: group headers span the whole width (a column in "list").
pub fn size_for(b: &Browser, cv: &NSCollectionView, i: usize) -> NSSize {
    let mode = b.d.borrow().mode;
    let is_group = matches!(b.d.borrow().rows.get(i).map(|r| &r.what), Some(RowWhat::Group { .. }));
    if !is_group {
        return mode.item_size();
    }
    if mode == ViewMode::List {
        return NSSize::new(mode.item_size().width, 26.0);
    }
    let inset = if mode.is_icon_grid() { 12.0 } else { 8.0 };
    let w = cv.enclosingScrollView().map(|s| s.contentSize().width).unwrap_or_else(|| cv.frame().size.width);
    NSSize::new((w - 2.0 * inset - 2.0).max(100.0), 30.0)
}

pub fn index_path(i: usize) -> Retained<NSIndexPath> {
    let idx = [0usize, i];
    unsafe { NSIndexPath::indexPathWithIndexes_length(idx.as_ptr() as *mut usize, 2) }
}

pub fn index_set(items: &[usize]) -> Retained<NSSet<NSIndexPath>> {
    let ips: Vec<Retained<NSIndexPath>> = items.iter().map(|i| index_path(*i)).collect();
    NSSet::from_retained_slice(&ips)
}

pub fn selected_indices(g: &NSCollectionView) -> Vec<usize> {
    let mut v: Vec<usize> = g.selectionIndexPaths().allObjects().iter().map(|ip| ip.indexAtPosition(1)).collect();
    v.sort();
    v
}

// A flow layout that lines items up from the left (the stock one spreads a short row out).
define_class!(
    #[unsafe(super(NSCollectionViewFlowLayout, objc2_app_kit::NSCollectionViewLayout, objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXLeftFlowLayout"]
    pub struct LeftFlowLayout;

    impl LeftFlowLayout {
        #[unsafe(method_id(layoutAttributesForElementsInRect:))]
        fn attributes_in_rect(&self, r: objc2_foundation::NSRect) -> Retained<objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>> {
            let arr: Retained<objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>> =
                unsafe { msg_send![super(self), layoutAttributesForElementsInRect: r] };
            aligned_copy(self, arr)
        }

        #[unsafe(method_id(layoutAttributesForItemAtIndexPath:))]
        fn attributes_for_item(&self, ip: &NSIndexPath) -> Option<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>> {
            let a: Option<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>> =
                unsafe { msg_send![super(self), layoutAttributesForItemAtIndexPath: ip] };
            item_attributes(self, ip, a)
        }
    }
);

/// The left-aligned frame of one item: lay out its row the same way and take its entry.
fn item_attributes(
    layout: &LeftFlowLayout,
    ip: &NSIndexPath,
    a: Option<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>>,
) -> Option<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>> {
    let a = a?;
    if layout.scrollDirection() != NSCollectionViewScrollDirection::Vertical {
        return Some(a);
    }
    let a: Retained<objc2_app_kit::NSCollectionViewLayoutAttributes> = objc2_foundation::NSCopying::copy(&*a);
    let f = a.frame();
    let row = objc2_foundation::NSRect::new(objc2_foundation::NSPoint::new(0.0, f.origin.y + 1.0), NSSize::new(1.0e6, (f.size.height - 2.0).max(1.0)));
    let arr: Retained<objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>> =
        unsafe { msg_send![layout, layoutAttributesForElementsInRect: row] };
    let want = ip.indexAtPosition(1);
    for other in arr.iter() {
        if let Some(oip) = other.indexPath() {
            if oip.indexAtPosition(1) == want {
                a.setFrame(other.frame());
                break;
            }
        }
    }
    Some(a)
}

/// Left-aligned copies (the flow layout caches the originals, so they must stay untouched).
fn aligned_copy(
    layout: &NSCollectionViewFlowLayout,
    arr: Retained<objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>>,
) -> Retained<objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>> {
    if layout.scrollDirection() != NSCollectionViewScrollDirection::Vertical {
        return arr;
    }
    let copies: Vec<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>> = arr.iter().map(|a| objc2_foundation::NSCopying::copy(&*a)).collect();
    let out = objc2_foundation::NSArray::from_retained_slice(&copies);
    left_align(layout, &out);
    out
}

fn left_align(layout: &NSCollectionViewFlowLayout, arr: &objc2_foundation::NSArray<objc2_app_kit::NSCollectionViewLayoutAttributes>) {
    let left = layout.sectionInset().left;
    let spacing = layout.minimumInteritemSpacing();
    let mut items: Vec<Retained<objc2_app_kit::NSCollectionViewLayoutAttributes>> =
        arr.iter().filter(|a| a.representedElementCategory() == objc2_app_kit::NSCollectionElementCategory::Item).collect();
    items.sort_by(|a, b| a.frame().origin.y.partial_cmp(&b.frame().origin.y).unwrap().then(a.frame().origin.x.partial_cmp(&b.frame().origin.x).unwrap()));
    let mut x = left;
    let mut row_y = f64::MIN;
    for a in items {
        let mut f = a.frame();
        if (f.origin.y - row_y).abs() > 1.0 {
            row_y = f.origin.y;
            x = left;
        }
        f.origin.x = x;
        x += f.size.width + spacing;
        a.setFrame(f);
    }
}

pub fn apply_layout(g: &NSCollectionView, mode: ViewMode) {
    let layout: Retained<LeftFlowLayout> = {
        let this = LeftFlowLayout::alloc(mtm()).set_ivars(());
        unsafe { msg_send![super(this), init] }
    };
    layout.setItemSize(mode.item_size());
    let (spacing, inset) = if mode.is_icon_grid() { (8.0, 12.0) } else { (2.0, 8.0) };
    layout.setMinimumInteritemSpacing(spacing);
    layout.setMinimumLineSpacing(spacing);
    layout.setSectionInset(objc2_foundation::NSEdgeInsets { top: inset, left: inset, bottom: inset, right: inset });
    // "List" fills columns top to bottom and scrolls sideways, like Windows.
    layout.setScrollDirection(if mode == ViewMode::List { NSCollectionViewScrollDirection::Horizontal } else { NSCollectionViewScrollDirection::Vertical });
    g.setCollectionViewLayout(Some(&layout));
    // The item class has to be (re)registered once a layout exists.
    unsafe {
        g.registerClass_forItemWithIdentifier(Some(GridItem::class()), &ns("item"));
    }
}

#[allow(dead_code)]
fn _unused(_: &AnyObject) {}
