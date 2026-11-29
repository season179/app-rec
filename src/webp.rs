use libwebp_sys::{
    WEBP_ENCODER_ABI_VERSION, WEBP_MAX_DIMENSION, WebPConfigInitInternal, WebPEncCSP, WebPEncode,
    WebPMemoryWrite, WebPMemoryWriter, WebPMemoryWriterClear, WebPMemoryWriterInit, WebPPicture,
    WebPPictureFree, WebPPictureImportBGRX, WebPPictureInitInternal, WebPPreset,
};
use std::{mem::MaybeUninit, ptr::NonNull, slice};

pub fn valid_dimensions(width: usize, height: usize) -> bool {
    let limits = 1..=WEBP_MAX_DIMENSION as usize;
    limits.contains(&width) && limits.contains(&height)
}

pub struct Picture(WebPPicture);

impl Picture {
    pub unsafe fn import_bgrx(
        base: NonNull<u8>,
        width: usize,
        height: usize,
        stride: usize,
        byte_count: usize,
    ) -> Result<Self, String> {
        if !valid_dimensions(width, height) {
            return Err("Window dimensions exceed the WebP limits".into());
        }
        if stride < width * 4
            || stride
                .checked_mul(height)
                .is_none_or(|size| size > byte_count || size > i32::MAX as usize)
        {
            return Err("Invalid BGRA stride or data size".into());
        }
        let mut raw = MaybeUninit::zeroed();
        if unsafe { WebPPictureInitInternal(raw.as_mut_ptr(), WEBP_ENCODER_ABI_VERSION as _) } == 0
        {
            return Err("Cannot initialize the WebP picture".into());
        }
        let mut picture = Self(unsafe { raw.assume_init() });
        picture.0.width = width as i32;
        picture.0.height = height as i32;
        picture.0.use_argb = 0;
        picture.0.colorspace = WebPEncCSP::WEBP_YUV420;
        if unsafe { WebPPictureImportBGRX(&mut picture.0, base.as_ptr(), stride as i32) } == 0 {
            return Err(format!("WebP import failed: {:?}", picture.0.error_code));
        }
        Ok(picture)
    }

    pub fn encode(mut self) -> Result<Encoded, String> {
        let mut config = MaybeUninit::zeroed();
        if unsafe {
            WebPConfigInitInternal(
                config.as_mut_ptr(),
                WebPPreset::WEBP_PRESET_DEFAULT,
                80.0,
                WEBP_ENCODER_ABI_VERSION as _,
            )
        } == 0
        {
            return Err("Cannot initialize the WebP config".into());
        }
        let mut config = unsafe { config.assume_init() };
        config.method = 2;
        let mut writer = MaybeUninit::zeroed();
        let mut output = unsafe {
            WebPMemoryWriterInit(writer.as_mut_ptr());
            Encoded(writer.assume_init())
        };
        self.0.writer = Some(WebPMemoryWrite);
        self.0.custom_ptr = (&raw mut output.0).cast();
        if unsafe { WebPEncode(&config, &mut self.0) } == 0
            || output.0.mem.is_null()
            || output.0.size == 0
        {
            return Err(format!("WebP encoding failed: {:?}", self.0.error_code));
        }
        Ok(output)
    }
}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { WebPPictureFree(&mut self.0) };
    }
}

pub struct Encoded(WebPMemoryWriter);

impl Encoded {
    pub fn bytes(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.0.mem, self.0.size) }
    }
}

impl Drop for Encoded {
    fn drop(&mut self) {
        unsafe { WebPMemoryWriterClear(&mut self.0) };
    }
}
