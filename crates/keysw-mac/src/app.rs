#![allow(non_upper_case_globals)] // Apple constant names in match patterns

//! The macOS side: a CGEventTap feeds key presses to the core [`Session`];
//! its actions are replayed as synthetic key events; a menu bar icon turns
//! the app on and off.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr;

use keysw_core::{key_char, Action, Key, Lang, Response, Session};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, sel, AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAlert, NSAlertFirstButtonReturn, NSApplication, NSApplicationActivationPolicy, NSImage,
    NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
};
use objc2_foundation::{NSData, NSObject, NSSize, NSString, NSUserDefaults, NSURL};

use crate::keymap::*;
use crate::sys::*;

const ICON_ON: &[u8] = include_bytes!("../assets/keysw.png");
const ICON_OFF: &[u8] = include_bytes!("../assets/keysw_off.png");
/// Marks events we post ourselves so the tap lets them through untouched.
const OUR_EVENT: i64 = 0x4B53_5701; // "KSW\1"
const AGENT_LABEL: &str = "com.github.bimmerfunk.keysw";

struct State {
    session: Session,
    enabled: bool,
    tap: CFMachPortRef,
    shift_down: bool,
    /// Shift is down and nothing else happened since.
    shift_clean: bool,
    foreign_layout: bool,
    status_item: Option<Retained<NSStatusItem>>,
    toggle_item: Option<Retained<NSMenuItem>>,
    login_item: Option<Retained<NSMenuItem>>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok()?.as_mut().map(f))
}

// ------------------------------------------------------------ menu target ---

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "KeySWMenuHandler"]
    struct Handler;

    impl Handler {
        #[unsafe(method(toggle:))]
        fn toggle(&self, _sender: Option<&AnyObject>) {
            toggle_enabled();
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _sender: Option<&AnyObject>) {
            set_login_item(!login_item_enabled());
            refresh_menu();
        }

        #[unsafe(method(openAccessibility:))]
        fn open_accessibility(&self, _sender: Option<&AnyObject>) {
            open_accessibility_settings();
        }
    }
);

impl Handler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

// ------------------------------------------------------------------- run ---

pub fn run() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            session: Session::default(),
            enabled: true,
            tap: ptr::null(),
            shift_down: false,
            shift_clean: false,
            foreign_layout: false,
            status_item: None,
            toggle_item: None,
            login_item: None,
        })
    });
    with_state(sync_layout);

    let handler = Handler::new(mtm);
    build_status_item(mtm, &handler);

    first_run(mtm);

    // The tap only works once the person allowed Accessibility access;
    // keep trying every 2 s until then.
    if !try_start_tap() {
        sys_accessibility_prompt();
        unsafe {
            let timer = CFRunLoopTimerCreate(
                ptr::null(),
                CFAbsoluteTimeGetCurrent() + 2.0,
                2.0,
                0,
                0,
                retry_tap,
                ptr::null_mut(),
            );
            CFRunLoopAddTimer(CFRunLoopGetMain(), timer, kCFRunLoopCommonModes);
        }
    }

    app.run();
    drop(handler);
}

fn sys_accessibility_prompt() {
    accessibility_trusted(true);
}

unsafe extern "C" fn retry_tap(timer: CFRunLoopTimerRef, _info: *mut c_void) {
    if try_start_tap() {
        CFRunLoopTimerInvalidate(timer);
    }
}

fn try_start_tap() -> bool {
    if with_state(|st| !st.tap.is_null()).unwrap_or(false) {
        return true;
    }
    if !accessibility_trusted(false) {
        return false;
    }
    let mask: u64 = (1 << kCGEventKeyDown)
        | (1 << kCGEventKeyUp)
        | (1 << kCGEventFlagsChanged)
        | (1 << kCGEventLeftMouseDown)
        | (1 << kCGEventRightMouseDown)
        | (1 << kCGEventOtherMouseDown);
    unsafe {
        let tap = CGEventTapCreate(
            kCGSessionEventTap,
            kCGHeadInsertEventTap,
            kCGEventTapOptionDefault,
            mask,
            tap_callback,
            ptr::null_mut(),
        );
        if tap.is_null() {
            return false;
        }
        let source = CFMachPortCreateRunLoopSource(ptr::null(), tap, 0);
        CFRunLoopAddSource(CFRunLoopGetMain(), source, kCFRunLoopCommonModes);
        CGEventTapEnable(tap, true);
        with_state(|st| st.tap = tap);
    }
    true
}

// ------------------------------------------------------------------- tap ---

unsafe extern "C" fn tap_callback(
    _proxy: CGEventTapProxy,
    etype: CGEventType,
    event: CGEventRef,
    _user: *mut c_void,
) -> CGEventRef {
    if etype == kCGEventTapDisabledByTimeout || etype == kCGEventTapDisabledByUserInput {
        // macOS switches slow taps off; switch ourselves back on.
        with_state(|st| {
            if !st.tap.is_null() {
                CGEventTapEnable(st.tap, true);
            }
        });
        return event;
    }
    if CGEventGetIntegerValueField(event, kCGEventSourceUserData) == OUR_EVENT {
        return event;
    }
    let actions = with_state(|st| on_event(st, etype, event));
    match actions {
        Some(r) => {
            let swallow = r.swallow;
            perform(r.actions);
            if swallow {
                ptr::null_mut()
            } else {
                event
            }
        }
        None => event,
    }
}

