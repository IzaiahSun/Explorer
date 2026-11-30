//! Quick Look preview (space bar) with the system's own preview panel, inside the app.

use std::cell::RefCell;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadOnly, define_class, msg_send};
use objc2_foundation::NSURL;
use objc2_quick_look_ui::{QLPreviewItem, QLPreviewPanel, QLPreviewPanelDataSource};

use crate::kit::{mtm, ns};

thread_local! {
    static ITEMS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    static SOURCE: RefCell<Option<Retained<Source>>> = const { RefCell::new(None) };
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WXPreviewSource"]
    pub struct Source;

    unsafe impl NSObjectProtocol for Source {}

    unsafe impl QLPreviewPanelDataSource for Source {
        #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
        fn count(&self, _panel: Option<&QLPreviewPanel>) -> isize {
            ITEMS.with(|i| i.borrow().len() as isize)
        }

        #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
        fn item(&self, _panel: Option<&QLPreviewPanel>, index: isize) -> Option<Retained<ProtocolObject<dyn QLPreviewItem>>> {
            item_at(index)
        }
    }
);

fn item_at(index: isize) -> Option<Retained<ProtocolObject<dyn QLPreviewItem>>> {
    let p = ITEMS.with(|i| i.borrow().get(index.max(0) as usize).cloned())?;
    let url = NSURL::fileURLWithPath(&ns(&p.to_string_lossy()));
    Some(ProtocolObject::from_retained(url))
}

fn source() -> Retained<Source> {
    SOURCE.with(|s| {
        s.borrow_mut()
            .get_or_insert_with(|| {
                let this = Source::alloc(mtm()).set_ivars(());
                unsafe { msg_send![super(this), init] }
            })
            .clone()
    })
}

fn panel() -> Retained<QLPreviewPanel> {
    unsafe { QLPreviewPanel::sharedPreviewPanel(mtm()) }.expect("Quick Look panel")
}

fn is_open() -> bool {
    let exists = unsafe { QLPreviewPanel::sharedPreviewPanelExists(mtm()) };
    exists && panel().isVisible()
}

/// Space bar: show the selected files, or close the panel if it is open.
pub fn toggle(paths: Vec<PathBuf>) {
    if is_open() {
        panel().orderOut(None);
        return;
    }
    if paths.is_empty() {
        return;
    }
    ITEMS.with(|i| *i.borrow_mut() = paths);
    let p = panel();
    attach(&p);
    p.makeKeyAndOrderFront(None);
}

/// Keeps the open panel in step with the selection (like Finder).
pub fn follow_selection(paths: Vec<PathBuf>) {
    if paths.is_empty() || !is_open() {
        return;
    }
    let same = ITEMS.with(|i| *i.borrow() == paths);
    if same {
        return;
    }
    ITEMS.with(|i| *i.borrow_mut() = paths);
    let p = panel();
    unsafe {
        p.reloadData();
        p.setCurrentPreviewItemIndex(0);
    }
}

fn attach(p: &QLPreviewPanel) {
    let s = source();
    unsafe {
        p.setDataSource(Some(ProtocolObject::from_ref(&*s)));
        p.reloadData();
    }
}

// The panel asks the responder chain who controls it; the file views answer with these.
pub fn accepts() -> bool {
    true
}

pub fn begin(p: &QLPreviewPanel) {
    attach(p);
}

pub fn end(p: &QLPreviewPanel) {
    unsafe { p.setDataSource(None) };
}
