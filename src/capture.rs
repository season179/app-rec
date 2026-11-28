use crate::encode::{Encoded, Picture, valid_dimensions};
use block2::RcBlock;
use chrono::Local;
use objc2::{
    AnyThread, Message, available,
    rc::{Retained, autoreleasepool},
};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFGetTypeID, CFNumber, CFRetained, CFString, CFType, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGGetDisplaysWithRect, CGRectIsEmpty,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCreateDescriptionFromArray,
    kCGColorSpaceSRGB, kCGWindowBounds, kCGWindowNumber, kCGWindowOwnerPID,
};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetTypeID,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
    kCVReturnSuccess,
};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::{
    ptr::{self, NonNull},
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

#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    size: CGSize,
    scale: f32,
}

impl Geometry {
    fn for_filter(filter: &SCContentFilter) -> Option<Self> {
        let rect = unsafe { filter.contentRect() };
        let scale = unsafe { filter.pointPixelScale() };
        (!CGRectIsEmpty(rect) && scale.is_finite() && scale > 0.0).then_some(Self {
            size: rect.size,
            scale,
        })
    }

    fn output_size(self) -> (usize, usize) {
        (
            self.size.width.round() as usize,
            self.size.height.round() as usize,
        )
    }
}

#[derive(PartialEq)]
struct WindowGeometry {
    geometry: Geometry,
    spans_displays: bool,
}

fn window_ids(id: u32) -> Option<CFRetained<CFArray>> {
    let mut value = ptr::without_provenance(id as usize);
    unsafe { CFArray::new(None, &mut value, 1, ptr::null()) }
}

fn window_geometry(target: &Target, ids: &CFArray) -> Option<WindowGeometry> {
    let info = unsafe { CGWindowListCreateDescriptionFromArray(Some(ids))? };
    let entries = unsafe { info.cast_unchecked::<CFDictionary<CFString, CFType>>() };
    let entry = entries.get(0)?;
    let number = |key: &CFString| entry.get(key)?.downcast::<CFNumber>().ok();
    if number(unsafe { kCGWindowNumber })?.as_i64()? != i64::from(target.window)
        || number(unsafe { kCGWindowOwnerPID })?.as_i32()? != target.pid
    {
        return None;
    }
    let bounds = entry
        .get(unsafe { kCGWindowBounds })?
        .downcast::<CFDictionary>()
        .ok()?;
    let mut rect = CGRect::ZERO;
    if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(&bounds), &mut rect) } {
        return None;
    }
    let (display, spans_displays) = intersecting_displays(rect)?;
    Some(WindowGeometry {
        geometry: Geometry {
            size: rect.size,
            scale: display_scale(display)?,
        },
        spans_displays,
    })
}

fn intersecting_displays(rect: CGRect) -> Option<(u32, bool)> {
    let mut displays = [0; 2];
    let mut count = 0;
    if unsafe {
        CGGetDisplaysWithRect(
            rect,
            displays.len() as u32,
            displays.as_mut_ptr(),
            &mut count,
        )
    } != CGError::Success
    {
        return None;
    }
    (count > 0).then_some((displays[0], count > 1))
}

fn display_scale(display: u32) -> Option<f32> {
    let mode = CGDisplayCopyDisplayMode(display)?;
    let width = CGDisplayMode::width(Some(&mode));
    let pixels = CGDisplayMode::pixel_width(Some(&mode));
    (width > 0 && pixels > 0).then(|| (pixels as f64 / width as f64) as f32)
}

struct Setup {
    filter: Retained<SCContentFilter>,
    config: Retained<SCStreamConfiguration>,
    _content: Retained<SCShareableContent>,
    window_geometry: Option<WindowGeometry>,
    filter_geometry: Geometry,
    output_size: (usize, usize),
}

unsafe impl Send for Setup {}