fn on_event(st: &mut State, etype: CGEventType, event: CGEventRef) -> Response {
    unsafe {
        match etype {
            kCGEventLeftMouseDown | kCGEventRightMouseDown | kCGEventOtherMouseDown => {
                st.session.on_reset();
                st.shift_clean = false;
                Response::default()
            }
            kCGEventFlagsChanged => {
                let code = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode) as u16;
                let flags = CGEventGetFlags(event);
                if code == KC_SHIFT || code == KC_RIGHT_SHIFT {
                    let down = flags & kCGEventFlagMaskShift != 0;
                    if down && !st.shift_down {
                        st.shift_clean = true;
                    } else if !down
                        && st.shift_down
                        && std::mem::take(&mut st.shift_clean)
                        && st.enabled
                    {
                        st.shift_down = down;
                        let ms = CGEventGetTimestamp(event) / 1_000_000;
                        return st.session.on_shift_tap(ms);
                    }
                    st.shift_down = down;
                } else {
                    st.shift_clean = false;
                }
                Response::default()
            }
            kCGEventKeyDown => {
                st.shift_clean = false;
                if !st.enabled {
                    return Response::default();
                }
                let flags = CGEventGetFlags(event);
                if flags
                    & (kCGEventFlagMaskCommand
                        | kCGEventFlagMaskControl
                        | kCGEventFlagMaskAlternate)
                    != 0
                {
                    st.session.on_reset();
                    return Response::default();
                }
                sync_layout(st);
                if st.foreign_layout {
                    st.session.on_reset();
                    return Response::default();
                }
                let code = CGEventGetIntegerValueField(event, kCGKeyboardEventKeycode) as u16;
                match code {
                    KC_SPACE => st.session.on_boundary(' '),
                    KC_RETURN | KC_KEYPAD_ENTER => st.session.on_boundary('\n'),
                    KC_TAB => st.session.on_boundary('\t'),
                    KC_DELETE => st.session.on_backspace(),
                    _ => match keycode_to_base(code) {
                        Some(base) => {
                            let mut shift = flags & kCGEventFlagMaskShift != 0;
                            let caps = flags & kCGEventFlagMaskAlphaShift != 0;
                            let lang = st.session.engine.current_layout();
                            let letter = key_char(Key::new(base, false), lang)
                                .is_some_and(char::is_alphabetic);
                            if caps && letter {
                                shift = !shift;
                            }
                            st.session.on_char(Key::new(base, shift))
                        }
                        None => {
                            // Arrows, forward delete, F-keys, Escape …
                            st.session.on_reset();
                            Response::default()
                        }
                    },
                }
            }
            _ => Response::default(),
        }
    }
}

// ---------------------------------------------------------------- layout ---

fn current_lang() -> Option<Lang> {
    unsafe {
        let src = TISCopyCurrentKeyboardInputSource();
        if src.is_null() {
            return None;
        }
        let lang = source_language(src).as_deref().and_then(lang_from_code);
        CFRelease(src);
        lang
    }
}

fn sync_layout(st: &mut State) {
    match current_lang() {
        Some(l) => {
            st.foreign_layout = false;
            if l != st.session.engine.current_layout() {
                st.session.layout_changed(l);
            }
        }
        None => st.foreign_layout = true,
    }
}

fn select_layout(lang: Lang) {
    unsafe {
        let list = TISCreateInputSourceList(ptr::null(), 0);
        if list.is_null() {
            return;
        }
        for i in 0..CFArrayGetCount(list) {
            let src = CFArrayGetValueAtIndex(list, i);
            let category = TISGetInputSourceProperty(src, kTISPropertyInputSourceCategory);
            if category.is_null() || CFEqual(category, kTISCategoryKeyboardInputSource) == 0 {
                continue;
            }
            let selectable = TISGetInputSourceProperty(src, kTISPropertyInputSourceIsSelectCapable);
            if selectable.is_null() || CFEqual(selectable, kCFBooleanTrue) == 0 {
                continue;
            }
            if source_language(src).as_deref().and_then(lang_from_code) == Some(lang) {
                TISSelectInputSource(src);
                break;
            }
        }
        CFRelease(list);
    }
}

// ----------------------------------------------------------------- input ---

fn post_key(keycode: u16, unicode: Option<&[u16]>) {
    unsafe {
        for down in [true, false] {
            let ev = CGEventCreateKeyboardEvent(ptr::null(), keycode, down);
            if ev.is_null() {
                continue;
            }
            if let Some(text) = unicode {
                CGEventKeyboardSetUnicodeString(ev, text.len(), text.as_ptr());
            }
            CGEventSetFlags(ev, 0);
            CGEventSetIntegerValueField(ev, kCGEventSourceUserData, OUR_EVENT);
            CGEventPost(kCGHIDEventTap, ev);
            CFRelease(ev as CFTypeRef);
        }
    }
}

