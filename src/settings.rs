//! The settings window: categories in a sidebar on the left, the options of the chosen
//! category on the right, in grouped rows like System Settings. Changes apply at once.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{define_class, msg_send, MainThreadOnly};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBox, NSControlTextEditingDelegate, NSBoxType, NSButton, NSColor, NSComboBox, NSControlStateValueOff,
    NSControlStateValueOn, NSFont, NSImageView, NSOpenPanel, NSPopUpButton, NSScrollView, NSSplitViewController, NSSplitViewItem,
    NSSwitch, NSTableCellView, NSTableColumn, NSTableView, NSTableViewDataSource, NSTableViewDelegate, NSTableViewStyle,
    NSTextField, NSView, NSViewController, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSIndexSet, NSNotification, NSObject, NSObjectProtocol};

use crate::actions::{self, g};
use crate::config::{self, Config};
use crate::grid::ViewMode;
use crate::groups::GroupBy;
use crate::kit::{self, mtm, ns, rect};

/// (title, symbol, tile colour as sRGB bytes)
const CATEGORIES: [(&str, &str, [u8; 3]); 9] = [
    ("通用", "gearshape.fill", [142, 142, 147]),
    ("文件与显示", "eye.fill", [10, 132, 255]),
    ("终端与编辑器", "terminal.fill", [60, 60, 67]),
    ("内置终端", "rectangle.bottomthird.inset.filled", [30, 30, 32]),
    ("右键菜单", "contextualmenu.and.cursorarrow", [175, 82, 222]),
    ("快速访问", "star.fill", [255, 149, 0]),
    ("权限", "lock.shield.fill", [52, 199, 89]),
    ("配置文件", "doc.text.fill", [100, 116, 139]),
    ("关于", "info.circle.fill", [0, 122, 255]),
];

/// The built-in terminal's page.
pub const TERMINAL_PAGE: usize = 3;

const SIDE_W: f64 = 220.0;
const PAGE_W: f64 = 620.0;
const MARGIN: f64 = 28.0;

struct Settings {
    window: Retained<NSWindow>,
    table: Retained<NSTableView>,
    scroll: Retained<NSScrollView>,
    page: usize,
    _delegate: Retained<SideDelegate>,
}

thread_local! {
    static SETTINGS: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------

define_class!(
    #[unsafe(super(NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXSettingsPage"]
    struct FlipView;

    impl FlipView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXSettingsSide"]
    struct SideDelegate;

    unsafe impl NSObjectProtocol for SideDelegate {}
    unsafe impl NSControlTextEditingDelegate for SideDelegate {}

    unsafe impl NSTableViewDataSource for SideDelegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn rows(&self, _tv: &NSTableView) -> isize {
            CATEGORIES.len() as isize
        }
    }

    unsafe impl NSTableViewDelegate for SideDelegate {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(&self, _tv: &NSTableView, _col: Option<&NSTableColumn>, row: isize) -> Option<objc2::rc::Retained<NSView>> {
            CATEGORIES.get(row as usize).map(|(title, sym, color)| category_cell(title, sym, *color))
        }

        #[unsafe(method_id(tableView:rowViewForRow:))]
        fn row_view_for(&self, _tv: &NSTableView, _row: isize) -> Option<Retained<objc2_app_kit::NSTableRowView>> {
            Some(crate::browser::side_row_view())
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, _n: &NSNotification) {
            let row = SETTINGS.with(|s| s.borrow().as_ref().map(|s| s.table.selectedRow())).unwrap_or(-1);
            if row >= 0 {
                show_page(row as usize);
            }
        }
    }
);

fn flip_view(w: f64, h: f64) -> Retained<FlipView> {
    let this = FlipView::alloc(mtm()).set_ivars(());
    unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, w, h)] }
}

fn rgb(c: [u8; 3]) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c[0] as f64 / 255.0, c[1] as f64 / 255.0, c[2] as f64 / 255.0, 1.0)
}

/// A coloured tile with a white symbol, like the icons in System Settings.
pub fn tile(sym: &str, color: [u8; 3], size: f64) -> Retained<NSBox> {
    let m = mtm();
    let b = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, 0.0, size, size));
    b.setBoxType(NSBoxType::Custom);
    b.setBorderWidth(0.0);
    b.setCornerRadius(size * 0.25);
    b.setFillColor(&rgb(color));
    b.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
    b.setContentViewMargins(objc2_foundation::NSSize::new(0.0, 0.0));
    if let Some(img) = kit::symbol(sym) {
        let iv = NSImageView::imageViewWithImage(&img, m);
        let inset = size * 0.18;
        iv.setFrame(rect(inset, inset, size - 2.0 * inset, size - 2.0 * inset));
        iv.setContentTintColor(Some(&NSColor::whiteColor()));
        iv.setImageScaling(objc2_app_kit::NSImageScaling::ScaleProportionallyUpOrDown);
        if let Some(cv) = b.contentView() {
            cv.addSubview(&iv);
        }
    }
    b
}

fn category_cell(title: &str, sym: &str, color: [u8; 3]) -> Retained<NSView> {
    let m = mtm();
    let cell = NSTableCellView::initWithFrame(NSTableCellView::alloc(m), rect(0.0, 0.0, SIDE_W - 20.0, 32.0));
    let t = tile(sym, color, 22.0);
    t.setFrame(rect(4.0, 5.0, 22.0, 22.0));
    cell.addSubview(&t);
    let l = kit::label(title);
    l.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    l.setFrame(rect(34.0, 7.0, SIDE_W - 70.0, 18.0));
    l.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    cell.addSubview(&l);
    unsafe { cell.setTextField(Some(&l)) };
    Retained::into_super(cell)
}

