//! Small helpers for building native AppKit UI from Rust: buttons and menu items that run
//! Rust closures, labels, SF Symbols, file icons, and native context menus.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSButton, NSColor, NSControl, NSEventModifierFlags, NSFont, NSImage, NSLineBreakMode, NSMenu, NSMenuItem, NSTextField,
    NSWorkspace,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

pub fn mtm() -> MainThreadMarker {
    MainThreadMarker::new().expect("UI runs on the main thread")
}

pub fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

pub fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

// ---------------------------------------------------------------------------
// Closures behind buttons and menu items

type Cb = Rc<dyn Fn()>;

thread_local! {
    static CALLBACKS: RefCell<Vec<Cb>> = const { RefCell::new(Vec::new()) };
    static TARGET: RefCell<Option<Retained<Target>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXTarget"]
    pub struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(act:))]
        fn act(&self, sender: Option<&AnyObject>) {
            let Some(sender) = sender else { return };
            let tag: isize = unsafe { msg_send![sender, tag] };
            run_callback(tag);
        }

        #[unsafe(method(runDeferred:))]
        fn run_deferred(&self, tag: Option<&objc2_foundation::NSNumber>) {
            if let Some(t) = tag {
                run_callback(t.integerValue());
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _timer: Option<&AnyObject>) {
            crate::actions::tick();
        }

        #[unsafe(method(screenshot:))]
        fn screenshot(&self, _timer: Option<&AnyObject>) {
            crate::actions::take_screenshot();
        }
    }
);

pub fn target() -> Retained<Target> {
    TARGET.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| {
                let this = Target::alloc(mtm()).set_ivars(());
                unsafe { msg_send![super(this), init] }
            })
            .clone()
    })
}

/// Stores a closure and returns the tag that runs it.
pub fn callback(f: impl Fn() + 'static) -> isize {
    CALLBACKS.with(|c| {
        let mut c = c.borrow_mut();
        c.push(Rc::new(f));
        (c.len() - 1) as isize
    })
}

/// Runs `f` once the current event is handled (outside AppKit's own callbacks).
pub fn defer(f: impl Fn() + 'static) {
    let tag = callback(f);
    let n = objc2_foundation::NSNumber::new_isize(tag);
    unsafe {
        let _: () = msg_send![&*target(), performSelector: sel!(runDeferred:), withObject: &*n, afterDelay: 0.0f64];
    }
}

fn run_callback(tag: isize) {
    // Take the closure out first: it may create more buttons (and so more callbacks).
    let cb = CALLBACKS.with(|c| c.borrow().get(tag as usize).cloned());
    if let Some(cb) = cb {
        cb();
    }
}

/// Points a control at a Rust closure.
pub fn on_action(control: &NSControl, f: impl Fn() + 'static) {
    let tag = callback(f);
    control.setTag(tag);
    unsafe {
        control.setTarget(Some(&target()));
        control.setAction(Some(sel!(act:)));
    }
}

// ---------------------------------------------------------------------------
// Images

pub fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
}

thread_local! {
    static ICONS: RefCell<HashMap<String, Retained<NSImage>>> = RefCell::new(HashMap::new());
}

/// Finder's icon for a file, cached by kind (by path for apps, volumes and special folders).
pub fn file_icon(path: &Path, key: &str) -> Retained<NSImage> {
    if let Some(i) = ICONS.with(|m| m.borrow().get(key).cloned()) {
        return i;
    }
    let img = NSWorkspace::sharedWorkspace().iconForFile(&ns(&path.to_string_lossy()));
    img.setSize(NSSize::new(32.0, 32.0));
    ICONS.with(|m| m.borrow_mut().insert(key.to_string(), img.clone()));
    img
}

// ---------------------------------------------------------------------------
// Controls

pub fn label(text: &str) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm());
    l.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    l
}

pub fn secondary_label(text: &str, size: f64) -> Retained<NSTextField> {
    let l = label(text);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    l
}

pub fn wrapping_label(text: &str, size: f64, secondary: bool) -> Retained<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&ns(text), mtm());
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    if secondary {
        l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    l
}

pub fn bold_label(text: &str, size: f64) -> Retained<NSTextField> {
    let l = label(text);
    l.setFont(Some(&NSFont::boldSystemFontOfSize(size)));
    l
}

