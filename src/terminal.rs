//! The built-in terminal: a panel at the bottom of a window holding terminals that split
//! left/right and top/bottom (native split views, so the dividers drag).
//!
//! The terminal itself — escape sequences, screen, scrollback, the shell's pty — is
//! Alacritty's open-source engine (`alacritty_terminal`). This file only draws its screen
//! with AppKit and turns keys, the input method, the mouse and the clipboard into input.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::test::TermSize;
use alacritty_terminal::term::{Config as EngineConfig, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, AnyThread, DefinedClass, MainThreadOnly, Message};
use objc2_app_kit::NSAttributedStringNSStringDrawing;
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSFont, NSFontManager, NSFontTraitMask, NSMenu, NSResponder, NSSplitView, NSSplitViewDividerStyle,
    NSSplitViewDelegate, NSStackView, NSTextInputClient, NSView, NSWindow,
};
use objc2_foundation::{NSArray, NSAttributedString, NSAttributedStringKey, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRect, NSSize, NSString};

use crate::actions::g;
use crate::config::TermConfig;
use crate::kit::{self, mtm, ns, rect};

const PAD: f64 = 6.0;
const HEADER_H: f64 = 28.0;

// ---------------------------------------------------------------------------
// Colours

#[derive(Clone, Copy)]
struct Palette {
    fg: Rgb,
    bg: Rgb,
    cursor: Rgb,
    selection: Rgb,
    ansi: [Rgb; 16],
}

const fn rgb(v: u32) -> Rgb {
    Rgb { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8 }
}

/// Default colours for a dark and a light look (close to macOS Terminal's "Pro" / "Basic").
const DARK: Palette = Palette {
    fg: rgb(0xe5e5e7),
    bg: rgb(0x1e1e20),
    cursor: rgb(0xd0d0d0),
    selection: rgb(0x3f5f8a),
    ansi: [
        rgb(0x1e1e20), rgb(0xff6b68), rgb(0x67d38c), rgb(0xe5c07b), rgb(0x61afef), rgb(0xc678dd), rgb(0x56b6c2), rgb(0xd0d0d0),
        rgb(0x6b6b70), rgb(0xff8785), rgb(0x8ae0a6), rgb(0xf0d197), rgb(0x84c2f5), rgb(0xd799e8), rgb(0x7fcbd4), rgb(0xffffff),
    ],
};
const LIGHT: Palette = Palette {
    fg: rgb(0x1d1d1f),
    bg: rgb(0xffffff),
    cursor: rgb(0x3a3a3c),
    selection: rgb(0xb3d7ff),
    ansi: [
        rgb(0x000000), rgb(0xc91b00), rgb(0x00a33f), rgb(0xa58800), rgb(0x0451d6), rgb(0xb033c4), rgb(0x00a2b0), rgb(0xbfbfbf),
        rgb(0x686868), rgb(0xff4d3d), rgb(0x2bbf55), rgb(0xc8a800), rgb(0x2f7bf0), rgb(0xd254e6), rgb(0x00c0d0), rgb(0xffffff),
    ],
};

/// The colours the engine may ask for from its own thread (OSC 10/11/4 queries).
static PALETTE: LazyLock<Mutex<Palette>> = LazyLock::new(|| Mutex::new(DARK));

pub fn system_is_dark() -> bool {
    let app = objc2_app_kit::NSApplication::sharedApplication(mtm());
    let name = app.effectiveAppearance().name().to_string();
    name.contains("Dark")
}

fn hex(s: &str) -> Option<Rgb> {
    let h = crate::termimport::norm_hex(s)?;
    u32::from_str_radix(&h[1..], 16).ok().map(rgb)
}

fn palette_from(cfg: &TermConfig) -> Palette {
    let mut p = if system_is_dark() { DARK } else { LIGHT };
    if let Some(c) = hex(&cfg.foreground) {
        p.fg = c;
    }
    if let Some(c) = hex(&cfg.background) {
        p.bg = c;
    }
    if let Some(c) = hex(&cfg.cursor) {
        p.cursor = c;
    }
    if let Some(c) = hex(&cfg.selection) {
        p.selection = c;
    }
    for (i, s) in cfg.palette.iter().take(16).enumerate() {
        if let Some(c) = hex(s) {
            p.ansi[i] = c;
        }
    }
    p
}

fn indexed(p: &Palette, i: usize) -> Rgb {
    match i {
        0..=15 => p.ansi[i],
        16..=231 => {
            let i = i - 16;
            let step = |v: usize| if v == 0 { 0 } else { (55 + v * 40) as u8 };
            Rgb { r: step(i / 36), g: step((i / 6) % 6), b: step(i % 6) }
        }
        _ => {
            let v = (8 + (i.saturating_sub(232)) * 10) as u8;
            Rgb { r: v, g: v, b: v }
        }
    }
}

fn dim(c: Rgb) -> Rgb {
    Rgb { r: (c.r as f32 * 0.66) as u8, g: (c.g as f32 * 0.66) as u8, b: (c.b as f32 * 0.66) as u8 }
}

/// A colour as the screen shows it: the program's own changes (OSC) first, then ours.
fn resolve(c: Color, p: &Palette, over: &alacritty_terminal::term::color::Colors) -> Rgb {
    match c {
        Color::Spec(rgb) => rgb,
        Color::Indexed(i) => over[i as usize].unwrap_or_else(|| indexed(p, i as usize)),
        Color::Named(n) => {
            if let Some(c) = over[n] {
                return c;
            }
            let i = n as usize;
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => p.fg,
                NamedColor::Background => p.bg,
                NamedColor::Cursor => p.cursor,
                NamedColor::DimForeground => dim(p.fg),
                _ if i < 16 => p.ansi[i],
                _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
                    dim(p.ansi[i - NamedColor::DimBlack as usize])
                }
                _ => p.fg,
            }
        }
    }
}

fn ns_color(c: Rgb) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(c.r as f64 / 255.0, c.g as f64 / 255.0, c.b as f64 / 255.0, 1.0)
}

// ---------------------------------------------------------------------------
// Fonts and cell size

#[derive(Clone)]
struct Style {
    regular: Retained<NSFont>,
    bold: Retained<NSFont>,
    italic: Retained<NSFont>,
    bold_italic: Retained<NSFont>,
    /// Icons from Nerd Fonts (prompt themes use them) when the chosen font lacks them.
    symbols: Option<Retained<NSFont>>,
    cw: f64,
    ch: f64,
    /// Space above the glyphs inside a cell (when lines are taller than the font).
    y_off: f64,
    pal: Palette,
    option_meta: bool,
    shell: String,
}

thread_local! {
    static STYLE: RefCell<Option<Style>> = const { RefCell::new(None) };
}

fn base_font(cfg: &TermConfig) -> Retained<NSFont> {
    let size = if cfg.font_size >= 6.0 && cfg.font_size <= 72.0 { cfg.font_size } else { 13.0 };
    let name = cfg.font_family.trim();
    if !name.is_empty() {
        // A PostScript or full name ("JetBrainsMono-Regular"), then a family ("JetBrains Mono").
        if let Some(f) = NSFont::fontWithName_size(&ns(name), size) {
            return f;
        }
        let fm = NSFontManager::sharedFontManager(mtm());
        if let Some(f) = fm.fontWithFamily_traits_weight_size(&ns(name), NSFontTraitMask::empty(), 5, size) {
            return f;
        }
    }
    NSFont::monospacedSystemFontOfSize_weight(size, unsafe { objc2_app_kit::NSFontWeightRegular })
}

fn with_trait(f: &NSFont, t: NSFontTraitMask) -> Retained<NSFont> {
    NSFontManager::sharedFontManager(mtm()).convertFont_toHaveTrait(f, t)
}

fn style() -> Style {
    if let Some(s) = STYLE.with(|s| s.borrow().clone()) {
        return s;
    }
    let cfg = g(|g| g.cfg.builtin_terminal.clone());
    let regular = base_font(&cfg);
    let bold = with_trait(&regular, NSFontTraitMask::BoldFontMask);
    let italic = with_trait(&regular, NSFontTraitMask::ItalicFontMask);
    let bold_italic = with_trait(&bold, NSFontTraitMask::ItalicFontMask);
    let cw = attr_str("M", &regular, &NSColor::textColor(), false, false).size().width.max(1.0);
    let natural = (regular.ascender() - regular.descender() + regular.leading()).ceil().max(1.0);
    let lh = if cfg.line_height >= 0.8 && cfg.line_height <= 2.0 { cfg.line_height } else { 1.0 };
    let ch = (natural * lh).round().max(1.0);
    let pal = palette_from(&cfg);
    *PALETTE.lock().unwrap() = pal;
    let size = regular.pointSize();
    let symbols = ["SymbolsNFM", "Symbols Nerd Font Mono", "SymbolsNF", "Symbols Nerd Font"].iter().find_map(|n| NSFont::fontWithName_size(&ns(n), size));
    let s = Style {
        regular,
        bold,
        italic,
        bold_italic,
        symbols,
        cw,
        ch,
        y_off: ((ch - natural) / 2.0).max(0.0).floor(),
        pal,
        option_meta: cfg.option_as_meta,
        shell: cfg.shell.clone(),
    };
    STYLE.with(|x| *x.borrow_mut() = Some(s.clone()));
    s
}