// ---------------------------------------------------------------------------
// Page builder: a title, then sections of grouped rows.

struct Row {
    label: String,
    help: String,
    control: Option<Retained<NSView>>,
    control_w: f64,
    /// The control takes the whole row (lists, long text).
    full: bool,
    height: f64,
}

fn row(label: &str, help: &str, control: Retained<NSView>, w: f64) -> Row {
    Row { label: label.into(), help: help.into(), control: Some(control), control_w: w, full: false, height: 0.0 }
}

fn info_row(label: &str, value: &str) -> Row {
    let v = kit::secondary_label(value, 13.0);
    v.setAlignment(objc2_app_kit::NSTextAlignment::Right);
    row(label, "", into_view(v), 300.0)
}

fn full_row(control: Retained<NSView>, height: f64) -> Row {
    Row { label: String::new(), help: String::new(), control: Some(control), control_w: 0.0, full: true, height }
}

fn into_view<T: objc2::Message>(v: Retained<T>) -> Retained<NSView>
where
    T: std::ops::Deref,
{
    unsafe { Retained::cast_unchecked(v) }
}

struct Page {
    doc: Retained<FlipView>,
    y: f64,
}

impl Page {
    fn new(title: &str, subtitle: &str) -> Page {
        let doc = flip_view(PAGE_W, 600.0);
        let mut p = Page { doc, y: 44.0 };
        let t = kit::bold_label(title, 22.0);
        t.setFrame(rect(MARGIN, p.y, PAGE_W - 2.0 * MARGIN, 30.0));
        p.doc.addSubview(&t);
        p.y += 34.0;
        if !subtitle.is_empty() {
            let s = kit::wrapping_label(subtitle, 12.0, true);
            let h = text_height(&s, PAGE_W - 2.0 * MARGIN);
            s.setFrame(rect(MARGIN, p.y, PAGE_W - 2.0 * MARGIN, h));
            p.doc.addSubview(&s);
            p.y += h + 4.0;
        }
        p.y += 12.0;
        p
    }

    fn section(&mut self, header: &str, rows: Vec<Row>) {
        let m = mtm();
        let w = PAGE_W - 2.0 * MARGIN;
        if !header.is_empty() {
            let h = kit::bold_label(header, 13.0);
            h.setFrame(rect(MARGIN + 4.0, self.y, w, 18.0));
            self.doc.addSubview(&h);
            self.y += 24.0;
        }
        // Row heights first, so the box can be laid out top-down.
        let heights: Vec<f64> = rows
            .iter()
            .map(|r| {
                if r.height > 0.0 {
                    r.height
                } else if r.help.is_empty() {
                    44.0
                } else {
                    let lw = w - 28.0 - r.control_w - 16.0;
                    let probe = kit::wrapping_label(&r.help, 11.0, true);
                    let top = if r.label.is_empty() { 20.0 } else { 30.0 };
                    (top + text_height(&probe, lw)).max(52.0)
                }
            })
            .collect();
        let total: f64 = heights.iter().sum();
        let group = flip_view(w, total);
        group.setFrame(rect(MARGIN, self.y, w, total));
        let bg = NSBox::initWithFrame(NSBox::alloc(m), rect(0.0, 0.0, w, total));
        bg.setBoxType(NSBoxType::Custom);
        bg.setCornerRadius(10.0);
        bg.setBorderWidth(1.0);
        bg.setBorderColor(&NSColor::separatorColor());
        bg.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.04));
        bg.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
        group.addSubview(&bg);
        let mut y = 0.0;
        for (i, (r, h)) in rows.into_iter().zip(heights.iter()).enumerate() {
            if i > 0 {
                let sep = NSBox::initWithFrame(NSBox::alloc(m), rect(14.0, y, w - 28.0, 1.0));
                sep.setBoxType(NSBoxType::Separator);
                group.addSubview(&sep);
            }
            if r.full {
                if let Some(c) = &r.control {
                    c.setFrame(rect(14.0, y + 8.0, w - 28.0, h - 16.0));
                    group.addSubview(c);
                }
            } else {
                let lw = w - 28.0 - r.control_w - 16.0;
                let l = kit::label(&r.label);
                l.setFont(Some(&NSFont::systemFontOfSize(13.0)));
                if r.help.is_empty() {
                    l.setFrame(rect(14.0, y + (h - 18.0) / 2.0, lw, 18.0));
                    group.addSubview(&l);
                } else if r.label.is_empty() {
                    // Only an explanation: centre it beside the buttons.
                    let hl = kit::wrapping_label(&r.help, 11.0, true);
                    let th = text_height(&hl, lw);
                    hl.setFrame(rect(14.0, y + (h - th) / 2.0, lw, th));
                    group.addSubview(&hl);
                } else {
                    l.setFrame(rect(14.0, y + 9.0, lw, 18.0));
                    group.addSubview(&l);
                    let hl = kit::wrapping_label(&r.help, 11.0, true);
                    let th = text_height(&hl, lw);
                    hl.setFrame(rect(14.0, y + 28.0, lw, th));
                    group.addSubview(&hl);
                }
                if let Some(c) = &r.control {
                    let ch = c.fittingSize().height.clamp(16.0, 30.0).max(if r.control_w > 0.0 { 22.0 } else { 0.0 });
                    c.setFrame(rect(w - 14.0 - r.control_w, y + (h - ch) / 2.0, r.control_w, ch));
                    group.addSubview(c);
                }
            }
            y += h;
        }
        self.doc.addSubview(&group);
        self.y += total + 22.0;
    }

    fn note(&mut self, text: &str) {
        let l = kit::wrapping_label(text, 11.0, true);
        let w = PAGE_W - 2.0 * MARGIN - 8.0;
        let h = text_height(&l, w);
        l.setFrame(rect(MARGIN + 4.0, self.y - 14.0, w, h));
        self.doc.addSubview(&l);
        self.y += h + 8.0;
    }

    fn finish(self) -> Retained<FlipView> {
        let h = self.y + 20.0;
        self.doc.setFrameSize(objc2_foundation::NSSize::new(PAGE_W, h));
        self.doc
    }
}