pub fn button(title: &str, f: impl Fn() + 'static) -> Retained<NSButton> {
    let b = unsafe { NSButton::buttonWithTitle_target_action(&ns(title), None, None, mtm()) };
    on_action(&b, f);
    b
}

/// A borderless toolbar-style button with an SF Symbol (and optional title).
pub fn icon_button(sym: &str, title: &str, tip: &str, f: impl Fn() + 'static) -> Retained<NSButton> {
    let img = symbol(sym).unwrap_or_else(|| NSImage::new());
    let b = if title.is_empty() {
        unsafe { NSButton::buttonWithImage_target_action(&img, None, None, mtm()) }
    } else {
        unsafe { NSButton::buttonWithTitle_image_target_action(&ns(title), &img, None, None, mtm()) }
    };
    b.setBordered(false);
    b.setBezelStyle(objc2_app_kit::NSBezelStyle::Toolbar);
    b.setBordered(true);
    b.setShowsBorderOnlyWhileMouseInside(true);
    if !title.is_empty() {
        b.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
    }
    if !tip.is_empty() {
        b.setToolTip(Some(&ns(tip)));
    }
    on_action(&b, f);
    b
}

// ---------------------------------------------------------------------------
// Menus

/// A menu description: items run closures.
pub enum MItem {
    Item { title: String, symbol: Option<&'static str>, key: Option<&'static str>, enabled: bool, action: Cb },
    Sep,
    Sub { title: String, symbol: Option<&'static str>, items: Vec<MItem> },
}

#[derive(Default)]
pub struct Mb {
    pub items: Vec<MItem>,
}

impl Mb {
    pub fn item(&mut self, title: impl Into<String>, symbol: Option<&'static str>, key: Option<&'static str>, f: impl Fn() + 'static) {
        self.items.push(MItem::Item { title: title.into(), symbol, key, enabled: true, action: Rc::new(f) });
    }
    pub fn item_enabled(&mut self, title: impl Into<String>, symbol: Option<&'static str>, key: Option<&'static str>, enabled: bool, f: impl Fn() + 'static) {
        self.items.push(MItem::Item { title: title.into(), symbol, key, enabled, action: Rc::new(f) });
    }
    pub fn sep(&mut self) {
        if !self.items.is_empty() && !matches!(self.items.last(), Some(MItem::Sep)) {
            self.items.push(MItem::Sep);
        }
    }
    pub fn sub(&mut self, title: impl Into<String>, symbol: Option<&'static str>, f: impl FnOnce(&mut Mb)) {
        let mut child = Mb::default();
        f(&mut child);
        if !child.items.is_empty() {
            self.items.push(MItem::Sub { title: title.into(), symbol, items: child.items });
        }
    }
}

thread_local! {
    /// Closures of the context menu that is open (replaced each time a menu is built).
    static MENU_CBS: RefCell<Vec<Cb>> = const { RefCell::new(Vec::new()) };
    static MENU_TARGET: RefCell<Option<Retained<MenuTarget>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXMenuTarget"]
    pub struct MenuTarget;

    unsafe impl NSObjectProtocol for MenuTarget {}

    impl MenuTarget {
        #[unsafe(method(pick:))]
        fn pick(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            let cb = MENU_CBS.with(|c| c.borrow().get(tag as usize).cloned());
            if let Some(cb) = cb {
                cb();
            }
        }
    }
);

fn menu_target() -> Retained<MenuTarget> {
    MENU_TARGET.with(|t| {
        t.borrow_mut()
            .get_or_insert_with(|| {
                let this = MenuTarget::alloc(mtm()).set_ivars(());
                unsafe { msg_send![super(this), init] }
            })
            .clone()
    })
}

pub fn parse_key(k: &str) -> (String, NSEventModifierFlags) {
    let mut mods = NSEventModifierFlags::empty();
    let mut rest = String::new();
    for ch in k.chars() {
        match ch {
            '⌘' => mods |= NSEventModifierFlags::Command,
            '⌥' => mods |= NSEventModifierFlags::Option,
            '⇧' => mods |= NSEventModifierFlags::Shift,
            '⌃' => mods |= NSEventModifierFlags::Control,
            c => rest.push(c),
        }
    }
    let key = match rest.as_str() {
        "⌫" => "\u{8}".to_string(),
        "↩" => "\r".to_string(),
        "↑" => "\u{F700}".to_string(),
        "↓" => "\u{F701}".to_string(),
        "空格" => " ".to_string(),
        "F2" => "\u{F705}".to_string(),
        s => s.to_lowercase(),
    };
    (key, mods)
}

/// Fills `menu` (emptied first) from a description. The previous context menu's closures are dropped.
pub fn fill_menu(menu: &NSMenu, mb: Mb) {
    menu.removeAllItems();
    menu.setAutoenablesItems(false);
    MENU_CBS.with(|c| c.borrow_mut().clear());
    let t = menu_target();
    add_items(menu, mb.items, &t);
}

fn add_items(menu: &NSMenu, items: Vec<MItem>, t: &MenuTarget) {
    let m = mtm();
    for it in items {
        match it {
            MItem::Sep => menu.addItem(&NSMenuItem::separatorItem(m)),
            MItem::Item { title, symbol: sym, key, enabled, action } => {
                let (k, mods) = key.map(parse_key).unwrap_or((String::new(), NSEventModifierFlags::empty()));
                let mi = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(m), &ns(&title), Some(sel!(pick:)), &ns(&k)) };
                if key.is_some() {
                    mi.setKeyEquivalentModifierMask(mods);
                }
                unsafe { mi.setTarget(Some(t)) };
                let tag = MENU_CBS.with(|c| {
                    let mut c = c.borrow_mut();
                    c.push(action);
                    c.len() - 1
                });
                mi.setTag(tag as isize);
                mi.setEnabled(enabled);
                if let Some(s) = sym {
                    mi.setImage(symbol(s).as_deref());
                }
                menu.addItem(&mi);
            }
            MItem::Sub { title, symbol: sym, items } => {
                let mi = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(m), &ns(&title), None, &ns("")) };
                if let Some(s) = sym {
                    mi.setImage(symbol(s).as_deref());
                }
                let sub = NSMenu::initWithTitle(NSMenu::alloc(m), &ns(&title));
                sub.setAutoenablesItems(false);
                add_items(&sub, items, t);
                mi.setSubmenu(Some(&sub));
                menu.addItem(&mi);
            }
        }
    }
}

