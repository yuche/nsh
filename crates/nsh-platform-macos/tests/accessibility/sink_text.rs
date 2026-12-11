//! An editor's keyboard sink (a point-wide input over the editor's text,
//! nsh#5292): with the editor's text model
//! (`AccessibilityValue::text_selection`), its text view answers
//! accessibility clients as the text box its parent is, with the editor's
//! text, selection and the selection's rect; without it, an input keeps
//! NSTextView's own answers.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::{
    AccessibilityRole, AccessibilityValue,
    element::{Root, input},
    geometry::{Bounds, Point, Size},
    prelude::*,
};
use nsh_platform_macos::{
    AppOptions, AppView,
    objc2::{
        MainThreadMarker, MainThreadOnly, Message, msg_send, rc::Retained, runtime::AnyObject,
    },
    objc2_app_kit::{
        NSAccessibility, NSApplication, NSBackingStoreType, NSTextView, NSView, NSWindow,
        NSWindowStyleMask,
    },
    objc2_foundation::{
        NSAttributedString, NSDate, NSNumber, NSPoint, NSRange, NSRect, NSRunLoop, NSSize,
        NSString, NSValue,
    },
};

const TEXT: &str = "Hello wörld";

/// A sink as the editors make one: a point wide, no caret, transparent
/// text, holding the text before the caret.
fn sink(id: &'static str) -> nsh_core::element::Input {
    input()
        .test_id(id)
        .absolute()
        .left(px(60.0))
        .top(px(30.0))
        .w(px(1.0))
        .h(px(16.0))
        .p_0()
        .text_color(AdaptiveColor::TRANSPARENT)
        .caret(false)
        .multiline(true)
        .default_value("Hel")
        .role(AccessibilityRole::Textbox)
}

#[component]
fn Screen() -> impl IntoElement {
    view()
        .flex_1()
        .p(px(20.0))
        .gap(px(10.0))
        .child(
            view()
                .test_id("editor-box")
                .w(px(300.0))
                .h(px(120.0))
                .child(sink("sink").accessibility_value(Some(AccessibilityValue {
                    text: Some(TEXT.into()),
                    // "lo w", from the third character.
                    text_selection: Some((3, 7)),
                    text_selection_rects: Arc::from([Bounds::new(
                        Point::new(px(-36.0), px(0.0)),
                        Size::new(px(40.0), px(16.0)),
                    )]),
                    ..Default::default()
                }))),
        )
        .child(
            view()
                .w(px(300.0))
                .h(px(60.0))
                .child(sink("plain").accessibility_value(Some(AccessibilityValue {
                    text: Some(TEXT.into()),
                    ..Default::default()
                }))),
        )
}

fn pump(ms: u64) {
    let deadline = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < deadline {
        NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
    }
}

fn find_view(root: &NSView, matches: &dyn Fn(&NSView) -> bool) -> Option<Retained<NSView>> {
    if matches(root) {
        return Some(root.retain());
    }
    root.subviews()
        .iter()
        .find_map(|child| find_view(&child, matches))
}

fn find_by_id(root: &NSView, id: &str) -> Option<Retained<NSView>> {
    find_view(root, &|view| {
        view.accessibilityIdentifier()
            .is_some_and(|ident| ident.to_string() == id)
    })
}

fn find_text_view(root: &NSView, id: &str) -> Retained<NSTextView> {
    let container = find_by_id(root, id).unwrap_or_else(|| panic!("missing input {id}"));
    find_view(&container, &|view| {
        view.downcast_ref::<NSTextView>().is_some()
    })
    .unwrap_or_else(|| panic!("missing NSTextView for {id}"))
    .downcast::<NSTextView>()
    .unwrap()
}

/// What an accessibility client reads of `view`.
struct Read {
    value: String,
    count: isize,
    selected: NSRange,
    selected_text: String,
    frame: NSRect,
    caret: NSRect,
    other: NSRect,
    string: String,
}

fn read(view: &NSTextView) -> Read {
    // SAFETY: NSAccessibility's getters, on the main thread.
    unsafe {
        let value: Option<Retained<NSString>> = msg_send![view, accessibilityValue];
        let selected_text: Option<Retained<NSString>> = msg_send![view, accessibilitySelectedText];
        let string: Option<Retained<NSString>> =
            msg_send![view, accessibilityStringForRange: NSRange::new(6, 5)];
        Read {
            value: value.map(|s| s.to_string()).unwrap_or_default(),
            count: msg_send![view, accessibilityNumberOfCharacters],
            selected: msg_send![view, accessibilitySelectedTextRange],
            selected_text: selected_text.map(|s| s.to_string()).unwrap_or_default(),
            frame: msg_send![view, accessibilityFrame],
            caret: msg_send![view, accessibilityFrameForRange: NSRange::new(3, 4)],
            other: msg_send![view, accessibilityFrameForRange: NSRange::new(0, 1)],
            string: string.map(|s| s.to_string()).unwrap_or_default(),
        }
    }
}

