//! Windows 的 WIC（Windows Imaging Component）：JPEG / PNG / BMP / TIFF / GIF 系统自带，
//! WebP 从 Windows 10 1809 起自带；HEIC 要装「HEIF 图像扩展」和「HEVC 视频扩展」，AVIF 要装「AV1 视频扩展」。
//! 没装扩展时 WIC 找不到解码器，返回 `Unsupported`，调用方记下来改走纯 Rust 兜底。

use windows::core::{w, Interface};
use windows::Win32::Foundation::WINCODEC_ERR_COMPONENTNOTFOUND;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatJpeg, GUID_ContainerFormatPng,
    GUID_WICPixelFormat24bppBGR, GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameDecode,
    IWICBitmapSource, IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapEncoderNoCache,
    WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICBitmapTransformFlipHorizontal,
    WICBitmapTransformFlipVertical, WICBitmapTransformOptions, WICBitmapTransformRotate180,
    WICBitmapTransformRotate270, WICBitmapTransformRotate90, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PropVariantToUInt16, PROPVARIANT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IStream, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, STATFLAG_NONAME, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;

pub(super) enum Scaled {
    Done(Vec<u8>),
    /// 这台机器上没有这种格式的解码器。
    Unsupported,
    Failed,
}

struct ComScope(bool);

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub(super) fn scale(bytes: &[u8], max_pixel_size: u32, out_png: bool) -> Scaled {
    // 附件请求跑在阻塞线程池里，每次进出各自初始化 COM。
    let _com = ComScope(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    match unsafe { run(bytes, max_pixel_size, out_png) } {
        Ok(Some(out)) => Scaled::Done(out),
        Ok(None) => Scaled::Failed,
        Err(error) if error.code() == WINCODEC_ERR_COMPONENTNOTFOUND => Scaled::Unsupported,
        Err(_) => Scaled::Failed,
    }
}

/// EXIF 方向（1–8）对应的 WIC 变换：先缩放再转，缩放后的图小，转起来便宜。
fn transform_for(orientation: u16) -> Option<WICBitmapTransformOptions> {
    match orientation {
        2 => Some(WICBitmapTransformFlipHorizontal),
        3 => Some(WICBitmapTransformRotate180),
        4 => Some(WICBitmapTransformFlipVertical),
        5 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate90.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        6 => Some(WICBitmapTransformRotate90),
        7 => Some(WICBitmapTransformOptions(
            WICBitmapTransformRotate270.0 | WICBitmapTransformFlipHorizontal.0,
        )),
        8 => Some(WICBitmapTransformRotate270),
        _ => None,
    }
}

unsafe fn orientation_of(frame: &IWICBitmapFrameDecode) -> u16 {
    let Ok(reader) = frame.GetMetadataQueryReader() else {
        return 1;
    };
    let mut value = PROPVARIANT::default();
    if reader
        .GetMetadataByName(w!("System.Photo.Orientation"), &mut value)
        .is_err()
    {
        return 1;
    }
    let orientation = PropVariantToUInt16(&value).unwrap_or(1);
    let _ = PropVariantClear(&mut value);
    orientation
}

unsafe fn run(
    bytes: &[u8],
    max_pixel_size: u32,
    out_png: bool,
) -> windows::core::Result<Option<Vec<u8>>> {
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
    let input = factory.CreateStream()?;
    input.InitializeFromMemory(bytes)?;
    let decoder = factory.CreateDecoderFromStream(
        &input,
        std::ptr::null(),
        WICDecodeMetadataCacheOnDemand,
    )?;
    let frame = decoder.GetFrame(0)?;
    let (mut width, mut height) = (0u32, 0u32);
    frame.GetSize(&mut width, &mut height)?;
    if width == 0 || height == 0 {
        return Ok(None);
    }
    let ratio = (f64::from(max_pixel_size) / f64::from(width.max(height))).min(1.0);
    let fit = |side: u32| ((f64::from(side) * ratio).round() as u32).max(1);
    let scaler = factory.CreateBitmapScaler()?;
    scaler.Initialize(
        &frame,
        fit(width),
        fit(height),
        WICBitmapInterpolationModeFant,
    )?;
    let mut source: IWICBitmapSource = scaler.cast()?;
    if let Some(transform) = transform_for(orientation_of(&frame)) {
        let rotator = factory.CreateBitmapFlipRotator()?;
        rotator.Initialize(&source, transform)?;
        source = rotator.cast()?;
    }
    let mut format = if out_png {
        GUID_WICPixelFormat32bppBGRA
    } else {
        GUID_WICPixelFormat24bppBGR
    };
    let converter = factory.CreateFormatConverter()?;
    converter.Initialize(
        &source,
        &format,
        WICBitmapDitherTypeNone,
        None,
        0.0,
        WICBitmapPaletteTypeCustom,
    )?;
    let (mut out_width, mut out_height) = (0u32, 0u32);
    converter.GetSize(&mut out_width, &mut out_height)?;

    let Some(output) = SHCreateMemStream(None) else {
        return Ok(None);
    };
    let container = if out_png {
        GUID_ContainerFormatPng
    } else {
        GUID_ContainerFormatJpeg
    };
    let encoder = factory.CreateEncoder(&container, std::ptr::null())?;
    encoder.Initialize(&output, WICBitmapEncoderNoCache)?;
    let mut target = None;
    let mut options = None;
    encoder.CreateNewFrame(&mut target, &mut options)?;
    let Some(target) = target else {
        return Ok(None);
    };
    target.Initialize(options.as_ref())?;
    target.SetSize(out_width, out_height)?;
    target.SetPixelFormat(&mut format)?;
    target.WriteSource(&converter, std::ptr::null())?;
    target.Commit()?;
    encoder.Commit()?;
    Ok(read_stream(&output))
}

unsafe fn read_stream(stream: &IStream) -> Option<Vec<u8>> {
    let mut stat = Default::default();
    stream.Stat(&mut stat, STATFLAG_NONAME).ok()?;
    let size = usize::try_from(stat.cbSize).ok()?;
    stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
    let mut out = vec![0u8; size];
    let mut read = 0u32;
    stream
        .Read(out.as_mut_ptr().cast(), size as u32, Some(&mut read))
        .ok()
        .ok()?;
    out.truncate(read as usize);
    (!out.is_empty()).then_some(out)
}
