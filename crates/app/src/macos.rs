//! macOS integration: receive "open document" Apple Events (Finder double
//! click, Open With, drop on the Dock icon) and forward them to the event loop.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{ClassType, define_class, msg_send, sel};
use objc2_foundation::{NSInteger, NSNotification, NSNotificationCenter, NSString, NSURL};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

pub enum MacEvent {
    /// Finder / Dock / `open` asked us to open a document.
    Open(PathBuf),
    /// Launched without documents (kAEOpenApplication).
    LaunchedEmpty,
    /// "Check for Updates…" in the app's menu.
    CheckForUpdates,
}

type Sink = Box<dyn Fn(MacEvent) + Send + 'static>;
static SINK: OnceLock<Mutex<Option<Sink>>> = OnceLock::new();

const K_CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const K_AE_OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
const K_AE_OPEN_APPLICATION: u32 = u32::from_be_bytes(*b"oapp");
const KEY_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "StepperOpenDocumentHandler"]
    struct Handler;

    impl Handler {
        #[unsafe(method(willFinishLaunching:))]
        fn will_finish_launching(&self, _n: &NSNotification) {
            // Installed here so it takes precedence over AppKit's default handler,
            // and before the launch-time open event is dispatched.
            unsafe {
                let mgr: *mut AnyObject = msg_send![objc2::class!(NSAppleEventManager), sharedAppleEventManager];
                let _: () = msg_send![
                    mgr,
                    setEventHandler: self,
                    andSelector: sel!(handleOpenDocuments:withReplyEvent:),
                    forEventClass: K_CORE_EVENT_CLASS,
                    andEventID: K_AE_OPEN_DOCUMENTS
                ];
                let _: () = msg_send![
                    mgr,
                    setEventHandler: self,
                    andSelector: sel!(handleOpenApplication:withReplyEvent:),
                    forEventClass: K_CORE_EVENT_CLASS,
                    andEventID: K_AE_OPEN_APPLICATION
                ];
            }
        }

        #[unsafe(method(handleOpenApplication:withReplyEvent:))]
        fn handle_open_application(&self, _event: &AnyObject, _reply: &AnyObject) {
            emit(MacEvent::LaunchedEmpty);
        }

        #[unsafe(method(checkForUpdates:))]
        fn check_for_updates(&self, _sender: Option<&AnyObject>) {
            emit(MacEvent::CheckForUpdates);
        }

        #[unsafe(method(handleOpenDocuments:withReplyEvent:))]
        fn handle_open_documents(&self, event: &AnyObject, _reply: &AnyObject) {
            for p in unsafe { document_paths(event) } {
                emit(MacEvent::Open(p));
            }
        }
    }
);

fn emit(e: MacEvent) {
    if let Some(sink) = SINK.get().and_then(|m| m.lock().ok()) {
        if let Some(f) = sink.as_ref() {
            f(e);
        }
    }
}

unsafe fn document_paths(event: &AnyObject) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let list: *mut AnyObject = msg_send![event, paramDescriptorForKeyword: KEY_DIRECT_OBJECT];
        if list.is_null() {
            return out;
        }
        let n: NSInteger = msg_send![list, numberOfItems];
        // A single document may arrive as a plain descriptor, not a list.
        let items: Vec<*mut AnyObject> = if n == 0 {
            vec![list]
        } else {
            (1..=n)
                .map(|i| msg_send![list, descriptorAtIndex: i])
                .collect()
        };
        for d in items {
            if d.is_null() {
                continue;
            }
            let url: Option<Retained<NSURL>> = msg_send![d, fileURLValue];
            if let Some(path) = url.and_then(|u| u.path()) {
                out.push(PathBuf::from(path.to_string()));
            }
        }
    }
    out
}

/// Must be called after the winit event loop exists and before it runs.
pub fn install_open_handler(sink: impl Fn(MacEvent) + Send + 'static) {
    *SINK.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(Box::new(sink));
    unsafe {
        let handler: Retained<Handler> = msg_send![Handler::class(), new];
        let center = NSNotificationCenter::defaultCenter();
        let name = NSString::from_str("NSApplicationWillFinishLaunchingNotification");
        center.addObserver_selector_name_object(
            &handler,
            sel!(willFinishLaunching:),
            Some(&name),
            None,
        );
        // Lives for the whole process.
        std::mem::forget(handler);
    }
}

/// Add "Check for Updates…" below "About" in the app's menu, which winit
/// makes at launch. On the main thread, after `install_open_handler`.
pub fn add_update_item() {
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        let bar: *mut AnyObject = msg_send![app, mainMenu];
        if bar.is_null() {
            return;
        }
        let count: NSInteger = msg_send![bar, numberOfItems];
        if count < 1 {
            return;
        }
        let first: *mut AnyObject = msg_send![bar, itemAtIndex: 0 as NSInteger];
        let menu: *mut AnyObject = msg_send![first, submenu];
        if menu.is_null() {
            return;
        }
        let title = NSString::from_str("Check for Updates…");
        let none = NSString::from_str("");
        let item: *mut AnyObject = msg_send![
            menu,
            insertItemWithTitle: &*title,
            action: Some(sel!(checkForUpdates:)),
            keyEquivalent: &*none,
            atIndex: 1 as NSInteger
        ];
        let handler: Retained<Handler> = msg_send![Handler::class(), new];
        let _: () = msg_send![item, setTarget: &*handler];
        // Menu items do not keep their target alive.
        std::mem::forget(handler);
    }
}