fn print(name: &str, r: &Read) {
    eprintln!(
        "sink_text {name}: AXValue={:?} AXNumberOfCharacters={} AXSelectedTextRange={:?} \
         AXSelectedText={:?} AXFrame={:?} AXBoundsForRange(3,4)={:?} AXBoundsForRange(0,1)={:?} \
         AXStringForRange(6,5)={:?}",
        r.value, r.count, r.selected, r.selected_text, r.frame, r.caret, r.other, r.string
    );
}

fn screen_frame(view: &NSView) -> NSRect {
    let window = view.window().expect("in a window");
    window.convertRectToScreen(view.convertRect_toView(view.bounds(), None))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.5
}

pub(super) fn run() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: ordinary AppKit window, kept alive until the test ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(100., 100.), NSSize::new(400., 300.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: Rust owns the window until the check is complete.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (400, 300),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    window.orderFrontRegardless();
    app.load(Root::of::<Screen>().into());
    let root = app.view();
    let deadline = Instant::now() + Duration::from_secs(5);
    while find_by_id(&root, "plain").is_none() {
        assert!(Instant::now() < deadline, "sinks mounted timed out");
        pump(10);
    }
    pump(60);

    // An input with no text model: NSTextView's own answers, the
    // keyboard's context a point wide (what every sink answered before).
    let plain = read(&find_text_view(&root, "plain"));
    print("plain", &plain);
    assert_eq!(plain.value, "Hel");
    assert!(plain.frame.size.width <= 1.5, "{:?}", plain.frame);

    // The sink with its editor's text model.
    let sink = read(&find_text_view(&root, "sink"));
    print("sink", &sink);
    assert_eq!(sink.value, TEXT);
    assert_eq!(sink.count, TEXT.encode_utf16().count() as isize);
    assert_eq!((sink.selected.location, sink.selected.length), (3, 4));
    assert_eq!(sink.selected_text, "lo w");
    assert_eq!(sink.string, "wörld");

    // Its frame is the text box's, its parent's.
    let parent = screen_frame(&find_by_id(&root, "editor-box").expect("editor box"));
    assert!(
        close(sink.frame.origin.x, parent.origin.x)
            && close(sink.frame.origin.y, parent.origin.y)
            && close(sink.frame.size.width, 300.0)
            && close(sink.frame.size.height, 120.0),
        "frame {:?}, text box {parent:?}",
        sink.frame
    );
    // The selection's rect, relative to the sink at (60, 30): 24 in and
    // 30 down the text box (AppKit's
    // screen coordinates go up).
    assert!(
        close(sink.caret.origin.x, parent.origin.x + 24.0)
            && close(sink.caret.origin.y, parent.origin.y + 120.0 - 30.0 - 16.0)
            && close(sink.caret.size.width, 40.0)
            && close(sink.caret.size.height, 16.0),
        "selection rect {:?}, text box {parent:?}",
        sink.caret
    );
    // What an out-of-process client reads (AXUIElementCopyAttributeValue
    // lands on the attribute methods): the same.
    let view = find_text_view(&root, "sink");
    // SAFETY: NSAccessibility's attribute getters, on the main thread.
    let (value, range, bounds) = unsafe {
        let value: Option<Retained<AnyObject>> =
            msg_send![&*view, accessibilityAttributeValue: &*NSString::from_str("AXValue")];
        let range: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXSelectedTextRange")
        ];
        let param = NSValue::valueWithRange(NSRange::new(3, 4));
        let bounds: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXBoundsForRange"),
            forParameter: &*param
        ];
        (value, range, bounds)
    };
    let value = value
        .and_then(|v| v.downcast::<NSString>().ok())
        .map(|s| s.to_string());
    // SAFETY: the values hold a range and a rect.
    let range = range.map(|r| unsafe { r.rangeValue() });
    let bounds = bounds.map(|b| unsafe { b.rectValue() });
    eprintln!(
        "sink_text legacy: AXValue={value:?} AXSelectedTextRange={range:?} AXBoundsForRange={bounds:?}"
    );
    assert_eq!(value.as_deref(), Some(TEXT));
    assert_eq!(range.map(|r| (r.location, r.length)), Some((3, 4)));
    assert_eq!(bounds, Some(sink.caret));
    // Ranged reads are in the editor's text too.
    // SAFETY: NSAccessibility's attribute getters, on the main thread.
    let (attributed, line_range) = unsafe {
        let param = NSValue::valueWithRange(NSRange::new(6, 5));
        let attributed: Option<Retained<NSAttributedString>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXAttributedStringForRange"),
            forParameter: &*param
        ];
        let line = NSNumber::new_isize(0);
        let range: Option<Retained<NSValue>> = msg_send![
            &*view,
            accessibilityAttributeValue: &*NSString::from_str("AXRangeForLine"),
            forParameter: &*line
        ];
        (attributed, range.map(|r| r.rangeValue()))
    };
    assert_eq!(
        attributed.map(|a| a.string().to_string()).as_deref(),
        Some("wörld")
    );
    assert_eq!(line_range.map(|r| (r.location, r.length)), Some((0, 11)));
    // Text the editor gives no rect for: none.
    assert_eq!(sink.other.size.width, 0.0, "{:?}", sink.other);
    eprintln!("sink_text ok");
    window.close();
}

