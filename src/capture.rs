mod geometry;
mod pixels;
mod screenshot;

use chrono::Local;
use geometry::{window_geometry, window_ids};
use objc2::rc::autoreleasepool;
use screenshot::Setup;
use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const PERIOD: Duration = Duration::from_millis(800);
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(2);
type Reply<T> = Result<T, String>;

#[derive(Clone)]
pub struct Target {
    pub window: u32,
    pub pid: i32,
    pub name: String,
}

struct Completion<T> {
    reply: SyncSender<Reply<T>>,
    deadline: Instant,
}

impl<T> Completion<T> {
    fn send(&self, result: impl FnOnce() -> Reply<T>) {
        if Instant::now() >= self.deadline {
            return;
        }
        let result = result();
        if Instant::now() < self.deadline {
            let _ = self.reply.try_send(result);
        }
    }
}

#[derive(Default)]
pub struct Worker {
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Worker {
    pub fn is_running(&self) -> bool {
        self.stop.is_some()
    }

    pub fn start(&mut self, target: Target, save: impl Fn(String, &[u8]) -> bool + Send + 'static) {
        if self.is_running() {
            return;
        }
        let previous = self.thread.take();
        let (stop, cancelled) = mpsc::channel();
        self.stop = Some(stop);
        self.thread = Some(thread::spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            if matches!(cancelled.try_recv(), Err(TryRecvError::Empty)) {
                run(target, cancelled, save);
            }
        }));
    }

    pub fn pause(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.pause();
    }
}

fn request_and_wait<T>(
    cancelled: &Receiver<()>,
    timeout_error: &str,
    submit: impl FnOnce(Completion<T>) -> Reply<()>,
) -> Option<Reply<T>> {
    if !matches!(cancelled.try_recv(), Err(TryRecvError::Empty)) {
        return None;
    }
    let (reply, receive) = mpsc::sync_channel(1);
    let deadline = Instant::now() + CALLBACK_TIMEOUT;
    let result = submit(Completion { reply, deadline }).and_then(|()| {
        match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) if Instant::now() < deadline => result,
            Err(RecvTimeoutError::Disconnected) => {
                Err("ScreenCaptureKit discarded the callback".into())
            }
            _ => Err(timeout_error.into()),
        }
    });
    matches!(cancelled.try_recv(), Err(TryRecvError::Empty)).then_some(result)
}

fn run(target: Target, cancelled: Receiver<()>, save: impl Fn(String, &[u8]) -> bool) {
    let mut tick = Instant::now();
    let mut last_error = None;
    let mut last_hash = None;
    let mut cache: Option<Setup> = None;
    let ids = window_ids(target.window);
    while matches!(cancelled.try_recv(), Err(TryRecvError::Empty)) {
        let name = Local::now().format("%H-%M-%S%.3f.webp").to_string();
        let shot = autoreleasepool(|_| {
            let geometry = ids.as_deref().and_then(|ids| window_geometry(&target, ids));
            if cache
                .as_ref()
                .is_none_or(|setup| !setup.matches_window(geometry))
            {
                cache = None;
                let prepared = request_and_wait(
                    &cancelled,
                    "ScreenCaptureKit window listing timed out",
                    |reply| {
                        Setup::prepare(&target, reply);
                        Ok(())
                    },
                )?;
                match prepared {
                    Ok(setup) => cache = Some(setup),
                    Err(error) => return Some(Err(error)),
                }
            }
            let setup = cache.as_ref()?;
            let sample = request_and_wait(
                &cancelled,
                "ScreenCaptureKit screenshot timed out",
                |reply| setup.capture(reply),
            )?;
            Some(sample.and_then(|sample| sample.encode_if_changed(setup.output_size, last_hash)))
        });
        match shot {
            Some(Ok(encoded)) => {
                last_error = None;
                if let Some((hash, bytes)) = encoded {
                    last_hash = save(name, bytes.bytes()).then_some(hash);
                }
            }
            Some(Err(message)) => {
                cache = None;
                last_hash = None;
                if last_error.as_ref() != Some(&message) {
                    eprintln!("{message}");
                    last_error = Some(message);
                }
            }
            None => break,
        }
        tick += PERIOD;
        while tick <= Instant::now() {
            tick += PERIOD;
        }
        if !matches!(
            cancelled.recv_timeout(tick.saturating_duration_since(Instant::now())),
            Err(RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
}