fn text_height(l: &NSTextField, width: f64) -> f64 {
    l.setPreferredMaxLayoutWidth(width);
    l.setFrameSize(objc2_foundation::NSSize::new(width, 1000.0));
    let s = l.cell().map(|c| c.cellSizeForBounds(rect(0.0, 0.0, width, 10000.0))).map(|s| s.height).unwrap_or(16.0);
    s.ceil().max(15.0)
}

// ---------------------------------------------------------------------------
// Controls that save themselves

fn switch(on: bool, f: impl Fn(bool) + 'static) -> Retained<NSView> {
    let s = NSSwitch::initWithFrame(NSSwitch::alloc(mtm()), rect(0.0, 0.0, 40.0, 22.0));
    s.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
    let sp = s.clone();
    kit::on_action(&s, move || f(sp.state() == NSControlStateValueOn));
    into_view(s)
}

fn bool_key(key: &'static str, on: bool) -> Retained<NSView> {
    switch(on, move |v| {
        let _ = Config::set_bool_key(key, v);
        actions::reload_config();
    })
}

fn popup(items: &[&str], selected: usize, f: impl Fn(usize) + 'static) -> Retained<NSView> {
    let p = NSPopUpButton::initWithFrame_pullsDown(NSPopUpButton::alloc(mtm()), rect(0.0, 0.0, 200.0, 26.0), false);
    for it in items {
        p.addItemWithTitle(&ns(it));
    }
    p.selectItemAtIndex(selected as isize);
    let pp = p.clone();
    kit::on_action(&p, move || {
        let i = pp.indexOfSelectedItem();
        if i >= 0 {
            f(i as usize);
        }
    });
    into_view(p)
}

/// An editable list of app names; saving the typed or picked one to `key`.
fn app_combo(choices: &[&str], current: &str, key: &'static str) -> Retained<NSView> {
    let c = NSComboBox::initWithFrame(NSComboBox::alloc(mtm()), rect(0.0, 0.0, 220.0, 26.0));
    let mut list: Vec<String> = choices.iter().filter(|t| actions::app_installed(t)).map(|s| s.to_string()).collect();
    for t in choices {
        if !list.iter().any(|x| x == t) {
            list.push(t.to_string());
        }
    }
    for s in &list {
        unsafe { c.addItemWithObjectValue(&ns(s)) };
    }
    c.setStringValue(&ns(current));
    c.setNumberOfVisibleItems(10);
    let cc = c.clone();
    kit::on_action(&c, move || {
        // The selection arrives before the text field shows it; read the chosen item first.
        let i = cc.indexOfSelectedItem();
        let v = if i >= 0 {
            cc.objectValueOfSelectedItem().map(|o| unsafe { msg_send![&*o, description] }).map(|s: Retained<objc2_foundation::NSString>| s.to_string()).unwrap_or_default()
        } else {
            cc.stringValue().to_string()
        };
        let v = v.trim().to_string();
        if !v.is_empty() {
            let _ = Config::set_string_key(key, &v);
            actions::reload_config();
        }
    });
    into_view(c)
}

fn button(title: &str, f: impl Fn() + 'static) -> Retained<NSView> {
    let b = kit::button(title, f);
    b.setBezelStyle(objc2_app_kit::NSBezelStyle::Push);
    into_view(b)
}

/// Several buttons side by side, right-aligned in a row.
fn buttons(items: Vec<(&str, Box<dyn Fn()>)>) -> (Retained<NSView>, f64) {
    let m = mtm();
    let bs: Vec<Retained<NSButton>> = items.into_iter().map(|(t, f)| kit::button(t, move || f())).collect();
    let widths: Vec<f64> = bs.iter().map(|b| b.fittingSize().width.max(60.0)).collect();
    let total: f64 = widths.iter().sum::<f64>() + 8.0 * (bs.len().saturating_sub(1)) as f64;
    let v = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, total, 28.0));
    let mut x = 0.0;
    for (b, w) in bs.iter().zip(widths) {
        b.setFrame(rect(x, 0.0, w, 28.0));
        v.addSubview(b);
        x += w + 8.0;
    }
    (v, total)
}

fn refresh_page() {
    let page = SETTINGS.with(|s| s.borrow().as_ref().map(|s| s.page));
    if let Some(p) = page {
        kit::defer(move || show_page(p));
    }
}

// ---------------------------------------------------------------------------
// The built-in terminal's page

fn save_term(t: crate::config::TermConfig) {
    if Config::set_terminal(&t).is_err() {
        actions::toast_err("没能写入配置文件");
    }
    actions::reload_config();
}

fn term_cfg() -> crate::config::TermConfig {
    g(|g| g.cfg.builtin_terminal.clone())
}

