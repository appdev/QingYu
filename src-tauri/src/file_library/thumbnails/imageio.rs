//! macOS / iOS 的 ImageIO：解码时就按目标尺寸缩小、按 EXIF 方向转正，HEIC 走硬件解码。
//! 两个平台的最低版本（macOS 13、iOS 16）都能解 JPEG / PNG / WebP / HEIC / AVIF / TIFF / BMP。

pub(super) fn scale(source_bytes: &[u8], max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use std::ptr;

    type CFAllocatorRef = *const c_void;
    type CFTypeRef = *const c_void;
    type CFDataRef = *const c_void;
    type CFMutableDataRef = *mut c_void;
    type CFDictionaryRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CGImageSourceRef = *const c_void;
    type CGImageDestinationRef = *const c_void;
    type CGImageRef = *const c_void;
    type CFIndex = isize;

    const K_CF_NUMBER_SINT32_TYPE: CFIndex = 3;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: CFAllocatorRef;
        static kCFBooleanTrue: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;

        fn CFDataCreate(allocator: CFAllocatorRef, bytes: *const u8, length: CFIndex) -> CFDataRef;
        fn CFDataCreateMutable(allocator: CFAllocatorRef, capacity: CFIndex) -> CFMutableDataRef;
        fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: CFIndex,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFStringCreateWithBytes(
            alloc: CFAllocatorRef,
            bytes: *const u8,
            num_bytes: CFIndex,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFStringRef;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: CFIndex,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFRelease(cf: CFTypeRef);
    }

    #[link(name = "ImageIO", kind = "framework")]
    extern "C" {
        static kCGImageSourceCreateThumbnailFromImageAlways: CFStringRef;
        static kCGImageSourceThumbnailMaxPixelSize: CFStringRef;
        static kCGImageSourceCreateThumbnailWithTransform: CFStringRef;
        static kCGImageSourceShouldCacheImmediately: CFStringRef;

        fn CGImageSourceCreateWithData(
            data: CFDataRef,
            options: CFDictionaryRef,
        ) -> CGImageSourceRef;
        fn CGImageSourceCreateThumbnailAtIndex(
            isrc: CGImageSourceRef,
            index: usize,
            options: CFDictionaryRef,
        ) -> CGImageRef;
        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            type_uti: CFStringRef,
            count: usize,
            options: CFDictionaryRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            idst: CGImageDestinationRef,
            image: CGImageRef,
            properties: CFDictionaryRef,
        );
        fn CGImageDestinationFinalize(idst: CGImageDestinationRef) -> u8;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageRelease(image: CGImageRef);
    }

    struct CfGuard(CFTypeRef);
    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    unsafe {
        let cf_data = CFDataCreate(
            kCFAllocatorDefault,
            source_bytes.as_ptr(),
            source_bytes.len() as CFIndex,
        );
        if cf_data.is_null() {
            return None;
        }
        let _data_guard = CfGuard(cf_data);

        let image_source = CGImageSourceCreateWithData(cf_data, ptr::null());
        if image_source.is_null() {
            return None;
        }
        let _src_guard = CfGuard(image_source);

        let max_px_i32 = max_pixel_size as i32;
        let max_px_num = CFNumberCreate(
            kCFAllocatorDefault,
            K_CF_NUMBER_SINT32_TYPE,
            (&max_px_i32 as *const i32).cast::<c_void>(),
        );
        if max_px_num.is_null() {
            return None;
        }
        let _num_guard = CfGuard(max_px_num);

        let keys: [CFTypeRef; 4] = [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceThumbnailMaxPixelSize,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceShouldCacheImmediately,
        ];
        let values: [CFTypeRef; 4] = [kCFBooleanTrue, max_px_num, kCFBooleanTrue, kCFBooleanTrue];
        let options = CFDictionaryCreate(
            kCFAllocatorDefault,
            keys.as_ptr(),
            values.as_ptr(),
            keys.len() as CFIndex,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        );
        if options.is_null() {
            return None;
        }
        let _opt_guard = CfGuard(options);

        let thumb = CGImageSourceCreateThumbnailAtIndex(image_source, 0, options);
        if thumb.is_null() {
            return None;
        }
        struct ImgGuard(CGImageRef);
        impl Drop for ImgGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CGImageRelease(self.0) };
                }
            }
        }
        let _thumb_guard = ImgGuard(thumb);

        let out_data = CFDataCreateMutable(kCFAllocatorDefault, 0);
        if out_data.is_null() {
            return None;
        }
        let _out_guard = CfGuard(out_data.cast::<c_void>());

        let uti_bytes: &[u8] = if out_png {
            b"public.png"
        } else {
            b"public.jpeg"
        };
        let uti = CFStringCreateWithBytes(
            kCFAllocatorDefault,
            uti_bytes.as_ptr(),
            uti_bytes.len() as CFIndex,
            K_CF_STRING_ENCODING_UTF8,
            0,
        );
        if uti.is_null() {
            return None;
        }
        let _uti_guard = CfGuard(uti);

        let dest = CGImageDestinationCreateWithData(out_data, uti, 1, ptr::null());
        if dest.is_null() {
            return None;
        }
        let _dest_guard = CfGuard(dest);

        CGImageDestinationAddImage(dest, thumb, ptr::null());
        if CGImageDestinationFinalize(dest) == 0 {
            return None;
        }

        let len = CFDataGetLength(out_data.cast::<c_void>());
        if len <= 0 {
            return None;
        }
        let ptr_bytes = CFDataGetBytePtr(out_data.cast::<c_void>());
        if ptr_bytes.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr_bytes, len as usize).to_vec())
    }
}
