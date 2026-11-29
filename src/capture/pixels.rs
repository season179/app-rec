use super::Reply;
use crate::webp::{Encoded, Picture};
use objc2_core_foundation::{CFGetTypeID, CFRetained};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetTypeID,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
    kCVReturnSuccess,
};
use std::ptr::NonNull;

pub(super) struct Sample(pub(super) CFRetained<CMSampleBuffer>);

unsafe impl Send for Sample {}

impl Sample {
    pub(super) fn encode(self, output_size: (usize, usize)) -> Reply<Encoded> {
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