/// Installed monospaced font families (checked once; it takes a moment).
fn mono_families() -> Vec<String> {
    thread_local! {
        static CACHE: RefCell<Option<Vec<String>>> = const { RefCell::new(None) };
    }
    if let Some(v) = CACHE.with(|c| c.borrow().clone()) {
        return v;
    }
    let fm = objc2_app_kit::NSFontManager::sharedFontManager(mtm());
    let mut v: Vec<String> = fm
        .availableFontFamilies()
        .iter()
        .map(|f| f.to_string())
        .filter(|f| !f.starts_with('.'))
        .filter(|f| fm.fontWithFamily_traits_weight_size(&ns(f), objc2_app_kit::NSFontTraitMask::empty(), 5, 12.0).map(|x| x.isFixedPitch()).unwrap_or(false))
        .collect();
    v.sort_by_key(|f| f.to_lowercase());
    v.dedup();
    CACHE.with(|c| *c.borrow_mut() = Some(v.clone()));
    v
}

/// The font family a saved name means (it may be a PostScript name from iTerm2).
fn family_of(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    NSFont::fontWithName_size(&ns(name), 12.0).and_then(|f| f.familyName()).map(|f| f.to_string()).unwrap_or_else(|| name.to_string())
}

fn terminal_page() -> Retained<FlipView> {
    let t = term_cfg();
    let mut p = Page::new("内置终端", "窗口下方的终端（⌃` 打开，⌘D 左右分屏，⇧⌘D 上下分屏，拖动分隔线调整大小）。终端本身用的是开源的 Alacritty 终端引擎。");

    // Font
    let fams = mono_families();
    let current = family_of(&t.font_family);
    let mut names: Vec<String> = vec!["系统等宽字体（SF Mono）".into()];
    names.extend(fams.iter().cloned());
    if !current.is_empty() && !fams.contains(&current) {
        names.push(current.clone());
    }
    let sel = if current.is_empty() { 0 } else { names.iter().position(|n| *n == current).unwrap_or(0) };
    let name_refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let names2 = names.clone();
    let font_pop = popup(&name_refs, sel, move |i| {
        let mut t = term_cfg();
        t.font_family = if i == 0 { String::new() } else { names2[i].clone() };
        save_term(t);
        refresh_page();
    });
    let mut sizes: Vec<f64> = (9..=24).map(|x| x as f64).collect();
    if !sizes.iter().any(|x| (*x - t.font_size).abs() < 0.01) {
        sizes.push(t.font_size);
        sizes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    }
    let size_names: Vec<String> = sizes.iter().map(|x| if x.fract() == 0.0 { format!("{x:.0} 点") } else { format!("{x} 点") }).collect();
    let size_refs: Vec<&str> = size_names.iter().map(|s| s.as_str()).collect();
    let size_sel = sizes.iter().position(|x| (*x - t.font_size).abs() < 0.01).unwrap_or(0);
    let size_pop = popup(&size_refs, size_sel, move |i| {
        let mut t = term_cfg();
        t.font_size = sizes[i];
        save_term(t);
        refresh_page();
    });
    let heights = [1.0, 1.1, 1.2, 1.3, 1.4, 1.5];
    let lh_names: Vec<String> = heights.iter().map(|h| format!("{h:.1} 倍")).collect();
    let lh_refs: Vec<&str> = lh_names.iter().map(|s| s.as_str()).collect();
    let lh_sel = heights.iter().position(|h| (*h - t.line_height).abs() < 0.05).unwrap_or(0);
    let lh_pop = popup(&lh_refs, lh_sel, move |i| {
        let mut t = term_cfg();
        t.line_height = heights[i];
        save_term(t);
    });
    p.section("字体", vec![row("字体", "列出的是这台 Mac 上装的等宽字体。", font_pop, 260.0), row("字号", "", size_pop, 160.0), row("行高", "", lh_pop, 160.0)]);
    let tabs_pop = popup(&["右侧竖排（像 VS Code）", "顶部横排"], if t.tabs == "top" { 1 } else { 0 }, |i| {
        let mut t = term_cfg();
        t.tabs = if i == 1 { "top".into() } else { "right".into() };
        save_term(t);
    });
    p.section("选项卡", vec![row("选项卡位置", "右侧竖排在有两个以上选项卡时显示，每个选项卡一行。", tabs_pop, 220.0)]);

    // Colours: a preview of what the terminal looks like now
    let (fg, bg, ansi, font) = crate::terminal::preview();
    let holder = NSView::initWithFrame(NSView::alloc(mtm()), rect(0.0, 0.0, 520.0, 74.0));
    let sample = NSTextField::labelWithString(&ns("  user@mac ~ % ls --color   中文 ✓"), mtm());
    sample.setFont(Some(&font));
    sample.setTextColor(Some(&fg));
    sample.setDrawsBackground(true);
    sample.setBackgroundColor(Some(&bg));
    sample.setFrame(rect(0.0, 36.0, 532.0, 30.0));
    holder.addSubview(&sample);
    for (i, c) in ansi.iter().enumerate() {
        let b = NSBox::initWithFrame(NSBox::alloc(mtm()), rect(i as f64 * 33.0, 4.0, 28.0, 22.0));
        b.setBoxType(NSBoxType::Custom);
        b.setCornerRadius(4.0);
        b.setBorderWidth(1.0);
        b.setBorderColor(&NSColor::separatorColor());
        b.setFillColor(c);
        b.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
        holder.addSubview(&b);
    }
    let source = if t.imported_from.is_empty() {
        if t.background.is_empty() { "跟随系统浅色 / 深色".to_string() } else { "自定义".to_string() }
    } else {
        format!("从 {} 导入", t.imported_from)
    };
    p.section("配色", vec![info_row("当前配色", &source), full_row(into_view(holder), 90.0)]);

    // Import from other terminals
    let mut rows = vec![];
    for src in crate::termimport::Source::ALL {
        let found = src.path();
        let help = found.as_ref().map(|p| config::tilde(p)).unwrap_or_else(|| "这台 Mac 上没有找到它的配置文件".into());
        let b = kit::button("导入字体和配色", move || match src.import(&term_cfg()) {
            Ok(t) => {
                let font = if t.font_family.is_empty() { "系统等宽字体".to_string() } else { family_of(&t.font_family) };
                save_term(t.clone());
                actions::toast(&format!("已从 {} 导入：{font} {} 点", src.name(), t.font_size));
                refresh_page();
            }
            Err(e) => actions::toast_err(&e),
        });
        b.setEnabled(found.is_some());
        rows.push(row(src.name(), &help, into_view(b), 150.0));
    }
    p.section("从其他终端导入", rows);

    // Behaviour
    let shell = NSTextField::initWithFrame(NSTextField::alloc(mtm()), rect(0.0, 0.0, 220.0, 24.0));
    shell.setStringValue(&ns(&t.shell));
    shell.setPlaceholderString(Some(&ns("默认：你的登录 Shell")));
    let sc = shell.clone();
    kit::on_action(&shell, move || {
        let mut t = term_cfg();
        t.shell = sc.stringValue().to_string().trim().to_string();
        save_term(t);
    });
    let meta = switch(t.option_as_meta, |on| {
        let mut t = term_cfg();
        t.option_as_meta = on;
        save_term(t);
    });
    p.section(
        "行为",
        vec![
            row("Shell", "新开的终端生效，例如 /bin/zsh 或 /opt/homebrew/bin/fish。", into_view(shell), 220.0),
            row("Option 键当作 Meta", "打开后 Option+字母 发送 Esc+字母（shell 里的 Alt 快捷键）；关掉可以用 Option 输入特殊字符。", meta, 40.0),
        ],
    );
    let (bs, bw) = buttons(vec![
        (
            "恢复默认字体和配色",
            Box::new(|| {
                let old = term_cfg();
                let mut t = crate::config::TermConfig::default();
                t.shell = old.shell;
                t.option_as_meta = old.option_as_meta;
                save_term(t);
                refresh_page();
            }),
        ),
        ("编辑配置文件", Box::new(crate::dialogs::open_config)),
    ]);
    p.section("", vec![row("", "这些设置保存在配置文件的 [builtin_terminal] 一节里。", bs, bw)]);
    p.finish()
}

