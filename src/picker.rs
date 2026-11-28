use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::{Retained, autoreleasepool},
};
use objc2_app_kit::*;
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType};
use objc2_core_graphics::*;
use objc2_foundation::{MainThreadMarker, NSDate, NSDefaultRunLoopMode, NSPoint, NSRect};
use std::{
    cell::Cell,
    ops::ControlFlow,
    time::{Duration, Instant},
};

define_class!(
    #[unsafe(super(NSPanel, NSWindow, NSResponder))]
    #[name = "AppSnapperPickerPanel"]
    #[thread_kind = MainThreadOnly]
    struct PickerPanel;

    impl PickerPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { true }
    }
);

define_class!(
    #[unsafe(super(NSView, NSResponder))]
    #[name = "AppSnapperOutline"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<NSRect>>]
    struct Outline;

    impl Outline {
        #[unsafe(method(drawRect:))]
        fn draw(&self, dirty: NSRect) {
            NSColor::colorWithWhite_alpha(0.0, 0.02).setFill();
            NSRectFillUsingOperation(dirty, NSCompositingOperation::Copy);
            if let Some(rect) = self.ivars().get() {
                let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(CGRectInset(rect, 2.0, 2.0), 8.0, 8.0);
                let accent = NSColor::controlAccentColor();
                accent.colorWithAlphaComponent(0.10).setFill();
                path.fill();
                accent.setStroke();
                path.setLineWidth(4.0);
                path.stroke();
            }
        }
    }
);

#[derive(Clone, Copy, PartialEq)]
struct Window {
    id: u32,
    pid: i32,
    layer: i32,
    frame: NSRect,
}

fn visible_windows(top: f64) -> Vec<Window> {
    let options =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let Some(info) = CGWindowListCopyWindowInfo(options, 0) else {
        return Vec::new();
    };
    let windows = unsafe { info.cast_unchecked::<CFDictionary<CFString, CFType>>() };
    windows
        .iter()
        .filter_map(|entry| unsafe {
            let number = |key: &CFString| entry.get(key)?.downcast::<CFNumber>().ok();
            let pid = number(kCGWindowOwnerPID)?.as_i32()?;
            if pid as u32 == std::process::id() || number(kCGWindowAlpha)?.as_f64()? <= 0.0 {
                return None;
            }
            let bounds = entry
                .get(kCGWindowBounds)?
                .downcast::<CFDictionary>()
                .ok()?;
            let mut frame = NSRect::ZERO;
            if !CGRectMakeWithDictionaryRepresentation(Some(&bounds), &mut frame) {
                return None;
            }
            frame.origin.y = top - CGRectGetMaxY(frame);
            Some(Window {
                id: number(kCGWindowNumber)?.as_i64()?.try_into().ok()?,
                pid,
                layer: number(kCGWindowLayer)?.as_i32()?,
                frame,
            })
        })
        .collect()
}

fn hit(windows: &[Window], point: NSPoint) -> Option<Window> {
    windows
        .iter()
        .find(|w| CGRectContainsPoint(w.frame, point))
        .filter(|w| (0..=NSFloatingWindowLevel).contains(&(w.layer as isize)))
        .copied()
}

struct Overlay {
    panel: Retained<PickerPanel>,
    view: Retained<Outline>,
}

impl Overlay {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Self {
        let panel = PickerPanel::alloc(mtm).set_ivars(());
        let panel: Retained<PickerPanel> = unsafe {
            msg_send![super(panel), initWithContentRect: frame, styleMask: NSWindowStyleMask::Borderless, backing: NSBackingStoreType::Buffered, defer: false]
        };
        let view = Outline::alloc(mtm).set_ivars(Cell::new(None));
        let view: Retained<Outline> = unsafe {
            msg_send![super(view), initWithFrame: NSRect::new(NSPoint::ZERO, frame.size)]
        };
        panel.setLevel(NSScreenSaverWindowLevel);
        panel.setFrame_display(frame, false);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        panel.setOpaque(false);
        panel.setHasShadow(false);
        panel.setHidesOnDeactivate(false);
        panel.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(0.0, 0.02)));
        panel.setIgnoresMouseEvents(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setContentView(Some(&view));
        panel.orderFrontRegardless();
        Self { panel, view }
    }

    fn highlight(&self, window: Option<Window>) {
        self.view
            .ivars()
            .set(window.map(|w| self.panel.convertRectFromScreen(w.frame)));
        self.view.setNeedsDisplay(true);
        self.panel.displayIfNeeded();
    }
}

pub fn pick_window(mtm: MainThreadMarker) -> Option<(u32, i32)> {
    let app = NSApplication::sharedApplication(mtm);
    let screens = NSScreen::screens(mtm);
    let top = CGRectGetMaxY(screens.firstObject()?.frame());
    let overlays: Vec<_> = screens
        .iter()
        .map(|s| Overlay::new(mtm, s.frame()))
        .collect();
    app.activate();
    overlays.first()?.panel.makeKeyWindow();
    NSCursor::crosshairCursor().push();
    let mut windows = visible_windows(top);
    let mut refreshed = Instant::now();
    let mut previous = None;
    let mut pressed = None;
    let choice = loop {
        let step = autoreleasepool(|_| {
            if refreshed.elapsed() >= Duration::from_millis(150) {
                windows = visible_windows(top);
                refreshed = Instant::now();
            }
            let window = hit(&windows, NSEvent::mouseLocation());
            if previous != window {
                for overlay in &overlays {
                    overlay.highlight(window);
                }
                previous = window;
            }
            let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
                NSEventMask::Any,
                Some(&NSDate::dateWithTimeIntervalSinceNow(0.05)),
                unsafe { NSDefaultRunLoopMode },
                true,
            ) else {
                return ControlFlow::Continue(());
            };
            match event.r#type() {
                NSEventType::KeyDown if event.keyCode() == 53 => return ControlFlow::Break(None),
                NSEventType::LeftMouseDown | NSEventType::LeftMouseUp => {
                    let under_click = event
                        .window(mtm)
                        .and_then(|panel| {
                            hit(
                                &visible_windows(top),
                                panel.convertPointToScreen(event.locationInWindow()),
                            )
                        })
                        .map(|w| (w.id, w.pid));
                    if event.r#type() == NSEventType::LeftMouseDown {
                        pressed = under_click;
                    } else if under_click.is_some() && under_click == pressed {
                        return ControlFlow::Break(under_click);
                    }
                }
                NSEventType::AppKitDefined | NSEventType::SystemDefined => app.sendEvent(&event),
                _ => (),
            }
            ControlFlow::Continue(())
        });
        if let ControlFlow::Break(choice) = step {
            break choice;
        }
    };
    NSCursor::pop_class();
    for overlay in overlays {
        overlay.panel.orderOut(None);
    }
    app.deactivate();
    choice
}