fn perform(actions: Vec<Action>) {
    for a in actions {
        match a {
            Action::Erase(n) => (0..n).for_each(|_| post_key(KC_DELETE, None)),
            Action::Type(t) => match t.as_str() {
                " " => post_key(KC_SPACE, None),
                "\n" => post_key(KC_RETURN, None),
                "\t" => post_key(KC_TAB, None),
                _ => {
                    let mut buf = [0u16; 2];
                    for c in t.chars() {
                        post_key(0, Some(c.encode_utf16(&mut buf)));
                    }
                }
            },
            Action::SwitchLayout(lang) => select_layout(lang),
        }
    }
}

// ------------------------------------------------------------------ menu ---

fn icon(_mtm: MainThreadMarker, on: bool) -> Option<Retained<NSImage>> {
    let data = NSData::with_bytes(if on { ICON_ON } else { ICON_OFF });
    let img = NSImage::initWithData(NSImage::alloc(), &data)?;
    img.setSize(NSSize::new(18.0, 18.0));
    Some(img)
}

fn menu_item(
    mtm: MainThreadMarker,
    title: &str,
    action: Option<objc2::runtime::Sel>,
    target: Option<&Handler>,
) -> Retained<NSMenuItem> {
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            action,
            &NSString::from_str(""),
        )
    };
    if let Some(t) = target {
        unsafe { item.setTarget(Some(t)) };
    }
    item
}

fn build_status_item(mtm: MainThreadMarker, handler: &Handler) {
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
        button.setImage(icon(mtm, true).as_deref());
        button.setToolTip(Some(&NSString::from_str("KeySW")));
    }

    let menu = NSMenu::new(mtm);
    let toggle = menu_item(mtm, "Автоперемикання", Some(sel!(toggle:)), Some(handler));
    toggle.setState(1);
    menu.addItem(&toggle);
    let hint = menu_item(mtm, "Скасувати заміну: двічі Shift", None, None);
    hint.setEnabled(false);
    menu.addItem(&hint);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let login = menu_item(
        mtm,
        "Запускати під час входу",
        Some(sel!(toggleLogin:)),
        Some(handler),
    );
    login.setState(login_item_enabled() as isize);
    menu.addItem(&login);
    menu.addItem(&menu_item(
        mtm,
        "Дозвіл «Універсальний доступ»…",
        Some(sel!(openAccessibility:)),
        Some(handler),
    ));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    // terminate: goes to NSApp through the responder chain.
    menu.addItem(&menu_item(
        mtm,
        "Вийти з KeySW",
        Some(sel!(terminate:)),
        None,
    ));
    menu.setAutoenablesItems(false);
    item.setMenu(Some(&menu));

    with_state(|st| {
        st.status_item = Some(item);
        st.toggle_item = Some(toggle);
        st.login_item = Some(login);
    });
}

fn refresh_menu() {
    let mtm = MainThreadMarker::new().expect("main thread");
    let login = login_item_enabled();
    with_state(|st| {
        if let Some(t) = &st.toggle_item {
            t.setState(st.enabled as isize);
        }
        if let Some(l) = &st.login_item {
            l.setState(login as isize);
        }
        if let Some(button) = st.status_item.as_ref().and_then(|i| i.button(mtm)) {
            button.setImage(icon(mtm, st.enabled).as_deref());
        }
    });
}

fn toggle_enabled() {
    with_state(|st| {
        st.enabled = !st.enabled;
        st.session.on_reset();
    });
    refresh_menu();
}

fn open_accessibility_settings() {
    let url = "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

// ------------------------------------------------------------- autostart ---

/// A LaunchAgent that opens the app at login (works without an Apple
/// Developer signature, unlike the newer login-item API).
fn agent_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Library/LaunchAgents")
        .join(format!("{AGENT_LABEL}.plist"))
}

/// The .app bundle we run from (…/KeySW.app), if any.
fn bundle_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(PathBuf::from)
}

fn login_item_enabled() -> bool {
    agent_path().exists()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn set_login_item(on: bool) {
    let path = agent_path();
    if !on {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let Some(app) = bundle_path() else { return };
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>/usr/bin/open</string>
        <string>-a</string>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#,
        xml_escape(&app.to_string_lossy())
    );
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, plist);
}

fn first_run(mtm: MainThreadMarker) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("askedAutostart");
    if defaults.boolForKey(&key) {
        return;
    }
    defaults.setBool_forKey(true, &key);

    NSApplication::sharedApplication(mtm).activate();
    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str("Ласкаво просимо до KeySW"));
    alert.setInformativeText(&NSString::from_str(
        "Щоб KeySW міг виправляти набір, дозвольте йому доступ: \
         Системні параметри › Конфіденційність і безпека › Універсальний доступ › увімкніть KeySW.\n\n\
         Запускати KeySW автоматично під час входу в систему?",
    ));
    alert.addButtonWithTitle(&NSString::from_str("Так, запускати"));
    alert.addButtonWithTitle(&NSString::from_str("Ні"));
    if alert.runModal() == NSAlertFirstButtonReturn {
        set_login_item(true);
        refresh_menu();
    }
}