// ---------------------------------------------------------------------------
// The pages

fn build(page: usize) -> Retained<FlipView> {
    let cfg = g(|g| g.cfg.clone());
    match page {
        0 => {
            let mut p = Page::new("通用", "新窗口从哪里开始、默认用什么样子显示文件。");
            let field = NSTextField::initWithFrame(NSTextField::alloc(mtm()), rect(0.0, 0.0, 180.0, 24.0));
            field.setStringValue(&ns(&cfg.start_dir));
            field.setPlaceholderString(Some(&ns("~")));
            let fc = field.clone();
            kit::on_action(&field, move || {
                let v = fc.stringValue().to_string();
                let _ = Config::set_string_key("start_dir", v.trim());
                actions::reload_config();
            });
            let holder = NSView::initWithFrame(NSView::alloc(mtm()), rect(0.0, 0.0, 270.0, 26.0));
            field.setFrame(rect(0.0, 1.0, 180.0, 24.0));
            holder.addSubview(&field);
            let pick = kit::button("选择…", move || {
                if let Some(dir) = choose_folders(false).into_iter().next() {
                    let _ = Config::set_string_key("start_dir", &config::tilde(&dir));
                    actions::reload_config();
                    refresh_page();
                }
            });
            pick.setFrame(rect(186.0, 0.0, 84.0, 26.0));
            holder.addSubview(&pick);
            let mode = g(|g| ViewMode::from_key(&g.state.view_mode));
            let names: Vec<&str> = ViewMode::ALL.iter().map(|m| m.1).collect();
            let mode_i = ViewMode::ALL.iter().position(|m| m.0 == mode).unwrap_or(0);
            let group = g(|g| g.group);
            let gnames: Vec<&str> = GroupBy::ALL.iter().map(|x| x.1).collect();
            let group_i = GroupBy::ALL.iter().position(|x| x.0 == group).unwrap_or(0);
            p.section(
                "窗口",
                vec![
                    row("启动时打开的文件夹", "新窗口和新标签页先显示这里（可以写 ~ 表示主目录）。", into_view(holder), 270.0),
                    row(
                        "默认视图",
                        "",
                        popup(&names, mode_i, |i| {
                            let mode = ViewMode::ALL[i].0;
                            for b in crate::browser::all_browsers() {
                                crate::browser::set_mode(&b, mode);
                            }
                        }),
                        200.0,
                    ),
                    row("默认分组", "像 Windows 那样把文件按类型、日期等分成几组。", popup(&gnames, group_i, |i| actions::set_group(GroupBy::ALL[i].0)), 200.0),
                ],
            );
            p.section(
                "快捷键",
                vec![
                    info_row("新建标签页 / 关闭", "⌘T / ⌘W"),
                    info_row("左右分屏 / 切换到另一侧", "⌘\\ / Tab"),
                    info_row("输入地址 / 搜索", "⌘L / ⌘F"),
                    info_row("重命名 / 快速查看 / 属性", "F2 / 空格 / ⌘I"),
                ],
            );
            p.finish()
        }
        1 => {
            let mut p = Page::new("文件与显示", "文件列表里显示哪些东西、怎么排、删除前要不要问一下。");
            p.section(
                "",
                vec![
                    row("显示隐藏的项目", "以 . 开头的文件和系统隐藏的文件（也可以按 ⇧⌘.）。", bool_key("show_hidden", cfg.show_hidden), 40.0),
                    row("文件夹排在前面", "", bool_key("folders_first", cfg.folders_first), 40.0),
                    row("移到废纸篓前先确认", "", bool_key("confirm_trash", cfg.confirm_trash), 40.0),
                ],
            );
            p.finish()
        }
        2 => {
            let mut p = Page::new("终端与编辑器", "右键菜单里“在此处打开终端”和“用编辑器打开”使用的 App。");
            let custom = if cfg.terminal_command.is_empty() { "未设置".to_string() } else { cfg.terminal_command.join(" ") };
            p.section(
                "",
                vec![
                    row("默认终端", "可以直接输入任意 App 的名字。", app_combo(config::TERMINALS, &cfg.terminal, "terminal"), 220.0),
                    row("代码编辑器", "", app_combo(config::EDITORS, &cfg.editor, "editor"), 220.0),
                ],
            );
            let (test, tw) = buttons(vec![
                ("试一下：打开终端", Box::new(|| actions::terminal(config::home()))),
                ("编辑配置文件", Box::new(crate::dialogs::open_config)),
            ]);
            p.section(
                "高级",
                vec![
                    info_row("自定义启动命令", &custom),
                    row("", "想完全控制终端怎么启动，在配置文件里写 terminal_command，例如 [\"open\", \"-na\", \"Ghostty\", \"--args\", \"--working-directory={dir}\"]。", test, tw),
                ],
            );
            p.finish()
        }
        3 => terminal_page(),
        4 => {
            let mut p = Page::new("右键菜单", "自定义的右键菜单项写在配置文件里，保存后立即生效。");
            let mut rows: Vec<Row> = cfg
                .menu
                .iter()
                .map(|it| {
                    let what = if !it.action.is_empty() {
                        match it.action.as_str() {
                            "terminal" => "打开终端".to_string(),
                            "editor" => "用编辑器打开".to_string(),
                            a => a.to_string(),
                        }
                    } else if !it.shell.is_empty() {
                        it.shell.clone()
                    } else {
                        it.run.join(" ")
                    };
                    let where_ = if it.when.is_empty() { "文件、文件夹".to_string() } else { it.when.iter().map(|w| when_name(w)).collect::<Vec<_>>().join("、") };
                    let mut help = format!("{where_}：{what}");
                    if !it.extensions.is_empty() {
                        help.push_str(&format!("（仅 .{}）", it.extensions.join(" .")));
                    }
                    let name = if it.submenu.is_empty() { it.name.clone() } else { format!("{} ▸ {}", it.submenu, it.name) };
                    Row { label: name, help, control: None, control_w: 0.0, full: false, height: 0.0 }
                })
                .collect();
            if rows.is_empty() {
                rows.push(info_row("还没有自定义菜单项", ""));
            }
            p.section(&format!("当前菜单项（{} 个）", cfg.menu.len()), rows);
            let (bs, bw) = buttons(vec![("编辑配置文件", Box::new(crate::dialogs::open_config))]);
            p.section(
                "",
                vec![row(
                    "添加或修改菜单项",
                    "可用占位符：{path} 选中的项目、{paths} 全部选中项、{dir} 所在文件夹、{cwd} 当前文件夹、{name} 名称、{ext} 扩展名。when 可选 file / folder / background / multi。",
                    bs,
                    bw,
                )],
            );
            p.finish()
        }
        5 => {
            let mut p = Page::new("快速访问", "左边栏“快速访问”里，系统文件夹下面的这些位置。");
            let pinned = g(|g| g.state.pinned.clone());
            let mut rows: Vec<Row> = pinned
                .iter()
                .map(|s| {
                    let path = PathBuf::from(s);
                    let pp = path.clone();
                    let remove = button("移除", move || {
                        actions::unpin(&pp);
                        refresh_page();
                    });
                    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(s.clone());
                    row(&name, &config::tilde(&path), remove, 70.0)
                })
                .collect();
            let (add, aw) = buttons(vec![(
                "添加文件夹…",
                Box::new(|| {
                    for d in choose_folders(true) {
                        actions::pin(&d);
                    }
                    refresh_page();
                }),
            )]);
            rows.push(row(if pinned.is_empty() { "还没有固定的文件夹" } else { "" }, "也可以在文件夹上右键选“固定到快速访问”。", add, aw));
            p.section("固定的文件夹", rows);
            let mut bm: Vec<Row> = cfg
                .bookmarks
                .iter()
                .map(|b| info_row(if b.name.is_empty() { &b.path } else { &b.name }, &b.path))
                .collect();
            let (edit, ew) = buttons(vec![("编辑配置文件", Box::new(crate::dialogs::open_config))]);
            bm.push(row(if cfg.bookmarks.is_empty() { "还没有书签" } else { "" }, "在配置文件里用 [[bookmarks]] 添加，带自定义名称。", edit, ew));
            p.section("书签", bm);
            p.finish()
        }
        6 => {
            let mut p = Page::new("权限", "macOS 把权限给“启动这个程序的 App”。想让 WinExplorer 自己拥有权限，把它安装到“应用程序”里再打开。");
            let fda = crate::mac::has_full_disk_access();
            let who = crate::mac::launching_app().map(|(n, _)| n).unwrap_or_else(|| "WinExplorer".into());
            let state = kit::secondary_label(if fda { "✓ 已允许" } else { "未允许" }, 13.0);
            state.setTextColor(Some(&*(if fda { NSColor::systemGreenColor() } else { NSColor::systemOrangeColor() })));
            state.setAlignment(objc2_app_kit::NSTextAlignment::Right);
            p.section(
                "",
                vec![
                    row("完全磁盘访问", "浏览“邮件”“Safari”等受保护的文件夹，以及别的用户的文件需要它。", into_view(state), 100.0),
                    info_row("权限归属于", &who),
                    row("系统设置", "", button("打开“完全磁盘访问”", || crate::mac::open_settings("fda")), 180.0),
                ],
            );
            let (bs, bw) = buttons(vec![
                ("新手引导…", Box::new(crate::dialogs::show_onboarding)),
                ("安装到“应用程序”并重新打开", Box::new(crate::dialogs::relaunch)),
            ]);
            p.section("", vec![row("", "安装后在系统设置里给 WinExplorer 打开“完全磁盘访问”。", bs, bw)]);
            p.finish()
        }
        7 => {
            let mut p = Page::new("配置文件", "所有设置都保存在一个 TOML 文本文件里，可以直接编辑、备份或同步到别的 Mac。");
            let path = config::config_path();
            let (bs, bw) = buttons(vec![
                ("用编辑器打开", Box::new(crate::dialogs::open_config)),
                (
                    "在 WinExplorer 中显示",
                    Box::new(|| {
                        let p = config::config_path();
                        let b = crate::browser::open_window(crate::browser::Loc::Dir(config::config_dir()), None);
                        crate::browser::select_paths(&b, &[p], true);
                    }),
                ),
            ]);
            p.section("", vec![info_row("位置", &config::tilde(&path)), row("", "", bs, bw)]);
            let reset = button("恢复默认配置…", || {
                if crate::dialogs::confirm("要恢复默认配置吗？", "配置文件会被重写，你自己加的右键菜单和书签会丢失。", "恢复默认", true) {
                    let (t, e) = g(|g| (g.cfg.terminal.clone(), g.cfg.editor.clone()));
                    let _ = Config::write_template(&t, &e, true);
                    actions::reload_config();
                    refresh_page();
                }
            });
            p.section("", vec![row("恢复默认配置", "保留当前的终端和编辑器，其余回到初始状态。", reset, 150.0)]);
            p.finish()
        }
        _ => {
            let mut p = Page::new("关于", "");
            let holder = NSView::initWithFrame(NSView::alloc(mtm()), rect(0.0, 0.0, 400.0, 120.0));
            if let Some(img) = crate::icon::image() {
                let iv = NSImageView::imageViewWithImage(&img, mtm());
                iv.setFrame(rect(0.0, 10.0, 100.0, 100.0));
                holder.addSubview(&iv);
            }
            let name = kit::bold_label("WinExplorer", 20.0);
            name.setFrame(rect(116.0, 66.0, 280.0, 26.0));
            holder.addSubview(&name);
            let ver = kit::secondary_label(&format!("版本 {}", env!("CARGO_PKG_VERSION")), 12.0);
            ver.setFrame(rect(116.0, 44.0, 280.0, 18.0));
            holder.addSubview(&ver);
            let desc = kit::secondary_label("像 Windows 资源管理器一样的 Mac 文件管理器", 12.0);
            desc.setFrame(rect(116.0, 24.0, 300.0, 18.0));
            holder.addSubview(&desc);
            p.section("", vec![full_row(into_view(holder), 136.0)]);
            p.section("软件更新", vec![
                update_row(),
                row("自动检查更新", "启动时查看 GitHub 上有没有新版本。", bool_key("check_updates", cfg.check_updates), 40.0),
            ]);
            p.finish()
        }
    }
}

