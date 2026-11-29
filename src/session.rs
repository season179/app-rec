use crate::{
    capture::{self, Target},
    menu::{Controller, with_app},
};
use chrono::Local;
use dispatch2::DispatchQueue;
use std::{
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct Progress {
    generation: u64,
    pub(super) shots: u64,
}

pub(super) struct Session {
    folder: PathBuf,
    pub(super) progress: Arc<Mutex<Progress>>,
}

impl Session {
    pub(super) fn new(name: &str) -> io::Result<Self> {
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
        })
    }

    pub(super) fn start(&self, worker: &mut capture::Worker, target: Target) {
        let progress = self.progress.clone();
        let generation = progress.lock().unwrap().generation;
        let folder = self.folder.clone();
        worker.start(target, move |name, bytes| {
            let path = folder.join(name);
            let mut current = progress.lock().unwrap();
            if current.generation != generation {
                return false;
            }
            if let Err(error) = fs::write(&path, bytes) {
                eprintln!("Cannot save {}: {error}", path.display());
                return false;
            }
            current.shots += 1;
            drop(current);
            DispatchQueue::main().exec_async(|| with_app(Controller::refresh));
            true
        });
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) target: Option<Target>,
    pub(super) session: Option<Session>,
    pub(super) worker: capture::Worker,
}

impl State {
    pub(super) fn pause(&mut self) {
        if let Some(session) = &self.session {
            session.progress.lock().unwrap().generation += 1;
        }
        self.worker.pause();
    }

    pub(super) fn stop(&mut self) {
        self.pause();
        self.session = None;
    }
}