impl Setup {
    fn build(content: &SCShareableContent, id: u32, pid: i32) -> Reply<Self> {
        let window = unsafe { content.windows() }
            .iter()
            .find(|w| unsafe {
                w.windowID() == id
                    && w.owningApplication()
                        .is_some_and(|app| app.processID() == pid)
            })
            .ok_or("The selected window is unavailable")?;
        let filter = unsafe {
            SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)
        };
        let filter_geometry =
            Geometry::for_filter(&filter).ok_or("The selected window has an empty capture size")?;
        let (width, height) = filter_geometry.output_size();
        if width == 0 || height == 0 {
            return Err("The selected window has an empty capture size".into());
        }
        if !valid_dimensions(width, height) {
            return Err("Window dimensions exceed the WebP limits".into());
        }
        let config = unsafe { SCStreamConfiguration::new() };
        unsafe {
            config.setWidth(width);
            config.setHeight(height);
            config.setPixelFormat(kCVPixelFormatType_32BGRA);
            config.setShouldBeOpaque(true);
            config.setColorSpaceName(kCGColorSpaceSRGB);
            config.setShowsCursor(false);
            config.setIgnoreShadowsSingleWindow(true);
            if available!(macos = 14.2) {
                config.setIncludeChildWindows(false);
            }
        }
        let frame = unsafe { window.frame() };
        let window_geometry =
            intersecting_displays(frame).map(|(_, spans_displays)| WindowGeometry {
                geometry: Geometry {
                    size: frame.size,
                    scale: filter_geometry.scale,
                },
                spans_displays,
            });
        Ok(Self {
            filter,
            config,
            _content: content.retain(),
            window_geometry,
            filter_geometry,
            output_size: (width, height),
        })
    }

    fn matches_window(&self, geometry: Option<WindowGeometry>) -> bool {
        geometry.is_some() && self.window_geometry == geometry
    }

    fn prepare(target: &Target, reply: Completion<Self>) {
        let (id, pid) = (target.window, target.pid);
        let ready = RcBlock::new(
            move |content: *mut SCShareableContent, error: *mut NSError| {
                reply.send(|| {
                    unsafe { content.as_ref() }
                        .ok_or_else(|| capture_error(error))
                        .and_then(|content| Self::build(content, id, pid))
                });
            },
        );
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true, false, &ready);
        }
    }

    fn capture(&self, reply: Completion<Sample>) -> Reply<()> {
        if Some(self.filter_geometry) != Geometry::for_filter(&self.filter) {
            return Err("The capture filter size or scale changed".into());
        }
        let ready = RcBlock::new(move |sample: *mut CMSampleBuffer, error: *mut NSError| {
            reply.send(|| {
                NonNull::new(sample)
                    .map(|sample| Sample(unsafe { CFRetained::retain(sample) }))
                    .ok_or_else(|| capture_error(error))
            });
        });
        unsafe {
            SCScreenshotManager::captureSampleBufferWithFilter_configuration_completionHandler(
                &self.filter,
                &self.config,
                Some(&ready),
            );
        }
        Ok(())
    }
}

fn capture_error(error: *mut NSError) -> String {
    unsafe { error.as_ref() }
        .map(|e| e.localizedDescription().to_string())
        .unwrap_or_else(|| "ScreenCaptureKit returned no content".into())
}

struct Sample(CFRetained<CMSampleBuffer>);

unsafe impl Send for Sample {}

impl Sample {
    fn encode(self, output_size: (usize, usize)) -> Reply<Encoded> {
        let buffer = unsafe { self.0.image_buffer() }.ok_or("No capture pixel buffer")?;
        if CFGetTypeID(Some(&buffer)) != CVPixelBufferGetTypeID()
            || CVPixelBufferGetPixelFormatType(&buffer) != kCVPixelFormatType_32BGRA
            || CVPixelBufferIsPlanar(&buffer)
        {
            return Err("The capture pixel buffer is not packed BGRA".into());
        }
        let (width, height) = (
            CVPixelBufferGetWidth(&buffer),
            CVPixelBufferGetHeight(&buffer),
        );
        if (width, height) != output_size {
            return Err("The capture pixel buffer does not match the configured size".into());
        }
        let flags = CVPixelBufferLockFlags::ReadOnly;
        if unsafe { CVPixelBufferLockBaseAddress(&buffer, flags) } != kCVReturnSuccess {
            return Err("Cannot lock the capture pixel buffer".into());
        }
        let picture = NonNull::new(CVPixelBufferGetBaseAddress(&buffer).cast())
            .ok_or_else(|| "No capture pixel data".into())
            .and_then(|base| unsafe {
                Picture::import_bgrx(
                    base,
                    width,
                    height,
                    CVPixelBufferGetBytesPerRow(&buffer),
                    CVPixelBufferGetDataSize(&buffer),
                )
            });
        let status = unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) };
        drop(buffer);
        drop(self);
        if status != kCVReturnSuccess {
            return Err("Cannot unlock the capture pixel buffer".into());
        }
        picture?.encode()
    }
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

    pub fn start(&mut self, target: Target, save: impl Fn(String, &[u8]) + Send + 'static) {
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

fn pending_reply<T>(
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

fn run(target: Target, cancelled: Receiver<()>, save: impl Fn(String, &[u8])) {
    let mut tick = Instant::now();
    let mut last_error = None;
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
                let prepared = pending_reply(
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
            let sample = pending_reply(
                &cancelled,
                "ScreenCaptureKit screenshot timed out",
                |reply| setup.capture(reply),
            )?;
            Some(sample.and_then(|sample| sample.encode(setup.output_size)))
        });
        match shot {
            Some(Ok(bytes)) => {
                last_error = None;
                save(name, bytes.bytes());
            }
            Some(Err(message)) => {
                cache = None;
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