/// The "软件更新" row: what the last check found, and the button for the next step.
fn update_row() -> Row {
    use crate::update::{self, Status};
    let (help, ctl): (String, Option<(&str, Box<dyn Fn()>)>) = match update::status() {
        Status::Idle => (format!("当前版本 {}。", update::VERSION), Some(("检查更新", Box::new(|| update::check(true))))),
        Status::Checking => ("正在检查…".into(), None),
        Status::UpToDate => (format!("已是最新版本（{}）。", update::VERSION), Some(("再次检查", Box::new(|| update::check(true))))),
        Status::NoRelease => ("GitHub 上还没有发布版本。".into(), Some(("再次检查", Box::new(|| update::check(true))))),
        Status::Available { version, .. } => (
            format!("发现新版本 {version}（当前 {}）。更新后会自动重新打开。", update::VERSION),
            Some(("下载并安装", Box::new(update::install))),
        ),
        Status::NoAsset { version, page } => (
            format!("新版本 {version} 没有适用于这台 Mac 的安装包。"),
            Some(("在 GitHub 查看", Box::new(move || actions::open_url(&page)))),
        ),
        Status::Installing { version } => (format!("正在下载并安装 {version}…"), None),
        Status::Installed { .. } => ("已安装，正在重新打开…".into(), None),
        Status::Error(e) => (e, Some(("重试", Box::new(|| update::check(true))))),
    };
    let control = match ctl {
        Some((title, f)) => button(title, f),
        None => {
            let spin = objc2_app_kit::NSProgressIndicator::initWithFrame(objc2_app_kit::NSProgressIndicator::alloc(mtm()), rect(0.0, 0.0, 18.0, 18.0));
            spin.setStyle(objc2_app_kit::NSProgressIndicatorStyle::Spinning);
            spin.setControlSize(objc2_app_kit::NSControlSize::Small);
            unsafe { spin.startAnimation(None) };
            into_view(spin)
        }
    };
    let w = control.fittingSize().width.max(18.0);
    row("检查更新", &help, control, w)
}