/// Pops a menu up just below a button.
pub fn popup_below(view: &objc2_app_kit::NSView, mb: Mb) {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm()), &ns(""));
    fill_menu(&menu, mb);
    let h = view.bounds().size.height;
    let flipped = view.isFlipped();
    let y = if flipped { h + 4.0 } else { -4.0 };
    menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(0.0, y), Some(view));
}

// ---------------------------------------------------------------------------
// Disk usage bar (blue, red when over 90% like Windows)

pub fn capacity_bar(frame: NSRect) -> Retained<objc2_app_kit::NSLevelIndicator> {
    let bar = objc2_app_kit::NSLevelIndicator::initWithFrame(objc2_app_kit::NSLevelIndicator::alloc(mtm()), frame);
    bar.setLevelIndicatorStyle(objc2_app_kit::NSLevelIndicatorStyle::ContinuousCapacity);
    bar.setMinValue(0.0);
    bar.setMaxValue(1.0);
    bar.setWarningValue(0.9);
    bar.setCriticalValue(0.9);
    bar.setFillColor(Some(&NSColor::systemBlueColor()));
    bar.setWarningFillColor(Some(&NSColor::systemRedColor()));
    bar.setCriticalFillColor(Some(&NSColor::systemRedColor()));
    bar.setEditable(false);
    bar.setEnabled(false);
    bar
}

/// Shows how full a disk is: blue, red from 90% like Windows.
pub fn set_usage(bar: &objc2_app_kit::NSLevelIndicator, frac: f64) {
    bar.setDoubleValue(frac);
    let c = if frac >= 0.9 { NSColor::systemRedColor() } else { NSColor::systemBlueColor() };
    bar.setFillColor(Some(&c));
    bar.setWarningFillColor(Some(&c));
    bar.setCriticalFillColor(Some(&c));
}

/// How full a disk is (0..1).
pub fn used_fraction(free: u64, total: u64) -> f64 {
    if total == 0 { 0.0 } else { (1.0 - free as f64 / total as f64).clamp(0.0, 1.0) }
}