/// Foreground, background, the 16 ANSI colours and the font, for the settings preview.
pub fn preview() -> (Retained<NSColor>, Retained<NSColor>, Vec<Retained<NSColor>>, Retained<NSFont>) {
    let st = style();
    (ns_color(st.pal.fg), ns_color(st.pal.bg), st.pal.ansi.iter().map(|c| ns_color(*c)).collect(), st.regular.clone())
}

/// The font, size or colours changed (settings, the config file, light/dark): redraw everything.
pub fn reload_style() {
    STYLE.with(|s| *s.borrow_mut() = None);
    // The tab position may have changed too.
    let wins: Vec<usize> = PANELS.with(|p| p.borrow().iter().map(|p| p.win).collect());
    for win in wins {
        refresh_tabs(win);
    }
    let ids: Vec<usize> = PANES.with(|p| p.borrow().iter().map(|p| p.id).collect());
    for id in ids {
        resized(id);
        redraw(id);
    }
}

fn attr_str(text: &str, font: &NSFont, color: &NSColor, underline: bool, strike: bool) -> Retained<NSAttributedString> {
    let one = NSNumber::new_isize(1);
    let mut keys: Vec<&NSAttributedStringKey> = unsafe { vec![objc2_app_kit::NSFontAttributeName, objc2_app_kit::NSForegroundColorAttributeName] };
    let font: &AnyObject = font;
    let color: &AnyObject = color;
    let num: &AnyObject = &one;
    let mut vals: Vec<&AnyObject> = vec![font, color];
    if underline {
        keys.push(unsafe { objc2_app_kit::NSUnderlineStyleAttributeName });
        vals.push(num);
    }
    if strike {
        keys.push(unsafe { objc2_app_kit::NSStrikethroughStyleAttributeName });
        vals.push(num);
    }
    let dict: Retained<NSDictionary<NSAttributedStringKey, AnyObject>> = NSDictionary::from_slices(&keys, &vals);
    unsafe { NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &ns(text), Some(&dict)) }
}

// ---------------------------------------------------------------------------
// The engine's events (they arrive on its pty thread)

#[derive(Clone)]
pub struct Listener {
    id: usize,
    tx: Arc<OnceLock<EventLoopSender>>,
    pending: Arc<AtomicBool>,
    size: Arc<Mutex<WindowSize>>,
}

impl Listener {
    fn write(&self, bytes: Vec<u8>) {
        if let Some(tx) = self.tx.get() {
            let _ = tx.send(Msg::Input(Cow::Owned(bytes)));
        }
    }
}

fn on_main(f: impl FnOnce() + Send + 'static) {
    dispatch2::DispatchQueue::main().exec_async(f);
}

impl EventListener for Listener {
    fn send_event(&self, ev: Event) {
        let id = self.id;
        match ev {
            Event::Wakeup => {
                if !self.pending.swap(true, Ordering::SeqCst) {
                    let p = self.pending.clone();
                    on_main(move || {
                        p.store(false, Ordering::SeqCst);
                        redraw(id);
                    });
                }
            }
            Event::PtyWrite(s) => self.write(s.into_bytes()),
            Event::Title(t) => on_main(move || set_title(id, t)),
            Event::ResetTitle => on_main(move || set_title(id, String::new())),
            Event::ChildExit(_) | Event::Exit => on_main(move || close_pane(id)),
            Event::ClipboardStore(_, text) => on_main(move || crate::actions::copy_text(&text)),
            Event::ClipboardLoad(_, fmt) => {
                let me = self.clone();
                on_main(move || {
                    let text = pasteboard_text();
                    me.write(fmt(&text).into_bytes());
                });
            }
            Event::ColorRequest(i, fmt) => {
                let p = *PALETTE.lock().unwrap();
                let c = match i {
                    256 => p.fg,
                    257 => p.bg,
                    258 => p.cursor,
                    i => indexed(&p, i),
                };
                self.write(fmt(c).into_bytes());
            }
            Event::TextAreaSizeRequest(fmt) => {
                let s = *self.size.lock().unwrap();
                self.write(fmt(s).into_bytes());
            }
            _ => {}
        }
    }
}

fn pasteboard_text() -> String {
    let pb = objc2_app_kit::NSPasteboard::generalPasteboard();
    pb.stringForType(unsafe { objc2_app_kit::NSPasteboardTypeString }).map(|s| s.to_string()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Terminals and the panels holding them

struct Pane {
    id: usize,
    view: Retained<TermView>,
    term: Arc<FairMutex<Term<Listener>>>,
    tx: EventLoopSender,
    size: Arc<Mutex<WindowSize>>,
    title: String,
    win: usize,
}

struct Panel {
    win: usize,
    outer: Retained<NSSplitView>,
    container: Retained<NSView>,
    body: Retained<NSView>,
    /// The tab strip in the header (tabs along the top).
    strip: Retained<NSStackView>,
    /// The header's name for the tab that shows (tabs on the right).
    title: Retained<objc2_app_kit::NSTextField>,
    /// The tab column on the right and the view holding its rows.
    list: Retained<NSView>,
    rows: Retained<NSView>,
    shown: bool,
}

/// A terminal tab: its terminals and how they are split.
struct Tab {
    tree: Node,
    /// The terminal last used in this tab.
    last: usize,
}

/// A window's terminal tabs and which one shows.
#[derive(Default)]
struct Tabs {
    tabs: Vec<Tab>,
    active: usize,
}

thread_local! {
    static PANES: RefCell<Vec<Pane>> = const { RefCell::new(Vec::new()) };
    static PANELS: RefCell<Vec<Panel>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<usize> = const { Cell::new(1) };
    static TABS: RefCell<HashMap<usize, Tabs>> = RefCell::new(HashMap::new());
}

fn win_key(w: &NSWindow) -> usize {
    w as *const NSWindow as usize
}

fn pane_term(id: usize) -> Option<(Arc<FairMutex<Term<Listener>>>, EventLoopSender)> {
    PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| (p.term.clone(), p.tx.clone())))
}

fn write(id: usize, bytes: Vec<u8>) {
    if let Some((term, tx)) = pane_term(id) {
        // Typing jumps back to the bottom and drops the selection, as in other terminals.
        {
            let mut t = term.lock();
            if t.grid().display_offset() != 0 {
                t.scroll_display(Scroll::Bottom);
            }
            t.selection = None;
        }
        let _ = tx.send(Msg::Input(Cow::Owned(bytes)));
        redraw(id);
    }
}

/// Lets a window hold a terminal panel below its files.
pub fn attach(window: &NSWindow, outer: &NSSplitView) {
    let m = mtm();
    let container = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, 800.0, 240.0));
    let header = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 240.0 - HEADER_H, 800.0, HEADER_H));
    header.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    let strip = NSStackView::new(m);
    strip.setSpacing(2.0);
    strip.setFrame(rect(8.0, 1.0, 800.0 - 160.0, HEADER_H - 2.0));
    strip.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    header.addSubview(&strip);
    let title = kit::secondary_label("终端", 12.0);
    title.setFrame(rect(12.0, 6.0, 800.0 - 170.0, 16.0));
    title.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
    header.addSubview(&title);
    let key = win_key(window);
    let stack = NSStackView::new(m);
    stack.setSpacing(2.0);
    for (sym, tip, f) in [
        ("plus", "新终端选项卡（⌃⇧`，在当前文件夹）", Box::new(move || new_tab(key)) as Box<dyn Fn()>),
        ("rectangle.split.2x1", "左右分屏 (⌘D)", Box::new(move || split_in(key, true))),
        ("rectangle.split.1x2", "上下分屏 (⇧⌘D)", Box::new(move || split_in(key, false))),
        ("chevron.down", "收起终端面板 (⌃`)", Box::new(move || hide(key))),
    ] {
        let b = kit::icon_button(sym, "", tip, move || f());
        stack.addView_inGravity(&b, objc2_app_kit::NSStackViewGravity::Trailing);
    }
    stack.setFrame(rect(800.0 - 140.0, 1.0, 132.0, HEADER_H - 2.0));
    stack.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
    header.addSubview(&stack);
    let line = objc2_app_kit::NSBox::initWithFrame(objc2_app_kit::NSBox::alloc(m), rect(0.0, HEADER_H - 1.0, 800.0, 1.0));
    line.setBoxType(objc2_app_kit::NSBoxType::Separator);
    line.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin);
    header.addSubview(&line);
    container.addSubview(&header);
    let body = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, 800.0, 240.0 - HEADER_H));
    body.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    container.addSubview(&body);
    // The tab column on the right (shown with two or more tabs).
    let list = NSView::initWithFrame(NSView::alloc(m), rect(800.0 - LIST_W, 0.0, LIST_W, 240.0 - HEADER_H));
    list.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewHeightSizable);
    let edge = objc2_app_kit::NSBox::initWithFrame(objc2_app_kit::NSBox::alloc(m), rect(0.0, 0.0, 1.0, 240.0 - HEADER_H));
    edge.setBoxType(objc2_app_kit::NSBoxType::Separator);
    edge.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
    list.addSubview(&edge);
    let rows = NSView::initWithFrame(NSView::alloc(m), rect(1.0, 0.0, LIST_W - 1.0, 240.0 - HEADER_H));
    rows.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    list.addSubview(&rows);
    list.setHidden(true);
    container.addSubview(&list);
    PANELS.with(|p| {
        p.borrow_mut().push(Panel { win: key, outer: outer.retain(), container, body, strip, title, list, rows, shown: false });
    });
}