/// Shows the latest update state when the 关于 page is open.
pub fn refresh_about() {
    let about = CATEGORIES.len() - 1;
    let open = SETTINGS.with(|s| s.borrow().as_ref().is_some_and(|s| s.page == about && s.window.isVisible()));
    if open {
        show_page(about);
    }
}

fn when_name(w: &str) -> String {
    match w {
        "file" => "文件",
        "folder" => "文件夹",
        "background" => "空白处",
        "multi" => "多选",
        o => o,
    }
    .to_string()
}

fn choose_folders(multiple: bool) -> Vec<PathBuf> {
    let panel = NSOpenPanel::openPanel(mtm());
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setAllowsMultipleSelection(multiple);
    if panel.runModal() != 1 {
        return vec![];
    }
    panel.URLs().iter().filter_map(|u| u.path().map(|p| PathBuf::from(p.to_string()))).collect()
}

fn show_page(i: usize) {
    let Some((scroll, window)) = SETTINGS.with(|s| s.borrow().as_ref().map(|s| (s.scroll.clone(), s.window.clone()))) else { return };
    SETTINGS.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.page = i;
        }
    });
    let doc = build(i);
    scroll.setDocumentView(Some(&doc));
    doc.scrollPoint(objc2_foundation::NSPoint::new(0.0, 0.0));
    window.setTitle(&ns(CATEGORIES.get(i).map(|c| c.0).unwrap_or("设置")));
}

