mod capture;
mod picker;

use capture::Target;
use chrono::Local;
use dispatch2::DispatchQueue;
use objc2::{
    DefinedClass, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{MainThreadMarker, NSObject, NSString, ns_string};
use std::{
    cell::{OnceCell, RefCell},
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex,
        mpsc::{Sender, channel},
    },
    thread,
};

#[derive(Default)]
struct Progress {
    generation: u64,
    shots: u64,
}

struct Session {
    folder: PathBuf,
    progress: Arc<Mutex<Progress>>,
    cancel: Option<Sender<()>>,
}

impl Session {
    fn new(name: &str) -> io::Result<Self> {
        let mut parts = Path::new(name).components();
        if !matches!(parts.next(), Some(Component::Normal(_))) || parts.next().is_some() {
            return Err(io::Error::other("Invalid application name"));
        }
        let parent = std::env::home_dir()
            .ok_or_else(|| io::Error::other("Home folder not found"))?
            .join("Pictures")
            .join(name);
        fs::create_dir_all(&parent)?;
        let now = Local::now();
        let mut folder = parent.join(now.format("%Y-%m-%d %H-%M-%S").to_string());
        if let Err(error) = fs::create_dir(&folder) {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            folder = parent.join(now.format("%Y-%m-%d %H-%M-%S%.3f").to_string());
            fs::create_dir(&folder)?;
        }
        Ok(Self {
            folder,
            progress: Arc::default(),
            cancel: None,
        })
    }

    fn start(&mut self, target: Target) {
        if self.cancel.is_some() {
            return;
        }
        let (sender, receiver) = channel();
        self.cancel = Some(sender);
        let progress = self.progress.clone();
        let generation = progress.lock().unwrap().generation;
        let folder = self.folder.clone();
        thread::spawn(move || {
            capture::run(target, receiver, |name, bytes| {
                let path = folder.join(name);
                let mut current = progress.lock().unwrap();
                if current.generation != generation {
                    return;
                }
                if let Err(error) = fs::write(&path, bytes) {
                    eprintln!("Cannot save {}: {error}", path.display());
                    return;
                }
                current.shots += 1;
                drop(current);
                DispatchQueue::main().exec_async(|| with_app(Controller::refresh));
            })
        });
    }

    fn pause(&mut self) {
        self.cancel.take();
        self.progress.lock().unwrap().generation += 1;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.pause();
    }
}

#[derive(Default)]
struct State {
    target: Option<Target>,
    session: Option<Session>,
}

struct Menu {
    _item: Retained<NSStatusItem>,
    status: Retained<NSMenuItem>,
    status_separator: Retained<NSMenuItem>,
    start: Retained<NSMenuItem>,
    pause: Retained<NSMenuItem>,
    stop: Retained<NSMenuItem>,
}

#[derive(Default)]
struct Controls {
    menu: OnceCell<Menu>,
    state: RefCell<State>,
}

thread_local! {
    static APP: OnceCell<Retained<Controller>> = const { OnceCell::new() };
}

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "AppSnapperController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Controls]
    struct Controller;

    impl Controller {
        #[unsafe(method(pick:))]
        fn pick(&self, _: &AnyObject) {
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
            state.session.as_mut().unwrap().start(target);
            drop(state);
            self.refresh();
        }

        #[unsafe(method(pause:))]
        fn pause(&self, _: &AnyObject) {
            if let Some(session) = self.ivars().state.borrow_mut().session.as_mut() {
                session.pause();
            }
            self.refresh();
        }

        #[unsafe(method(stop:))]
        fn stop(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().session = None;
            self.refresh();
        }

        #[unsafe(method(quit:))]
        fn quit(&self, _: &AnyObject) {
            self.ivars().state.borrow_mut().session = None;
            NSApplication::sharedApplication(self.mtm()).terminate(None);
        }
    }
);

fn with_app(f: impl FnOnce(&Controller)) {
    APP.with(|app| f(app.get().unwrap()));
}

impl Controller {
    fn install(&self) {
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
        item.setMenu(Some(&menu));
        self.ivars()
            .menu
            .set(Menu {
                _item: item,
                status,
                status_separator,
                start,
                pause,
                stop,
            })
            .ok()
            .unwrap();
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
        state.session = None;
        state.target = Some(Target {
            window,
            pid,
            name: name.to_string(),
        });
        drop(state);
        self.refresh();
    }

    fn refresh(&self) {
        let state = self.ivars().state.borrow();
        let menu = self.ivars().menu.get().unwrap();
        let running = state.session.as_ref().is_some_and(|s| s.cancel.is_some());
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

fn main() {
    let mtm = MainThreadMarker::new().unwrap();
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let this = Controller::alloc(mtm).set_ivars(Controls::default());
    let controller: Retained<Controller> = unsafe { msg_send![super(this), init] };
    controller.install();
    APP.with(|app| app.set(controller).ok().unwrap());
    app.run();
}