fn panel_parts(win: usize) -> Option<(Retained<NSSplitView>, Retained<NSView>, Retained<NSView>, bool)> {
    PANELS.with(|p| p.borrow().iter().find(|p| p.win == win).map(|p| (p.outer.clone(), p.container.clone(), p.body.clone(), p.shown)))
}

fn panes_of(win: usize) -> Vec<usize> {
    PANES.with(|p| p.borrow().iter().filter(|p| p.win == win).map(|p| p.id).collect())
}

fn view_of(id: usize) -> Option<Retained<TermView>> {
    PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| p.view.clone()))
}

fn show(win: usize) {
    let Some((outer, container, _, shown)) = panel_parts(win) else { return };
    if shown {
        return;
    }
    outer.addSubview(&container);
    outer.adjustSubviews();
    let h = outer.frame().size.height;
    outer.setPosition_ofDividerAtIndex((h * 0.58).max(160.0), 0);
    PANELS.with(|p| {
        if let Some(p) = p.borrow_mut().iter_mut().find(|p| p.win == win) {
            p.shown = true;
        }
    });
}

fn hide(win: usize) {
    let Some((outer, container, _, shown)) = panel_parts(win) else { return };
    if !shown {
        return;
    }
    container.removeFromSuperview();
    outer.adjustSubviews();
    PANELS.with(|p| {
        if let Some(p) = p.borrow_mut().iter_mut().find(|p| p.win == win) {
            p.shown = false;
        }
    });
    if let Some(b) = crate::browser::key_browser() {
        crate::browser::focus_files(&b);
    }
}

fn focus(id: usize) {
    if let Some(v) = view_of(id) {
        if let Some(w) = v.window() {
            w.makeFirstResponder(Some(&v));
        }
    }
}

/// The terminal to act on in a window: the one last used in the tab that shows.
fn focused_in(win: usize) -> Option<usize> {
    TABS.with(|t| {
        let t = t.borrow();
        let tab = t.get(&win)?.tabs.get(t.get(&win)?.active)?;
        let mut ids = vec![];
        leaves(&tab.tree, &mut ids);
        ids.iter().copied().find(|id| *id == tab.last).or_else(|| ids.first().copied())
    })
}

/// Remembers which terminal of its tab was used last.
fn note_focus(id: usize) {
    TABS.with(|t| {
        for set in t.borrow_mut().values_mut() {
            for tab in set.tabs.iter_mut() {
                let mut ids = vec![];
                leaves(&tab.tree, &mut ids);
                if ids.contains(&id) {
                    tab.last = id;
                }
            }
        }
    });
}

fn default_dir(win: usize) -> PathBuf {
    crate::browser::all_browsers()
        .into_iter()
        .find(|b| b.v.get().map(|v| win_key(&v.window) == win).unwrap_or(false))
        .and_then(|b| crate::browser::active_of(b.id))
        .map(|b| cwd_of(&b))
        .unwrap_or_else(crate::config::home)
}

/// A new tab with a terminal in the current folder.
fn new_tab(win: usize) {
    show(win);
    if let Some(id) = new_root(win, default_dir(win)) {
        focus(id);
    }
}

/// ⌃⇧`: a new terminal tab in the key window.
pub fn new_tab_focused() {
    if let Some(b) = crate::browser::key_browser() {
        new_tab(win_key(&b.v().window));
    }
}

/// Shows tab `idx` of the window.
fn select_tab(win: usize, idx: usize) {
    let changed = TABS.with(|t| {
        let mut t = t.borrow_mut();
        let Some(set) = t.get_mut(&win) else { return false };
        if idx >= set.tabs.len() {
            return false;
        }
        if let Some(cur) = set.tabs.get_mut(set.active) {
            capture(&mut cur.tree);
        }
        set.active = idx;
        true
    });
    if changed {
        rebuild(win);
        refresh_tabs(win);
        if let Some(id) = focused_in(win) {
            focus(id);
        }
    }
}

/// Shows tab `idx` in the key window (used by the --screenshot check).
pub fn select_tab_focused(idx: usize) {
    if let Some(b) = crate::browser::key_browser() {
        select_tab(win_key(&b.v().window), idx);
    }
}

/// Moves to the next (or previous) tab.
fn cycle_tab(win: usize, step: isize) {
    let target = TABS.with(|t| {
        let t = t.borrow();
        let set = t.get(&win)?;
        let n = set.tabs.len() as isize;
        (n > 1).then(|| ((set.active as isize + step).rem_euclid(n)) as usize)
    });
    if let Some(i) = target {
        select_tab(win, i);
    }
}

/// Closes every terminal in tab `idx`.
fn close_tab(win: usize, idx: usize) {
    let ids = TABS.with(|t| {
        let t = t.borrow();
        let mut ids = vec![];
        if let Some(tab) = t.get(&win).and_then(|s| s.tabs.get(idx)) {
            leaves(&tab.tree, &mut ids);
        }
        ids
    });
    for id in ids {
        close_pane(id);
    }
}

/// A short name for a tab: the shell's title (its folder when it reports user@host:dir),
/// and how many terminals the tab holds.
fn tab_label(win: usize, idx: usize) -> (String, usize) {
    let (last, count) = TABS.with(|t| {
        let t = t.borrow();
        let Some(tab) = t.get(&win).and_then(|s| s.tabs.get(idx)) else { return (0, 0) };
        let mut ids = vec![];
        leaves(&tab.tree, &mut ids);
        (if ids.contains(&tab.last) { tab.last } else { ids.first().copied().unwrap_or(0) }, ids.len())
    });
    let title = PANES.with(|p| p.borrow().iter().find(|p| p.id == last).map(|p| p.title.clone())).unwrap_or_default();
    let mut name = match title.split_once(':') {
        Some((who, place)) if who.contains('@') && !place.trim().is_empty() => place.trim().to_string(),
        _ => title.trim().to_string(),
    };
    if name.is_empty() {
        name = format!("终端 {}", idx + 1);
    }
    if name.chars().count() > 24 {
        let tail: String = name.chars().rev().take(23).collect::<Vec<_>>().into_iter().rev().collect();
        name = format!("…{tail}");
    }
    (name, count)
}

/// Tabs in a column on the right (like VS Code) rather than along the top.
fn tabs_on_right() -> bool {
    g(|g| g.cfg.builtin_terminal.tabs != "top")
}

const LIST_W: f64 = 180.0;

/// The tab's icon: a terminal, or a split when it holds several.
fn tab_symbol(count: usize) -> &'static str {
    if count > 1 { "rectangle.split.2x1" } else { "apple.terminal" }
}

/// Places the terminals and (when it shows) the tab column inside the panel.
fn layout_panel(win: usize) {
    let Some((container, body, list)) = PANELS.with(|p| p.borrow().iter().find(|p| p.win == win).map(|p| (p.container.clone(), p.body.clone(), p.list.clone()))) else {
        return;
    };
    let n = TABS.with(|t| t.borrow().get(&win).map(|s| s.tabs.len()).unwrap_or(0));
    let show_list = tabs_on_right() && n > 1;
    let b = container.bounds();
    let h = (b.size.height - HEADER_H).max(0.0);
    let w = if show_list { (b.size.width - LIST_W).max(100.0) } else { b.size.width };
    body.setFrame(rect(0.0, 0.0, w, h));
    list.setFrame(rect(w, 0.0, LIST_W, h));
    list.setHidden(!show_list);
}

