use super::Target;
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGRect, CGSize,
};
use objc2_core_graphics::{
    CGDisplayCopyDisplayMode, CGDisplayMode, CGError, CGGetDisplaysWithRect, CGRectIsEmpty,
    CGRectMakeWithDictionaryRepresentation, CGWindowListCreateDescriptionFromArray,
    kCGWindowBounds, kCGWindowNumber, kCGWindowOwnerPID,
};
use objc2_screen_capture_kit::SCContentFilter;
use std::ptr;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Geometry {
    pub(super) size: CGSize,
    pub(super) scale: f32,
}

impl Geometry {
    pub(super) fn for_filter(filter: &SCContentFilter) -> Option<Self> {
        let rect = unsafe { filter.contentRect() };
        let scale = unsafe { filter.pointPixelScale() };
        (!CGRectIsEmpty(rect) && scale.is_finite() && scale > 0.0).then_some(Self {
            size: rect.size,
            scale,
        })
    }

    pub(super) fn output_size(self) -> (usize, usize) {
        (
            self.size.width.ceil() as usize,
            self.size.height.ceil() as usize,
        )
    }
}

#[derive(PartialEq)]
pub(super) struct WindowGeometry {
    pub(super) geometry: Geometry,
    pub(super) spans_displays: bool,
}

pub(super) fn window_ids(id: u32) -> Option<CFRetained<CFArray>> {
    let mut value = ptr::without_provenance(id as usize);
    unsafe { CFArray::new(None, &mut value, 1, ptr::null()) }
}

pub(super) fn window_geometry(target: &Target, ids: &CFArray) -> Option<WindowGeometry> {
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

pub(super) fn intersecting_displays(rect: CGRect) -> Option<(u32, bool)> {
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
