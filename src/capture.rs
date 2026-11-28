use block2::RcBlock;
use chrono::Local;
use objc2::{AnyThread, available, rc::autoreleasepool};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::{
    error::Error,
    ptr::NonNull,
    sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

const PERIOD: Duration = Duration::from_millis(800);

#[derive(Clone)]
pub struct Target {
    pub window: u32,
    pub pid: i32,
    pub name: String,
}

fn capture_error(error: Option<&NSError>) -> String {
    error
        .map(|e| e.localizedDescription().to_string())
        .unwrap_or_else(|| "ScreenCaptureKit returned no content".into())
}

fn snapshot(target: &Target) -> Result<Vec<u8>, Box<dyn Error>> {
    let (sender, receiver) = mpsc::channel();
    let (id, pid) = (target.window, target.pid);
    let content_ready = RcBlock::new(
        move |content: *mut SCShareableContent, error: *mut NSError| unsafe {
            let Some(content) = content.as_ref() else {
                let _ = sender.send(Err(capture_error(error.as_ref())));
                return;
            };
            let Some(window) = content.windows().iter().find(|w| {
                w.windowID() == id
                    && w.owningApplication()
                        .is_some_and(|app| app.processID() == pid)
            }) else {
                let _ = sender.send(Err("The selected window is unavailable".into()));
                return;
            };
            let filter = SCContentFilter::initWithDesktopIndependentWindow(
                SCContentFilter::alloc(),
                &window,
            );
            let size = filter.contentRect().size;
            let scale = f64::from(filter.pointPixelScale());
            let config = SCStreamConfiguration::new();
            config.setWidth((size.width * scale).round() as usize);
            config.setHeight((size.height * scale).round() as usize);
            config.setShowsCursor(false);
            config.setIgnoreShadowsSingleWindow(true);
            if available!(macos = 14.2) {
                config.setIncludeChildWindows(false);
            }
            let sender = sender.clone();
            let image_ready = RcBlock::new(move |image: *mut CGImage, error: *mut NSError| {
                let result = NonNull::new(image)
                    .map(|image| CFRetained::retain(image))
                    .ok_or_else(|| capture_error(error.as_ref()));
                let _ = sender.send(result);
            });
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &filter,
                &config,
                Some(&image_ready),
            );
        },
    );
    unsafe {
        SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(true, false, &content_ready);
    }
    let image = receiver.recv()??;
    encode_webp(&image)
}

fn encode_webp(image: &CGImage) -> Result<Vec<u8>, Box<dyn Error>> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    if !(1..=16383).contains(&width) || !(1..=16383).contains(&height) {
        return Err("Window dimensions exceed the WebP limits".into());
    }
    let space =
        CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or("No sRGB color space")?;
    let mut rgba = vec![0u8; width * height * 4];
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::PremultipliedLast.0,
        )
    }
    .ok_or("Cannot allocate the bitmap context")?;
    let rect = CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64));
    CGContext::draw_image(Some(&context), rect, Some(image));
    drop(context);
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if (1..255).contains(&alpha) {
            for c in &mut pixel[..3] {
                *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let mut config = webp::WebPConfig::new().map_err(|_| "Cannot initialize WebP")?;
    config.quality = 80.0;
    config.method = 2;
    let data = webp::Encoder::from_rgba(&rgba, width as u32, height as u32)
        .encode_advanced(&config)
        .map_err(|e| format!("WebP encoding failed: {e:?}"))?;
    Ok(data.to_vec())
}

pub fn run(target: Target, stop: Receiver<()>, save: impl Fn(String, Vec<u8>)) {
    let mut tick = Instant::now();
    let mut last_error = None;
    while matches!(stop.try_recv(), Err(TryRecvError::Empty)) {
        let name = Local::now().format("%H-%M-%S%.3f.webp").to_string();
        match autoreleasepool(|_| snapshot(&target)) {
            Ok(bytes) => {
                last_error = None;
                save(name, bytes);
            }
            Err(error) => {
                let message = error.to_string();
                if last_error.as_ref() != Some(&message) {
                    eprintln!("{message}");
                    last_error = Some(message);
                }
            }
        }
        tick += PERIOD;
        while tick <= Instant::now() {
            tick += PERIOD;
        }
        if stop.recv_timeout(tick.saturating_duration_since(Instant::now()))
            != Err(RecvTimeoutError::Timeout)
        {
            break;
        }
    }
}