/// Redraws the tabs: in the header strip, or in the column on the right.
fn refresh_tabs(win: usize) {
    let Some((strip, rows, title)) = PANELS.with(|p| p.borrow().iter().find(|p| p.win == win).map(|p| (p.strip.clone(), p.rows.clone(), p.title.clone()))) else {
        return;
    };
    for v in strip.arrangedSubviews().iter() {
        strip.removeArrangedSubview(&v);
        v.removeFromSuperview();
    }
    for v in rows.subviews().iter() {
        v.removeFromSuperview();
    }
    let (n, active) = TABS.with(|t| t.borrow().get(&win).map(|s| (s.tabs.len(), s.active)).unwrap_or((0, 0)));
    let right = tabs_on_right();
    let tip = |count: usize| {
        if count > 1 { format!("这个选项卡分成了 {count} 个终端（⇧⌘[ / ⇧⌘] 切换选项卡）") } else { "切换终端选项卡（⇧⌘[ / ⇧⌘]）".to_string() }
    };
    if right {
        // The header names the tab that shows; the column lists them all.
        let (name, count) = if n > 0 { tab_label(win, active) } else { ("终端".into(), 1) };
        title.setStringValue(&ns(&if count > 1 { format!("{name}（{count} 个终端）") } else { name }));
        title.setHidden(false);
        let rh = rows.bounds().size.height;
        let rw = rows.bounds().size.width;
        for i in 0..n {
            let (name, count) = tab_label(win, i);
            let top = 6.0 + i as f64 * 28.0;
            let row = NSView::initWithFrame(NSView::alloc(mtm()), rect(6.0, rh - top - 26.0, rw - 12.0, 26.0));
            row.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin | NSAutoresizingMaskOptions::ViewWidthSizable);
            if i == active {
                let hl = objc2_app_kit::NSBox::initWithFrame(objc2_app_kit::NSBox::alloc(mtm()), row.bounds());
                hl.setBoxType(objc2_app_kit::NSBoxType::Custom);
                hl.setBorderWidth(0.0);
                hl.setCornerRadius(6.0);
                hl.setFillColor(&NSColor::labelColor().colorWithAlphaComponent(0.1));
                hl.setTitlePosition(objc2_app_kit::NSTitlePosition::NoTitle);
                hl.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
                row.addSubview(&hl);
            }
            let b = kit::button(&name, move || select_tab(win, i));
            b.setBordered(false);
            b.setAlignment(objc2_app_kit::NSTextAlignment::Left);
            b.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            if let Some(img) = kit::symbol(tab_symbol(count)) {
                b.setImage(Some(&img));
                b.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            b.setToolTip(Some(&ns(&tip(count))));
            b.setFrame(rect(6.0, 2.0, row.bounds().size.width - 32.0, 22.0));
            b.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
            row.addSubview(&b);
            let x = kit::icon_button("xmark", "", "关闭这个终端选项卡", move || close_tab(win, i));
            x.setFrame(rect(row.bounds().size.width - 24.0, 3.0, 20.0, 20.0));
            x.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinXMargin);
            row.addSubview(&x);
            rows.addSubview(&row);
        }
    } else {
        title.setHidden(true);
        for i in 0..n {
            let (name, count) = tab_label(win, i);
            let b = kit::button(&name, move || select_tab(win, i));
            b.setButtonType(objc2_app_kit::NSButtonType::PushOnPushOff);
            b.setBezelStyle(objc2_app_kit::NSBezelStyle::AccessoryBarAction);
            b.setFont(Some(&NSFont::systemFontOfSize(12.0)));
            if let Some(img) = kit::symbol(tab_symbol(count)) {
                b.setImage(Some(&img));
                b.setImagePosition(objc2_app_kit::NSCellImagePosition::ImageLeading);
            }
            b.setState(if i == active { objc2_app_kit::NSControlStateValueOn } else { objc2_app_kit::NSControlStateValueOff });
            b.setToolTip(Some(&ns(&tip(count))));
            strip.addView_inGravity(&b, objc2_app_kit::NSStackViewGravity::Leading);
            if n > 1 {
                let x = kit::icon_button("xmark", "", "关闭这个终端选项卡", move || close_tab(win, i));
                strip.addView_inGravity(&x, objc2_app_kit::NSStackViewGravity::Leading);
            }
        }
    }
    layout_panel(win);
}

fn cwd_of(b: &crate::browser::Browser) -> PathBuf {
    b.cwd().unwrap_or_else(crate::config::home)
}

/// ⌃`: show the panel (starting a terminal in the current folder) and focus it; hide it
/// when the terminal already has the keyboard.
pub fn toggle(b: &std::rc::Rc<crate::browser::Browser>) {
    let window = b.v().window.clone();
    let win = win_key(&window);
    let Some((_, _, _, shown)) = panel_parts(win) else { return };
    let in_term = window
        .firstResponder()
        .map(|r| PANES.with(|p| p.borrow().iter().any(|p| Retained::as_ptr(&p.view) as usize == Retained::as_ptr(&r) as usize)))
        .unwrap_or(false);
    if shown && in_term {
        hide(win);
        return;
    }
    show(win);
    match focused_in(win) {
        Some(id) => focus(id),
        None => {
            if let Some(id) = new_root(win, cwd_of(b)) {
                focus(id);
            }
        }
    }
}

/// Opens a terminal in `dir`, in a new tab of the panel.
pub fn open_at(b: &std::rc::Rc<crate::browser::Browser>, dir: PathBuf) {
    let win = win_key(&b.v().window);
    show(win);
    if let Some(id) = new_root(win, dir) {
        focus(id);
    }
}

/// Splits the terminal the person is using in the key window (menu commands).
pub fn split_focused(vertical: bool) {
    let Some(b) = crate::browser::key_browser() else { return };
    let win = win_key(&b.v().window);
    show(win);
    split_in(win, vertical);
}

fn split_in(win: usize, vertical: bool) {
    let dir = default_dir(win);
    let id = match focused_in(win) {
        Some(target) => split(target, vertical, dir),
        None => new_root(win, dir),
    };
    if let Some(id) = id {
        focus(id);
    }
}

// The layout of a window's terminals is kept as a small tree; every change rebuilds the
// split views from it (keeping the sizes the person dragged), instead of moving views
// around inside live split views.

enum Node {
    Leaf(usize),
    Split {
        /// Side by side (true) or stacked (false).
        vertical: bool,
        kids: Vec<Node>,
        /// Each child's share of the space.
        fracs: Vec<f64>,
        view: Option<Retained<NSSplitView>>,
    },
}

/// Reads the current divider positions back into the tree.
fn capture(node: &mut Node) {
    if let Node::Split { vertical, kids, fracs, view } = node {
        if let Some(s) = view {
            let subs = s.subviews();
            if subs.count() == kids.len() {
                let sizes: Vec<f64> = subs.iter().map(|v| if *vertical { v.frame().size.width } else { v.frame().size.height }).collect();
                let total: f64 = sizes.iter().sum();
                if total > 1.0 {
                    *fracs = sizes.iter().map(|x| x / total).collect();
                }
            }
        }
        for k in kids.iter_mut() {
            capture(k);
        }
    }
}

/// Puts `new` next to `target`: into the same row or column when it already splits that way.
fn insert(node: &mut Node, target: usize, new: usize, vertical: bool) -> bool {
    match node {
        Node::Leaf(id) if *id == target => {
            *node = Node::Split { vertical, kids: vec![Node::Leaf(target), Node::Leaf(new)], fracs: vec![0.5, 0.5], view: None };
            true
        }
        Node::Leaf(_) => false,
        Node::Split { vertical: v, kids, fracs, .. } => {
            if *v == vertical {
                if let Some(i) = kids.iter().position(|k| matches!(k, Node::Leaf(id) if *id == target)) {
                    let half = fracs[i] / 2.0;
                    fracs[i] = half;
                    kids.insert(i + 1, Node::Leaf(new));
                    fracs.insert(i + 1, half);
                    return true;
                }
            }
            kids.iter_mut().any(|k| insert(k, target, new, vertical))
        }
    }
}

/// The tree without terminal `id` (a split left with one child becomes that child).
fn without(node: Node, id: usize) -> Option<Node> {
    match node {
        Node::Leaf(x) => (x != id).then_some(Node::Leaf(x)),
        Node::Split { vertical, kids, fracs, .. } => {
            let (mut nk, mut nf) = (vec![], vec![]);
            for (k, f) in kids.into_iter().zip(fracs) {
                if let Some(k) = without(k, id) {
                    nk.push(k);
                    nf.push(f);
                }
            }
            match nk.len() {
                0 => None,
                1 => nk.pop(),
                _ => {
                    let total: f64 = nf.iter().sum::<f64>().max(1e-6);
                    let nf = nf.iter().map(|f| f / total).collect();
                    Some(Node::Split { vertical, kids: nk, fracs: nf, view: None })
                }
            }
        }
    }
}

/// Makes the views for `node` filling `frame`.
fn build(node: &mut Node, frame: NSRect) -> Option<Retained<NSView>> {
    match node {
        Node::Leaf(id) => {
            let v = view_of(*id)?;
            v.removeFromSuperview();
            v.setFrame(frame);
            Some(unsafe { Retained::cast_unchecked::<NSView>(v) })
        }
        Node::Split { vertical, kids, fracs, view } => {
            let s = NSSplitView::initWithFrame(NSSplitView::alloc(mtm()), frame);
            s.setVertical(*vertical);
            s.setDividerStyle(NSSplitViewDividerStyle::Thin);
            // A classic split view sizes its subviews from their frames, which are set here.
            s.setArrangesAllSubviews(false);
            // When the window resizes, every terminal keeps its share (see SplitSizer).
            SIZER.with(|d| s.setDelegate(Some(ProtocolObject::from_ref(&**d))));
            let gap = s.dividerThickness();
            let n = kids.len().max(1);
            let length = if *vertical { frame.size.width } else { frame.size.height };
            let room = (length - gap * (n as f64 - 1.0)).max(0.0);
            let mut at = 0.0;
            for (i, kid) in kids.iter_mut().enumerate() {
                let share = fracs.get(i).copied().unwrap_or(1.0 / n as f64);
                let size = if i + 1 == n { (length - at).max(0.0) } else { (room * share).floor() };
                let r = if *vertical { rect(at, 0.0, size, frame.size.height) } else { rect(0.0, at, frame.size.width, size) };
                if let Some(v) = build(kid, r) {
                    s.addSubview(&v);
                }
                at += size + gap;
            }
            s.adjustSubviews();
            *view = Some(s.clone());
            Some(unsafe { Retained::cast_unchecked::<NSView>(s) })
        }
    }
}

fn leaves(node: &Node, out: &mut Vec<usize>) {
    match node {
        Node::Leaf(id) => out.push(*id),
        Node::Split { kids, .. } => kids.iter().for_each(|k| leaves(k, out)),
    }
}