/// The provider reads on a platform query, never when mounted or replaced.
static READS: std::sync::Mutex<Vec<std::ops::Range<usize>>> = std::sync::Mutex::new(Vec::new());

#[component]
fn DocumentScreen() -> impl IntoElement {
    let revision = signal(0_u8);
    let input = sink("lazy")
        .accessibility_value(Some(AccessibilityValue {
            text_selection: Some((1, 3)),
            ..Default::default()
        }))
        .accessibility_document(move || {
            let source = match revision.get() {
                0 => "a🦀尾",
                1 => "x🦁尾",
                _ => return None,
            };
            let units: Vec<_> = source.encode_utf16().collect();
            Some(nsh_core::AccessibilityDocument::new(
                units.len(),
                move |r| {
                    READS.lock().unwrap().push(r.clone());
                    units[r].to_vec()
                },
            ))
        });
    view()
        .flex_1()
        .child(view().w(px(300.)).h(px(80.)).child(input))
        .child(
            view()
                .test_id("next")
                .w(px(30.))
                .h(px(25.))
                .role(AccessibilityRole::Button)
                .on_press(move || revision.set(revision.get() + 1)),
        )
}

/// Exercise both NSAccessibility selectors and the parameterized attributes
/// used by external clients, without displaying the test window.
pub(super) fn document() {
    let mtm = MainThreadMarker::new().unwrap();
    let _application = NSApplication::sharedApplication(mtm);
    // SAFETY: a main-thread window retained for the duration of the test.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            NSRect::new(NSPoint::new(0., 0.), NSSize::new(400., 250.)),
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: Rust owns the window until the check is complete.
    unsafe { window.setReleasedWhenClosed(false) };
    let app = AppView::new(
        mtm,
        AppOptions {
            size: (400, 250),
            ..Default::default()
        },
    );
    window.setContentView(Some(&app.view()));
    app.load(Root::of::<DocumentScreen>().into());
    let root = app.view();
    let until = Instant::now() + Duration::from_secs(5);
    while find_by_id(&root, "next").is_none() {
        assert!(Instant::now() < until, "document input did not mount");
        pump(10);
    }
    let host = find_by_id(&root, "lazy").unwrap();
    let field = find_text_view(&root, "lazy");
    let next = find_by_id(&root, "next").unwrap();
    for expected in ["a🦀尾", "x🦁尾"] {
        // SAFETY: NSAccessibility getters and parameterized attributes on the main thread.
        unsafe {
            let count: isize = msg_send![&*field, accessibilityNumberOfCharacters];
            let host_count: isize = msg_send![&*host, accessibilityNumberOfCharacters];
            assert_eq!(host_count, count);
            let selected: NSRange = msg_send![&*field, accessibilitySelectedTextRange];
            assert_eq!((count, selected), (4, NSRange::new(1, 2)));
            assert!(
                READS.lock().unwrap().is_empty(),
                "mount or length queried the document"
            );
            for element in [&*host, &*field as &NSView] {
                let full: Retained<NSString> = msg_send![element, accessibilityValue];
                assert_eq!(full.to_string(), expected);
                let range: NSRange = NSRange::new(1, 1);
                let half: Retained<NSString> =
                    msg_send![element, accessibilityStringForRange: range];
                assert_eq!(half.length(), 1);
                assert_eq!(
                    half.characterAtIndex(0),
                    expected.encode_utf16().nth(1).unwrap()
                );
                let empty: Retained<NSString> =
                    msg_send![element, accessibilityStringForRange: NSRange::new(4, 0)];
                assert_eq!(empty.length(), 0);
            }
            let attribute = NSString::from_str("AXStringForRange");
            let parameter = NSValue::valueWithRange(NSRange::new(1, 2));
            let substring: Retained<NSString> = msg_send![&*field, accessibilityAttributeValue: &*attribute, forParameter: &*parameter];
            assert_eq!(
                substring.to_string(),
                expected.chars().nth(1).unwrap().to_string()
            );
            let selected: Retained<NSString> = msg_send![&*field, accessibilitySelectedText];
            assert_eq!(selected.to_string(), substring.to_string());
        }
        assert_eq!(
            std::mem::take(&mut *READS.lock().unwrap()),
            [0..4, 1..2, 0..4, 1..2, 1..3, 1..3]
        );
        assert!(next.accessibilityPerformPress());
        pump(200);
    }
    // SAFETY: clearing the provider restores the original NSTextView's text.
    let own: Retained<NSString> = unsafe { msg_send![&*field, accessibilityValue] };
    assert_eq!(own.to_string(), "Hel");
    assert!(READS.lock().unwrap().is_empty());
    assert!(!window.isVisible());
}