/// Opens the settings window (or brings it to the front), on `page`.
pub fn open_page(page: usize) {
    let existing = SETTINGS.with(|s| s.borrow().as_ref().map(|s| (s.window.clone(), s.table.clone())));
    if let Some((w, t)) = existing {
        t.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(page), false);
        show_page(page);
        w.makeKeyAndOrderFront(None);
        return;
    }
    let m = mtm();
    let (w, h) = (SIDE_W + PAGE_W, 600.0);
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable | NSWindowStyleMask::FullSizeContentView;
    let window = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(m), rect(0.0, 0.0, w, h), style, NSBackingStoreType::Buffered, false) };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMinSize(objc2_foundation::NSSize::new(w, 420.0));
    window.setMaxSize(objc2_foundation::NSSize::new(w, 2000.0));

    let delegate: Retained<SideDelegate> = {
        let this = SideDelegate::alloc(m).set_ivars(());
        unsafe { msg_send![super(this), init] }
    };
    let table = NSTableView::initWithFrame(NSTableView::alloc(m), rect(0.0, 0.0, SIDE_W, h));
    let col = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(m), &ns("c"));
    col.setWidth(SIDE_W - 24.0);
    table.addTableColumn(&col);
    table.setHeaderView(None);
    // Same quiet gray highlight as the main window's sidebar (see SideRowView).
    table.setStyle(NSTableViewStyle::Plain);
    table.setBackgroundColor(&NSColor::clearColor());
    table.setIntercellSpacing(objc2_foundation::NSSize::new(0.0, 2.0));
    table.setRowHeight(32.0);
    unsafe {
        table.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        table.setDataSource(Some(ProtocolObject::from_ref(&*delegate)));
    }
    let side_scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0.0, 0.0, SIDE_W, h));
    side_scroll.setDocumentView(Some(&table));
    side_scroll.setDrawsBackground(false);
    side_scroll.setHasVerticalScroller(true);
    side_scroll.setAutohidesScrollers(true);
    side_scroll.setAutomaticallyAdjustsContentInsets(false);
    side_scroll.setContentInsets(objc2_foundation::NSEdgeInsets { top: 46.0, left: 10.0, bottom: 10.0, right: 10.0 });

    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(m), rect(0.0, 0.0, PAGE_W, h));
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setDrawsBackground(false);
    scroll.setAutomaticallyAdjustsContentInsets(false);

    let split = NSSplitViewController::new(m);
    let side_vc = NSViewController::new(m);
    side_vc.setView(&side_scroll);
    let main_vc = NSViewController::new(m);
    main_vc.setView(&scroll);
    let side_item = NSSplitViewItem::sidebarWithViewController(&side_vc);
    side_item.setMinimumThickness(SIDE_W);
    side_item.setMaximumThickness(SIDE_W);
    side_item.setCanCollapse(false);
    split.addSplitViewItem(&side_item);
    split.addSplitViewItem(&NSSplitViewItem::splitViewItemWithViewController(&main_vc));
    window.setContentViewController(Some(&split));
    window.setContentSize(objc2_foundation::NSSize::new(w, h));
    window.center();

    SETTINGS.with(|s| *s.borrow_mut() = Some(Settings { window: window.clone(), table: table.clone(), scroll, page, _delegate: delegate }));
    table.reloadData();
    table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(page), false);
    show_page(page);
    if g(|g| g.shot.is_some()) {
        window.orderFront(None);
    } else {
        window.makeKeyAndOrderFront(None);
    }
}

pub fn open() {
    open_page(0);
}

pub fn window() -> Option<Retained<NSWindow>> {
    SETTINGS.with(|s| s.borrow().as_ref().map(|s| s.window.clone()))
}