/// Lays out the tab that shows, from its tree (the other tabs' terminals keep running).
fn rebuild(win: usize) {
    let Some((_, _, body, _)) = panel_parts(win) else { return };
    for v in body.subviews().iter() {
        v.removeFromSuperview();
    }
    let built = TABS.with(|t| {
        let mut t = t.borrow_mut();
        let set = t.get_mut(&win)?;
        let active = set.active;
        set.tabs.get_mut(active).and_then(|tab| build(&mut tab.tree, body.bounds()))
    });
    if let Some(v) = built {
        v.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
        body.addSubview(&v);
    }
    let mut ids = vec![];
    TABS.with(|t| {
        if let Some(tab) = t.borrow().get(&win).and_then(|s| s.tabs.get(s.active)) {
            leaves(&tab.tree, &mut ids);
        }
    });
    for id in ids {
        resized(id);
        redraw(id);
    }
}

/// A new tab holding one terminal in `dir`.
fn new_root(win: usize, dir: PathBuf) -> Option<usize> {
    let (_, _, body, _) = panel_parts(win)?;
    let (id, _) = spawn(win, dir, body.bounds().size)?;
    TABS.with(|t| {
        let mut t = t.borrow_mut();
        let set = t.entry(win).or_default();
        if let Some(cur) = set.tabs.get_mut(set.active) {
            capture(&mut cur.tree);
        }
        set.tabs.push(Tab { tree: Node::Leaf(id), last: id });
        set.active = set.tabs.len() - 1;
    });
    rebuild(win);
    refresh_tabs(win);
    Some(id)
}

/// Puts a new terminal beside (`vertical`) or below `target`, in the same tab.
fn split(target: usize, vertical: bool, dir: PathBuf) -> Option<usize> {
    let view = view_of(target)?;
    let win = PANES.with(|p| p.borrow().iter().find(|p| p.id == target).map(|p| p.win))?;
    let (id, _) = spawn(win, dir, view.frame().size)?;
    TABS.with(|t| {
        let mut t = t.borrow_mut();
        let set = t.entry(win).or_default();
        let idx = set
            .tabs
            .iter()
            .position(|tab| {
                let mut ids = vec![];
                leaves(&tab.tree, &mut ids);
                ids.contains(&target)
            })
            .unwrap_or(set.active);
        if set.tabs.is_empty() {
            set.tabs.push(Tab { tree: Node::Leaf(target), last: target });
        }
        let idx = idx.min(set.tabs.len() - 1);
        set.active = idx;
        let tab = &mut set.tabs[idx];
        capture(&mut tab.tree);
        if !insert(&mut tab.tree, target, id, vertical) {
            // The tree lost track of `target`: put the new one beside everything.
            let old = std::mem::replace(&mut tab.tree, Node::Leaf(id));
            tab.tree = Node::Split { vertical, kids: vec![old, Node::Leaf(id)], fracs: vec![0.5, 0.5], view: None };
        }
        tab.last = id;
    });
    rebuild(win);
    refresh_tabs(win);
    Some(id)
}

/// The shell ended (or the person closed it): remove the terminal.
pub fn close_pane(id: usize) {
    let Some(p) = PANES.with(|p| {
        let mut v = p.borrow_mut();
        v.iter().position(|p| p.id == id).map(|i| v.remove(i))
    }) else {
        return;
    };
    let _ = p.tx.send(Msg::Shutdown);
    p.view.removeFromSuperview();
    TABS.with(|t| {
        let mut t = t.borrow_mut();
        let Some(set) = t.get_mut(&p.win) else { return };
        let Some(idx) = set.tabs.iter().position(|tab| {
            let mut ids = vec![];
            leaves(&tab.tree, &mut ids);
            ids.contains(&id)
        }) else {
            return;
        };
        let mut tab = set.tabs.remove(idx);
        capture(&mut tab.tree);
        match without(tab.tree, id) {
            Some(rest) => set.tabs.insert(idx, Tab { tree: rest, last: tab.last }),
            None => {
                // The tab is empty: show the one beside it.
                if set.active > idx || set.active >= set.tabs.len() {
                    set.active = set.active.saturating_sub(1);
                }
            }
        }
    });
    rebuild(p.win);
    refresh_tabs(p.win);
    match focused_in(p.win) {
        Some(other) => focus(other),
        None => hide(p.win),
    }
}

/// The window closed: end its shells.
pub fn window_closed(window: &NSWindow) {
    let win = win_key(window);
    let ids = panes_of(win);
    PANES.with(|p| {
        let mut v = p.borrow_mut();
        for x in v.iter().filter(|x| x.win == win) {
            let _ = x.tx.send(Msg::Shutdown);
        }
        v.retain(|x| x.win != win);
    });
    let _ = ids;
    PANELS.with(|p| p.borrow_mut().retain(|x| x.win != win));
    TABS.with(|t| t.borrow_mut().remove(&win));
}

fn set_title(id: usize, t: String) {
    let win = PANES.with(|p| {
        let mut v = p.borrow_mut();
        let pane = v.iter_mut().find(|p| p.id == id)?;
        pane.title = t;
        Some(pane.win)
    });
    if let Some(win) = win {
        show_title(win);
    }
}

fn show_title(win: usize) {
    refresh_tabs(win);
}

fn locale_utf8() -> String {
    let id = objc2_foundation::NSLocale::currentLocale().localeIdentifier().to_string();
    let base = id.split('@').next().unwrap_or("en_US").to_string();
    if base.contains('_') { format!("{base}.UTF-8") } else { "en_US.UTF-8".into() }
}

/// Starts a shell in `dir` with Alacritty's engine and makes its view.
fn spawn(win: usize, dir: PathBuf, size: NSSize) -> Option<(usize, Retained<TermView>)> {
    let st = style();
    let id = NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    let (cols, rows) = grid_size(&st, size);
    let ws = WindowSize { num_lines: rows as u16, num_cols: cols as u16, cell_width: st.cw as u16, cell_height: st.ch as u16 };
    let size_cell = Arc::new(Mutex::new(ws));
    let listener = Listener { id, tx: Arc::new(OnceLock::new()), pending: Arc::new(AtomicBool::new(false)), size: size_cell.clone() };
    let term = Arc::new(FairMutex::new(Term::new(EngineConfig::default(), &TermSize::new(cols, rows), listener.clone())));
    let mut env = HashMap::new();
    env.insert("TERM".to_string(), "xterm-256color".to_string());
    env.insert("COLORTERM".to_string(), "truecolor".to_string());
    env.insert("TERM_PROGRAM".to_string(), "WinExplorer".to_string());
    if std::env::var("LANG").map(|l| l.is_empty()).unwrap_or(true) {
        env.insert("LANG".to_string(), locale_utf8());
    }
    let shell = {
        let mut parts = st.shell.split_whitespace().map(String::from);
        parts.next().map(|prog| tty::Shell::new(prog, parts.collect()))
    };
    let dir = if dir.is_dir() { dir } else { crate::config::home() };
    let opts = tty::Options { shell, working_directory: Some(dir), drain_on_exit: false, env, ..Default::default() };
    let pty = match tty::new(&opts, ws, id as u64) {
        Ok(p) => p,
        Err(e) => {
            crate::actions::toast_err(&format!("启动终端失败：{e}"));
            return None;
        }
    };
    let el = EventLoop::new(term.clone(), listener.clone(), pty, false, false).ok()?;
    let tx = el.channel();
    let _ = listener.tx.set(tx.clone());
    el.spawn();
    let view = TermView::create(id, size);
    PANES.with(|p| p.borrow_mut().push(Pane { id, view: view.clone(), term, tx, size: size_cell, title: String::new(), win }));
    Some((id, view))
}

fn grid_size(st: &Style, size: NSSize) -> (usize, usize) {
    let cols = ((size.width - 2.0 * PAD) / st.cw).floor().max(2.0) as usize;
    let rows = ((size.height - 2.0 * PAD) / st.ch).floor().max(1.0) as usize;
    (cols, rows)
}

/// The view's size changed: tell the engine and the shell how many rows and columns fit.
fn resized(id: usize) {
    let Some((view, term, tx, size)) = PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| (p.view.clone(), p.term.clone(), p.tx.clone(), p.size.clone()))) else {
        return;
    };
    let st = style();
    let (cols, rows) = grid_size(&st, view.frame().size);
    let ws = WindowSize { num_lines: rows as u16, num_cols: cols as u16, cell_width: st.cw as u16, cell_height: st.ch as u16 };
    let changed = {
        let mut s = size.lock().unwrap();
        let c = s.num_cols != ws.num_cols || s.num_lines != ws.num_lines || s.cell_width != ws.cell_width || s.cell_height != ws.cell_height;
        *s = ws;
        c
    };
    {
        let mut t = term.lock();
        if t.columns() != cols || t.screen_lines() != rows {
            t.resize(TermSize::new(cols, rows));
        }
    }
    if changed {
        let _ = tx.send(Msg::Resize(ws));
    }
}

/// Closes `n` terminals from the middle of the list (used by the --screenshot check).
pub fn close_some(n: usize) {
    for _ in 0..n {
        let ids: Vec<usize> = PANES.with(|p| p.borrow().iter().map(|p| p.id).collect());
        if ids.len() > 1 {
            close_pane(ids[ids.len() / 2]);
        }
    }
}

/// Types `text` into every terminal (used by the --screenshot check).
pub fn type_everywhere(text: &str) {
    let ids: Vec<usize> = PANES.with(|p| p.borrow().iter().map(|p| p.id).collect());
    for id in ids {
        write(id, text.as_bytes().to_vec());
    }
}

