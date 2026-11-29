use super::Reply;
use crate::webp::{Encoded, Picture, valid_dimensions};
use objc2_core_foundation::{CFGetTypeID, CFRetained};
use objc2_core_media::CMSampleBuffer;
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetDataSize,
    CVPixelBufferGetHeight, CVPixelBufferGetPixelFormatType, CVPixelBufferGetTypeID,
    CVPixelBufferGetWidth, CVPixelBufferIsPlanar, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
    kCVReturnSuccess,
};
use std::{ptr::NonNull, slice};
use xxhash_rust::xxh3::Xxh3;

pub(super) struct Sample(pub(super) CFRetained<CMSampleBuffer>);

unsafe impl Send for Sample {}

impl Sample {
    pub(super) fn encode_if_changed(
        self,
        output_size: (usize, usize),
        last_hash: Option<u128>,
    ) -> Reply<Option<(u128, Encoded)>> {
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
            .ok_or_else(|| "No capture pixel data".to_string())
            .and_then(|base| {
                if !valid_dimensions(width, height) {
                    return Err("Window dimensions exceed the WebP limits".into());
                }
                let stride = CVPixelBufferGetBytesPerRow(&buffer);
                if stride < width * 4
                    || stride.checked_mul(height).is_none_or(|size| {
                        size > CVPixelBufferGetDataSize(&buffer) || size > i32::MAX as usize
                    })
                {
                    return Err("Invalid BGRA stride or data size".into());
                }
                let hash = unsafe { visible_hash(base, width, height, stride) };
                if last_hash == Some(hash) {
                    return Ok(None);
                }
                let picture = unsafe { Picture::import_bgrx(base, width, height, stride) }?;
                Ok(Some((hash, picture)))
            });
        let status = unsafe { CVPixelBufferUnlockBaseAddress(&buffer, flags) };
        drop(buffer);
        drop(self);
        if status != kCVReturnSuccess {
            return Err("Cannot unlock the capture pixel buffer".into());
        }
        picture?
            .map(|(hash, picture)| picture.encode().map(|bytes| (hash, bytes)))
            .transpose()
    }
}

unsafe fn visible_hash(base: NonNull<u8>, width: usize, height: usize, stride: usize) -> u128 {
    let mut hash = Xxh3::new();
    hash.update(&width.to_le_bytes());
    hash.update(&height.to_le_bytes());
    let row_bytes = width * 4;
    if stride == row_bytes {
        hash.update(unsafe { slice::from_raw_parts(base.as_ptr(), row_bytes * height) });
    } else {
        for row in 0..height {
            let start = unsafe { base.as_ptr().add(row * stride) };
            hash.update(unsafe { slice::from_raw_parts(start, row_bytes) });
        }
    }
    hash.digest128()
}
