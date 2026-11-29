use crate::{
    capture::Target,
    picker,
    session::{Session, State},
};
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadOnly, define_class,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSPoint, NSPointInRect, NSRect, NSString, ns_string};
use std::cell::{OnceCell, RefCell};

struct Menu {
    _item: Retained<NSStatusItem>,
    popup: Retained<NSMenu>,
    status: Retained<NSMenuItem>,
    status_separator: Retained<NSMenuItem>,
    start: Retained<NSMenuItem>,
    pause: Retained<NSMenuItem>,
    stop: Retained<NSMenuItem>,
}

#[derive(Default)]
pub(super) struct MenuState {
    menu: OnceCell<Menu>,
    state: RefCell<State>,
}

thread_local! {
    pub(super) static APP: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

const MENU_TOP_INSET: f64 = 5.0;

fn popup_anchor(
    icon: NSRect,
    press: Option<(NSPoint, NSPoint)>,
    screen: NSRect,
    visible: NSRect,
    safe_top: f64,
) -> NSPoint {
    let origin = match press {
        Some((shown, hosted)) => NSPoint::new(
            icon.origin.x + (shown.x - hosted.x),
            icon.origin.y + (shown.y - hosted.y),
        ),
        None => icon.origin,
    };
    let screen_top = screen.max().y;
    let reserved_top = visible.max().y.min(screen_top - safe_top);
    let bar_bottom = if reserved_top < screen_top {
        reserved_top
    } else {
        origin.y
    };
    NSPoint::new(origin.x, bar_bottom - MENU_TOP_INSET)
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "AppSnapperController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = MenuState]
    pub(super) struct Controller;

    impl Controller {
        #[unsafe(method(openMenu:))]
        fn open_menu(&self, button: &NSStatusBarButton) {
            let Some(window) = button.window() else { return };
            let icon = window.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
            let press = NSApplication::sharedApplication(self.mtm()).currentEvent()
                .filter(|event| event.r#type() == NSEventType::LeftMouseDown)
                .map(|event| (NSEvent::mouseLocation(), window.convertPointToScreen(event.locationInWindow())));
            let location = press.map_or(icon.origin, |(shown, _)| shown);
            let screens = NSScreen::screens(self.mtm());
            let Some(screen) = screens.iter().find(|s| NSPointInRect(location, s.frame())).or_else(|| window.screen()) else { return };
            let anchor = popup_anchor(icon, press, screen.frame(), screen.visibleFrame(), screen.safeAreaInsets().top);
            let menu = &self.ivars().menu.get().unwrap().popup;
            button.highlight(true);
            menu.popUpMenuPositioningItem_atLocation_inView(None, anchor, None);
            button.highlight(false);
        }

        #[unsafe(method(pick:))]
        fn open_picker(&self, _: &AnyObject) {
            DispatchQueue::main().exec_async(|| with_app(Controller::pick_window));
        }

        #[unsafe(method(start:))]
        fn start(&self, _: &AnyObject) {
            let mut state = self.ivars().state.borrow_mut();
            let Some(target) = state.target.clone() else { return };
            if state.session.is_none() {
                match Session::new(&target.name) {
                    Ok(session) => state.session = Some(session),
                    Err(error) => {
                        eprintln!("Cannot create the session: {error}");
                        return;
                    }
                }
            }
            let State { session, worker, .. } = &mut *state;
            session.as_ref().unwrap().start(worker, target);
            drop(state);
            self.refresh();
        }

        #[unsafe(method(pause:))]
        fn pause(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().pause();
            self.refresh();
        }

        #[unsafe(method(stop:))]
        fn stop(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().stop();
            self.refresh();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().stop();
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }
);

pub(super) fn with_app(f: impl FnOnce(&Controller)) {
    APP.with(|app| f(app.get().unwrap()));
}

impl Controller {
    pub(super) fn install(&self) {
        let mtm = self.mtm();
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        let button = item.button(mtm).unwrap();
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            ns_string!("camera.viewfinder"),
            Some(ns_string!("App Snapper")),
        )
        .unwrap();
        image.setTemplate(true);
        button.setImage(Some(&image));
        button.setToolTip(Some(ns_string!("App Snapper")));

        let menu = NSMenu::new(mtm);
        menu.setAutoenablesItems(false);
        let add = |title: &str, action: Option<Sel>| unsafe {
            let item = menu.addItemWithTitle_action_keyEquivalent(
                &NSString::from_str(title),
                action,
                ns_string!(""),
            );
            if action.is_some() {
                item.setTarget(Some(self));
            }
            item
        };
        let status = add("No window selected", None);
        status.setEnabled(false);
        let status_separator = NSMenuItem::separatorItem(mtm);
        menu.addItem(&status_separator);
        add("Pick window…", Some(sel!(pick:)));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        let start = add("Start", Some(sel!(start:)));
        let pause = add("Pause", Some(sel!(pause:)));
        let stop = add("Stop", Some(sel!(stop:)));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Quit", Some(sel!(quit:)));
        self.ivars()
            .menu
            .set(Menu {
                _item: item,
                popup: menu,
                status,
                status_separator,
                start,
                pause,
                stop,
            })
            .ok()
            .unwrap();
        unsafe {
            button.setTarget(Some(self));
            button.setAction(Some(sel!(openMenu:)));
        }
        button.sendActionOn(NSEventMask::LeftMouseDown);
        self.refresh();
    }

    fn pick_window(&self) {
        let Some((window, pid)) = picker::pick_window(self.mtm()) else {
            return;
        };
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else {
            return;
        };
        let Some(name) = app
            .bundleURL()
            .and_then(|url| url.URLByDeletingPathExtension())
            .and_then(|url| url.lastPathComponent())
            .or_else(|| app.localizedName())
        else {
            return;
        };
        let mut state = self.ivars().state.borrow_mut();
        state.stop();
        state.target = Some(Target {
            window,
            pid,
            name: name.to_string(),
        });
        drop(state);
        self.refresh();
    }

    pub(super) fn refresh(&self) {
        let state = self.ivars().state.borrow();
        let menu = self.ivars().menu.get().unwrap();
        let running = state.worker.is_running();
        let title = match (&state.target, &state.session) {
            (Some(t), Some(s)) => Some(format!(
                "{} {} · {} shots",
                if running { "Capturing" } else { "Paused" },
                t.name,
                s.progress.lock().unwrap().shots
            )),
            (Some(_), None) => None,
            _ => Some("No window selected".into()),
        };
        menu.status.setHidden(title.is_none());
        menu.status_separator.setHidden(title.is_none());
        if let Some(title) = title {
            menu.status.setTitle(&NSString::from_str(&title));
        }
        menu.start.setEnabled(state.target.is_some() && !running);
        menu.pause.setEnabled(running);
        menu.stop.setEnabled(state.session.is_some());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSSize;
    use proptest::prelude::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> NSRect {
        NSRect::new(
            NSPoint::new(x.into(), y.into()),
            NSSize::new(w.into(), h.into()),
        )
    }

    fn contains(frame: NSRect, point: NSPoint) -> bool {
        point.x >= frame.min().x
            && point.x < frame.max().x
            && point.y >= frame.min().y
            && point.y < frame.max().y
    }

    proptest! {
        #[test]
        fn popup_anchor_stays_under_the_icon_on_its_own_display(
            primary in (1024..2400, 700..1600),
            external in (1024_i32..5000, 700_i32..2600),
            offset in -500..500,
            notch in any::<bool>(),
            bar_height in 24_i32..41,
            visible_bar in any::<bool>(),
            icon_left in any::<u16>(),
            icon_bottom_padding in 0..12,
            relayout_dx in prop_oneof![-240..0, 1..241],
            relayout_dy in -40..41,
            hit_x in 0..22,
            hit_y in 0..12,
        ) {
            let (pw, ph) = primary;
            let (ew, eh) = external;
            let built_in = rect(0, 0, pw, ph);
            let safe_top = if notch { bar_height + 12 } else { 0 };
            for (ex, ey) in [(offset, ph), (offset, -eh), (-ew, offset), (pw, offset)] {
                let other = rect(ex, ey, ew, eh);
                for (x, y, w, h, safe, own, neighbor) in [
                    (0, 0, pw, ph, safe_top, built_in, other),
                    (ex, ey, ew, eh, 0, other, built_in),
                ] {
                    let bar = bar_height.max(safe);
                    let visible = rect(x, y + 30, w, h - 30 - if visible_bar { bar } else { 0 });
                    let bottom = y + h - bar;
                    let padding = if visible_bar || safe != 0 { icon_bottom_padding } else { 0 };
                    let icon = rect(x + i32::from(icon_left) % (w - 22 + 1), bottom + padding, 22, 12);
                    let press = NSPoint::new(icon.min().x + f64::from(hit_x), icon.min().y + f64::from(hit_y));
                    let mut hosted_icon = icon;
                    hosted_icon.origin.x += f64::from(relayout_dx);
                    hosted_icon.origin.y += f64::from(relayout_dy);
                    let hosted_press = NSPoint::new(hosted_icon.min().x + f64::from(hit_x), hosted_icon.min().y + f64::from(hit_y));
                    let anchor = popup_anchor(hosted_icon, Some((press, hosted_press)), own, visible, safe.into());
                    prop_assert_eq!(anchor.x, icon.min().x);
                    prop_assert!((anchor.y - (f64::from(bottom) - MENU_TOP_INSET)).abs() <= 1.0);
                    prop_assert!(contains(own, anchor));
                    prop_assert!(!contains(neighbor, anchor));
                }
            }
        }
    }
}