fn redraw(id: usize) {
    if let Some(v) = view_of(id) {
        v.setNeedsDisplay(true);
    }
}

// ---------------------------------------------------------------------------
// Drawing

struct TextRun {
    x: f64,
    y: f64,
    text: String,
    fg: Rgb,
    flags: Flags,
}

/// Private-use characters: Nerd Font icons and Powerline arrows.
fn is_icon(text: &str) -> bool {
    text.chars().next().map(|c| matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD)).unwrap_or(false)
}

fn font_for<'a>(st: &'a Style, flags: Flags) -> &'a NSFont {
    match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
        (true, true) => &st.bold_italic,
        (true, false) => &st.bold,
        (false, true) => &st.italic,
        _ => &st.regular,
    }
}

fn draw(view: &TermView) {
    let id = view.ivars().id.get();
    let Some((term, _)) = pane_term(id) else { return };
    let st = style();
    let focused = view.window().map(|w| w.isKeyWindow() && w.firstResponder().map(|r| (&*r as *const NSResponder as usize) == (view as *const TermView as usize)).unwrap_or(false)).unwrap_or(false);
    let t = term.lock();
    let content = t.renderable_content();
    let over = content.colors;
    let bg_default = resolve(Color::Named(NamedColor::Background), &st.pal, over);
    ns_color(bg_default).setFill();
    NSBezierPath::fillRect(view.bounds());

    let offset = content.display_offset as i32;
    let sel = content.selection;
    let mut bgs: Vec<(f64, f64, f64, Rgb)> = vec![];
    let mut runs: Vec<TextRun> = vec![];
    let underline_flags = Flags::ALL_UNDERLINES;
    for cell in content.display_iter {
        let flags = cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let row = cell.point.line.0 + offset;
        let col = cell.point.column.0;
        let x = PAD + col as f64 * st.cw;
        let y = PAD + row as f64 * st.ch;
        let width = if flags.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 } * st.cw;
        let mut fg = resolve(cell.fg, &st.pal, over);
        let mut bg = resolve(cell.bg, &st.pal, over);
        if flags.contains(Flags::DIM) {
            fg = dim(fg);
        }
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if flags.contains(Flags::HIDDEN) {
            fg = bg;
        }
        if sel.map(|s| s.contains(cell.point)).unwrap_or(false) {
            bg = st.pal.selection;
        }
        if bg != bg_default {
            match bgs.last_mut() {
                Some(last) if last.1 == y && (last.0 + last.2 - x).abs() < 0.5 && last.3 == bg => last.2 += width,
                _ => bgs.push((x, y, width, bg)),
            }
        }
        let c = cell.c;
        if c == ' ' && !flags.intersects(underline_flags | Flags::STRIKEOUT) {
            continue;
        }
        let style_flags = flags & (Flags::BOLD | Flags::ITALIC | underline_flags | Flags::STRIKEOUT);
        let ascii = c.is_ascii_graphic() || c == ' ';
        if ascii {
            if let Some(last) = runs.last_mut() {
                let end = last.x + last.text.chars().count() as f64 * st.cw;
                if last.y == y && (end - x).abs() < 0.5 && last.fg == fg && last.flags == style_flags && last.text.is_ascii() {
                    last.text.push(c);
                    continue;
                }
            }
        }
        let mut text = c.to_string();
        if let Some(zw) = cell.zerowidth() {
            text.extend(zw.iter());
        }
        // Wide and non-ASCII characters go one per cell so they stay on the grid.
        runs.push(TextRun { x, y, text, fg, flags: style_flags });
        if !ascii {
            runs.push(TextRun { x: x + width, y, text: String::new(), fg, flags: Flags::empty() });
        }
    }
    for (x, y, w, c) in bgs {
        ns_color(c).setFill();
        NSBezierPath::fillRect(rect(x, y, w, st.ch));
    }
    for r in &runs {
        if r.text.is_empty() {
            continue;
        }
        let font = match &st.symbols {
            Some(sym) if is_icon(&r.text) && !has_glyph(font_for(&st, r.flags), &r.text) => &**sym,
            _ => font_for(&st, r.flags),
        };
        let s = attr_str(&r.text, font, &ns_color(r.fg), r.flags.intersects(underline_flags), r.flags.contains(Flags::STRIKEOUT));
        s.drawAtPoint(NSPoint::new(r.x, r.y + st.y_off));
    }

    // The cursor (or the text being composed in an input method).
    let cur = content.cursor;
    let marked = view.ivars().marked.borrow().clone();
    let cx = PAD + cur.point.column.0 as f64 * st.cw;
    let cy = PAD + (cur.point.line.0 + offset) as f64 * st.ch;
    let ccolor = resolve(Color::Named(NamedColor::Cursor), &st.pal, over);
    if !marked.is_empty() {
        let s = attr_str(&marked, &st.regular, &ns_color(st.pal.fg), true, false);
        let w = s.size().width;
        ns_color(bg_default).setFill();
        NSBezierPath::fillRect(rect(cx, cy, w, st.ch));
        s.drawAtPoint(NSPoint::new(cx, cy + st.y_off));
        ns_color(ccolor).setFill();
        NSBezierPath::fillRect(rect(cx + w, cy, 2.0, st.ch));
    } else if cur.shape != CursorShape::Hidden && offset == 0 || (cur.shape != CursorShape::Hidden && cur.point.line.0 + offset >= 0) {
        let cell = &t.grid()[cur.point];
        let w = if cell.flags.contains(Flags::WIDE_CHAR) { 2.0 * st.cw } else { st.cw };
        let r = rect(cx, cy, w, st.ch);
        if !focused {
            ns_color(ccolor).setStroke();
            NSBezierPath::strokeRect(rect(cx + 0.5, cy + 0.5, w - 1.0, st.ch - 1.0));
        } else {
            match cur.shape {
                CursorShape::Beam => {
                    ns_color(ccolor).setFill();
                    NSBezierPath::fillRect(rect(cx, cy, 2.0, st.ch));
                }
                CursorShape::Underline => {
                    ns_color(ccolor).setFill();
                    NSBezierPath::fillRect(rect(cx, cy + st.ch - 2.0, w, 2.0));
                }
                CursorShape::HollowBlock => {
                    ns_color(ccolor).setStroke();
                    NSBezierPath::strokeRect(rect(cx + 0.5, cy + 0.5, w - 1.0, st.ch - 1.0));
                }
                _ => {
                    ns_color(ccolor).setFill();
                    NSBezierPath::fillRect(r);
                    if cell.c != ' ' {
                        let s = attr_str(&cell.c.to_string(), font_for(&st, cell.flags), &ns_color(bg_default), false, false);
                        s.drawAtPoint(NSPoint::new(cx, cy + st.y_off));
                    }
                }
            }
        }
    }
}

/// Whether `font` itself draws the first character of `text`.
fn has_glyph(font: &NSFont, text: &str) -> bool {
    let set = font.coveredCharacterSet();
    text.chars().next().map(|c| set.longCharacterIsMember(c as u32)).unwrap_or(true)
}

// ---------------------------------------------------------------------------
// Keyboard

