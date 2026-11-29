use super::{
    Completion, Reply, Target,
    geometry::{Geometry, WindowGeometry, intersecting_displays},
    pixels::Sample,
};
use crate::webp::valid_dimensions;
use block2::RcBlock;
use objc2::{AnyThread, Message, available, rc::Retained};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::NSError;
use objc2_screen_capture_kit::{
    SCContentFilter, SCScreenshotManager, SCShareableContent, SCStreamConfiguration,
};
use std::ptr::NonNull;

pub(super) struct Setup {
    filter: Retained<SCContentFilter>,
    config: Retained<SCStreamConfiguration>,
    _content: Retained<SCShareableContent>,
    window_geometry: Option<WindowGeometry>,
    filter_geometry: Geometry,
    pub(super) output_size: (usize, usize),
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

    pub(super) fn matches_window(&self, geometry: Option<WindowGeometry>) -> bool {
        geometry.is_some() && self.window_geometry == geometry
    }

    pub(super) fn prepare(target: &Target, reply: Completion<Self>) {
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

    pub(super) fn capture(&self, reply: Completion<Sample>) -> Reply<()> {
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