/// Bytes for keys that aren't text: arrows, function keys, Return, Backspace...
fn special_key(code: u16, flags: NSEventModifierFlags, app_cursor: bool, meta: bool) -> Option<Vec<u8>> {
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let alt = flags.contains(NSEventModifierFlags::Option);
    let ctrl = flags.contains(NSEventModifierFlags::Control);
    let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
    let csi = |final_: &str| -> Vec<u8> {
        if m > 1 { format!("\x1b[1;{m}{final_}").into_bytes() } else if app_cursor { format!("\x1bO{final_}").into_bytes() } else { format!("\x1b[{final_}").into_bytes() }
    };
    let tilde = |n: u8| -> Vec<u8> { if m > 1 { format!("\x1b[{n};{m}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() } };
    Some(match code {
        36 | 76 => b"\r".to_vec(),
        48 => if shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() },
        51 => if alt && meta { b"\x1b\x7f".to_vec() } else if ctrl { b"\x08".to_vec() } else { b"\x7f".to_vec() },
        53 => b"\x1b".to_vec(),
        117 => tilde(3),
        // Option+←/→ move by word, as in Terminal and iTerm2.
        123 if alt && !shift && !ctrl => b"\x1bb".to_vec(),
        124 if alt && !shift && !ctrl => b"\x1bf".to_vec(),
        123 => csi("D"),
        124 => csi("C"),
        125 => csi("B"),
        126 => csi("A"),
        115 => csi("H"),
        119 => csi("F"),
        116 => tilde(5),
        121 => tilde(6),
        122 => b"\x1bOP".to_vec(),
        120 => b"\x1bOQ".to_vec(),
        99 => b"\x1bOR".to_vec(),
        118 => b"\x1bOS".to_vec(),
        96 => tilde(15),
        97 => tilde(17),
        98 => tilde(18),
        100 => tilde(19),
        101 => tilde(20),
        109 => tilde(21),
        103 => tilde(23),
        111 => tilde(24),
        _ => return None,
    })
}

fn ctrl_byte(c: char) -> Option<u8> {
    Some(match c.to_ascii_lowercase() {
        c @ 'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 27,
        '\\' | '4' => 28,
        ']' | '5' => 29,
        '^' | '6' => 30,
        '_' | '-' | '7' => 31,
        '?' | '8' => 127,
        _ => return None,
    })
}

fn key_down(view: &TermView, event: &NSEvent) {
    let id = view.ivars().id.get();
    let Some((term, _)) = pane_term(id) else { return };
    let st = style();
    let flags = event.modifierFlags();
    let composing = !view.ivars().marked.borrow().is_empty();
    if !composing {
        let app_cursor = term.lock().mode().contains(TermMode::APP_CURSOR);
        let meta = st.option_meta;
        if let Some(bytes) = special_key(event.keyCode(), flags, app_cursor, meta) {
            return write(id, bytes);
        }
        let plain = event.charactersIgnoringModifiers().map(|s| s.to_string()).unwrap_or_default();
        if flags.contains(NSEventModifierFlags::Control) {
            if let Some(b) = plain.chars().next().and_then(ctrl_byte) {
                let mut v = vec![];
                if flags.contains(NSEventModifierFlags::Option) && meta {
                    v.push(0x1b);
                }
                v.push(b);
                return write(id, v);
            }
        }
        if flags.contains(NSEventModifierFlags::Option) && meta && !plain.is_empty() {
            let mut v = vec![0x1b];
            v.extend(plain.as_bytes());
            return write(id, v);
        }
    }
    // Text, including Chinese and other input methods.
    view.interpretKeyEvents(&NSArray::from_slice(&[event]));
}

fn paste(id: usize) {
    let Some((term, _)) = pane_term(id) else { return };
    let text = pasteboard_text().replace("\r\n", "\r").replace('\n', "\r");
    if text.is_empty() {
        return;
    }
    let bracketed = term.lock().mode().contains(TermMode::BRACKETED_PASTE);
    let bytes = if bracketed { format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes() } else { text.into_bytes() };
    write(id, bytes);
}

fn copy(id: usize) -> bool {
    let Some((term, _)) = pane_term(id) else { return false };
    let text = term.lock().selection_to_string();
    match text {
        Some(t) if !t.is_empty() => {
            crate::actions::copy_text(&t);
            true
        }
        _ => false,
    }
}

fn clear(id: usize) {
    if let Some((term, _)) = pane_term(id) {
        term.lock().grid_mut().clear_history();
    }
    write(id, b"\x0c".to_vec());
}

/// ⌘ shortcuts while a terminal has the keyboard. True when handled.
fn key_equivalent(view: &TermView, event: &NSEvent) -> bool {
    let is_first = view.window().and_then(|w| w.firstResponder()).map(|r| (&*r as *const NSResponder as usize) == (view as *const TermView as usize)).unwrap_or(false);
    if !is_first {
        return false;
    }
    let flags = event.modifierFlags();
    if !flags.contains(NSEventModifierFlags::Command) {
        return false;
    }
    let id = view.ivars().id.get();
    let shift = flags.contains(NSEventModifierFlags::Shift);
    let key = event.charactersIgnoringModifiers().map(|s| s.to_string().to_lowercase()).unwrap_or_default();
    let win = PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| p.win)).unwrap_or(0);
    match key.as_str() {
        "c" if !shift => copy(id),
        "v" if !shift => {
            paste(id);
            true
        }
        "d" => {
            note_focus(id);
            split_in(win, !shift);
            true
        }
        "k" if !shift => {
            clear(id);
            true
        }
        // ⇧⌘[ and ⇧⌘] switch terminal tabs (window tabs while the files have the keyboard).
        "[" | "{" if shift => {
            cycle_tab(win, -1);
            true
        }
        "]" | "}" if shift => {
            cycle_tab(win, 1);
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Mouse

fn grid_point(view: &TermView, event: &NSEvent) -> (Point, Side) {
    let st = style();
    let p = view.convertPoint_fromView(event.locationInWindow(), None);
    let id = view.ivars().id.get();
    let (cols, rows, offset) = pane_term(id)
        .map(|(t, _)| {
            let t = t.lock();
            (t.columns(), t.screen_lines(), t.grid().display_offset() as i32)
        })
        .unwrap_or((80, 24, 0));
    let fx = ((p.x - PAD) / st.cw).max(0.0);
    let col = (fx.floor() as usize).min(cols.saturating_sub(1));
    let row = (((p.y - PAD) / st.ch).floor().max(0.0) as i32).min(rows as i32 - 1);
    let side = if fx.fract() < 0.5 { Side::Left } else { Side::Right };
    (Point::new(Line(row - offset), Column(col)), side)
}

fn mouse_down(view: &TermView, event: &NSEvent) {
    if let Some(w) = view.window() {
        w.makeFirstResponder(Some(view));
    }
    let id = view.ivars().id.get();
    let Some((term, _)) = pane_term(id) else { return };
    let (point, side) = grid_point(view, event);
    let ty = match event.clickCount() {
        2 => SelectionType::Semantic,
        n if n >= 3 => SelectionType::Lines,
        _ => SelectionType::Simple,
    };
    {
        let mut t = term.lock();
        t.selection = if ty == SelectionType::Simple && event.modifierFlags().contains(NSEventModifierFlags::Shift) {
            t.selection.take().map(|mut s| {
                s.update(point, side);
                s
            })
        } else {
            Some(Selection::new(ty, point, side))
        };
        if ty != SelectionType::Simple {
            if let Some(s) = t.selection.as_mut() {
                s.update(point, side);
            }
        }
    }
    redraw(id);
}

fn mouse_dragged(view: &TermView, event: &NSEvent) {
    let id = view.ivars().id.get();
    let Some((term, _)) = pane_term(id) else { return };
    let (point, side) = grid_point(view, event);
    if let Some(s) = term.lock().selection.as_mut() {
        s.update(point, side);
    }
    redraw(id);
}

fn mouse_up(view: &TermView, _event: &NSEvent) {
    let id = view.ivars().id.get();
    let Some((term, _)) = pane_term(id) else { return };
    let mut t = term.lock();
    if t.selection.as_ref().map(|s| s.is_empty()).unwrap_or(false) {
        t.selection = None;
    }
}

fn scroll_wheel(view: &TermView, event: &NSEvent) {
    let id = view.ivars().id.get();
    let Some((term, tx)) = pane_term(id) else { return };
    let st = style();
    let dy = if event.hasPreciseScrollingDeltas() { event.scrollingDeltaY() / st.ch } else { event.scrollingDeltaY() };
    let acc = view.ivars().scroll.get() + dy;
    let lines = acc.trunc() as i32;
    view.ivars().scroll.set(acc - lines as f64);
    if lines == 0 {
        return;
    }
    let mut t = term.lock();
    let mode = *t.mode();
    if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
        // Full-screen programs (less, vim) get arrow keys instead.
        let key: &[u8] = if lines > 0 { if mode.contains(TermMode::APP_CURSOR) { b"\x1bOA" } else { b"\x1b[A" } } else if mode.contains(TermMode::APP_CURSOR) { b"\x1bOB" } else { b"\x1b[B" };
        let bytes: Vec<u8> = key.iter().copied().cycle().take(key.len() * lines.unsigned_abs() as usize).collect();
        drop(t);
        let _ = tx.send(Msg::Input(Cow::Owned(bytes)));
    } else {
        t.scroll_display(Scroll::Delta(lines));
        drop(t);
        redraw(id);
    }
}

fn context_menu(view: &TermView) -> Retained<NSMenu> {
    let id = view.ivars().id.get();
    let win = PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| p.win)).unwrap_or(0);
    let has_sel = pane_term(id).map(|(t, _)| t.lock().selection.is_some()).unwrap_or(false);
    let mut mb = kit::Mb::default();
    mb.item_enabled("复制", Some("doc.on.doc"), Some("⌘C"), has_sel, move || {
        copy(id);
    });
    mb.item("粘贴", Some("doc.on.clipboard"), Some("⌘V"), move || paste(id));
    mb.sep();
    mb.item("新建终端选项卡", Some("plus"), Some("⌃⇧`"), move || new_tab(win));
    mb.item("左右分屏", Some("rectangle.split.2x1"), Some("⌘D"), move || {
        note_focus(id);
        split_in(win, true);
    });
    mb.item("上下分屏", Some("rectangle.split.1x2"), Some("⇧⌘D"), move || {
        note_focus(id);
        split_in(win, false);
    });
    mb.sep();
    mb.item("清屏", Some("clear"), Some("⌘K"), move || clear(id));
    mb.item("终端设置…", Some("gearshape"), None, || crate::settings::open_page(crate::settings::TERMINAL_PAGE));
    mb.sep();
    mb.item("关闭此终端", Some("xmark"), None, move || close_pane(id));
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm()), &ns(""));
    kit::fill_menu(&menu, mb);
    menu
}

// ---------------------------------------------------------------------------
// The view

define_class!(
    /// Resizes a split view's terminals in proportion to their current sizes.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXTermSplitSizer"]
    pub struct SplitSizer;

    unsafe impl NSObjectProtocol for SplitSizer {}

    unsafe impl NSSplitViewDelegate for SplitSizer {
        #[unsafe(method(splitView:resizeSubviewsWithOldSize:))]
        fn resize_subviews(&self, split: &NSSplitView, old: NSSize) {
            share_space(split, old);
        }
    }
);

thread_local! {
    static SIZER: Retained<SplitSizer> = {
        let this = SplitSizer::alloc(mtm()).set_ivars(());
        unsafe { msg_send![super(this), init] }
    };
}

/// Gives each subview of `split` the same share of its new size as it had of the old one.
fn share_space(split: &NSSplitView, old: NSSize) {
    let subs = split.subviews();
    let n = subs.count();
    if n == 0 {
        return;
    }
    let vertical = split.isVertical();
    let gap = split.dividerThickness();
    let new = split.bounds().size;
    let along = |s: NSSize| if vertical { s.width } else { s.height };
    let old_room = (along(old) - gap * (n as f64 - 1.0)).max(1.0);
    let new_room = (along(new) - gap * (n as f64 - 1.0)).max(0.0);
    let total = if vertical { new.width } else { new.height };
    let mut at = 0.0;
    for (i, v) in subs.iter().enumerate() {
        let len = along(v.frame().size);
        let size = if i + 1 == n { (total - at).max(0.0) } else { (len / old_room * new_room).floor().max(0.0) };
        let r = if vertical { rect(at, 0.0, size, new.height) } else { rect(0.0, at, new.width, size) };
        v.setFrame(r);
        at += size + gap;
    }
}

pub struct TermIvars {
    id: Cell<usize>,
    /// Text an input method is composing (shown at the cursor, not yet sent).
    marked: RefCell<String>,
    scroll: Cell<f64>,
}

define_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXTermView"]
    #[ivars = TermIvars]
    pub struct TermView;

    unsafe impl NSObjectProtocol for TermView {}

    unsafe impl NSTextInputClient for TermView {
        #[unsafe(method(insertText:replacementRange:))]
        fn insert_text(&self, string: &AnyObject, _range: NSRange) {
            let text = if let Some(s) = string.downcast_ref::<NSString>() {
                s.to_string()
            } else if let Some(a) = string.downcast_ref::<NSAttributedString>() {
                a.string().to_string()
            } else {
                String::new()
            };
            self.ivars().marked.borrow_mut().clear();
            if !text.is_empty() {
                write(self.ivars().id.get(), text.into_bytes());
            }
        }

        #[unsafe(method(doCommandBySelector:))]
        fn do_command(&self, _sel: Sel) {}

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        fn set_marked(&self, string: &AnyObject, _sel: NSRange, _rep: NSRange) {
            let text = if let Some(s) = string.downcast_ref::<NSString>() {
                s.to_string()
            } else if let Some(a) = string.downcast_ref::<NSAttributedString>() {
                a.string().to_string()
            } else {
                String::new()
            };
            *self.ivars().marked.borrow_mut() = text;
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(unmarkText))]
        fn unmark(&self) {
            self.ivars().marked.borrow_mut().clear();
            self.setNeedsDisplay(true);
        }

        #[unsafe(method(selectedRange))]
        fn selected_range(&self) -> NSRange {
            NSRange::new(objc2_foundation::NSNotFound as usize, 0)
        }

        #[unsafe(method(markedRange))]
        fn marked_range(&self) -> NSRange {
            let n = self.ivars().marked.borrow().encode_utf16().count();
            if n == 0 { NSRange::new(objc2_foundation::NSNotFound as usize, 0) } else { NSRange::new(0, n) }
        }

        #[unsafe(method(hasMarkedText))]
        fn has_marked(&self) -> bool {
            !self.ivars().marked.borrow().is_empty()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        fn substring(&self, _range: NSRange, _actual: *mut NSRange) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn valid_attributes(&self) -> Retained<NSArray<NSAttributedStringKey>> {
            NSArray::new()
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        fn first_rect(&self, _range: NSRange, _actual: *mut NSRange) -> NSRect {
            cursor_screen_rect(self)
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn char_index(&self, _p: NSPoint) -> usize {
            0
        }
    }

    impl TermView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first(&self) -> bool {
            true
        }

        #[unsafe(method(becomeFirstResponder))]
        fn become_first(&self) -> bool {
            let id = self.ivars().id.get();
            if let Some(win) = PANES.with(|p| p.borrow().iter().find(|p| p.id == id).map(|p| p.win)) {
                note_focus(id);
                show_title(win);
            }
            self.setNeedsDisplay(true);
            true
        }

        #[unsafe(method(resignFirstResponder))]
        fn resign_first(&self) -> bool {
            self.setNeedsDisplay(true);
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _r: NSRect) {
            draw(self);
        }

        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            unsafe {
                let _: () = msg_send![super(self), setFrameSize: size];
            }
            resized(self.ivars().id.get());
        }

        #[unsafe(method(keyDown:))]
        fn key_down_m(&self, event: &NSEvent) {
            key_down(self, event);
        }

        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent_m(&self, event: &NSEvent) -> bool {
            key_equivalent(self, event) || unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down_m(&self, event: &NSEvent) {
            mouse_down(self, event);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged_m(&self, event: &NSEvent) {
            mouse_dragged(self, event);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up_m(&self, event: &NSEvent) {
            mouse_up(self, event);
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel_m(&self, event: &NSEvent) {
            scroll_wheel(self, event);
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, _event: &NSEvent) -> Option<Retained<NSMenu>> {
            Some(context_menu(self))
        }

        #[unsafe(method(resetCursorRects))]
        fn reset_cursor_rects(&self) {
            self.addCursorRect_cursor(self.bounds(), &NSCursor::IBeamCursor());
        }

        #[unsafe(method(copy:))]
        fn copy_m(&self, _s: Option<&AnyObject>) {
            copy(self.ivars().id.get());
        }

        #[unsafe(method(paste:))]
        fn paste_m(&self, _s: Option<&AnyObject>) {
            paste(self.ivars().id.get());
        }

        // Dropping files types their paths, as in macOS Terminal.
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _info: &ProtocolObject<dyn objc2_app_kit::NSDraggingInfo>) -> objc2_app_kit::NSDragOperation {
            objc2_app_kit::NSDragOperation::Copy
        }

        #[unsafe(method(draggingUpdated:))]
        fn dragging_updated(&self, _info: &ProtocolObject<dyn objc2_app_kit::NSDraggingInfo>) -> objc2_app_kit::NSDragOperation {
            objc2_app_kit::NSDragOperation::Copy
        }

        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, info: &ProtocolObject<dyn objc2_app_kit::NSDraggingInfo>) -> bool {
            drop_on(self, &objc2_app_kit::NSDraggingInfo::draggingPasteboard(info))
        }
    }
);

/// Characters a shell would read specially, escaped with a backslash like Terminal does.
pub fn shell_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_whitespace() || "!\"#$&'()*;<>?[\\]^`{|}~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Files dropped on a terminal become their escaped absolute paths (with a space after,
/// ready for the next argument); dropped text is typed as it is.
fn drop_on(view: &TermView, pb: &objc2_app_kit::NSPasteboard) -> bool {
    let id = view.ivars().id.get();
    let files = crate::mac::files_from_pasteboard(pb);
    let text = if !files.is_empty() {
        let mut t = files.iter().map(|p| shell_escape(&p.to_string_lossy())).collect::<Vec<_>>().join(" ");
        t.push(' ');
        t
    } else {
        pb.stringForType(unsafe { objc2_app_kit::NSPasteboardTypeString }).map(|s| s.to_string()).unwrap_or_default()
    };
    if text.is_empty() {
        return false;
    }
    if let Some(w) = view.window() {
        w.makeFirstResponder(Some(view));
    }
    write(id, text.into_bytes());
    true
}

impl TermView {
    fn create(id: usize, size: NSSize) -> Retained<Self> {
        let this = Self::alloc(mtm()).set_ivars(TermIvars { id: Cell::new(id), marked: RefCell::new(String::new()), scroll: Cell::new(0.0) });
        let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: rect(0.0, 0.0, size.width.max(100.0), size.height.max(60.0))] };
        view.registerForDraggedTypes(&NSArray::from_slice(&[unsafe { objc2_app_kit::NSPasteboardTypeFileURL }, unsafe { objc2_app_kit::NSPasteboardTypeString }]));
        view
    }
}

/// Where the input method's candidate window should appear: at the cursor, in screen coordinates.
fn cursor_screen_rect(view: &TermView) -> NSRect {
    let st = style();
    let id = view.ivars().id.get();
    let (col, row) = pane_term(id)
        .map(|(t, _)| {
            let t = t.lock();
            let c = t.grid().cursor.point;
            (c.column.0, c.line.0 + t.grid().display_offset() as i32)
        })
        .unwrap_or((0, 0));
    let r = rect(PAD + col as f64 * st.cw, PAD + row as f64 * st.ch, st.cw, st.ch);
    let in_window = view.convertRect_toView(r, None);
    view.window().map(|w| w.convertRectToScreen(in_window)).unwrap_or(in_window)
}

#[allow(dead_code)]
fn _unused(_: ProtocolObject<dyn NSObjectProtocol>, _: Sel) {
    let _ = sel!(copy:);
}

#[cfg(test)]
mod tests {
    #[test]
    fn escapes_dropped_paths_like_terminal() {
        assert_eq!(super::shell_escape("/Users/me/My Files/a(1)&b's.txt"), "/Users/me/My\\ Files/a\\(1\\)\\&b\\'s.txt");
        assert_eq!(super::shell_escape("/tmp/中文 文件"), "/tmp/中文\\ 文件");
    }
}
