//! Android：通过 JNI 用系统的 BitmapFactory 解码。先只读尺寸，按 2 的幂设 inSampleSize，
//! 解码时就缩小（JPEG 直接在 DCT 阶段降采样，HEIF 走系统 HEVC 解码器）；
//! 再用 ExifInterface 读方向，一次 Matrix 变换完成精确缩放和转正，最后压成 JPEG / PNG。
//! 只用系统类，后台线程里 FindClass 也找得到，不需要应用自己的 Kotlin 类。
//! 最低 Android 12：HEIC（9 起）、AVIF（12 起）系统都能解；解不了就返回 None，前端退回文字迷你页。

use jni::objects::{JByteArray, JObject, JValue};
use jni::{jni_sig, jni_str, Env, JavaVM};

const JPEG_QUALITY: i32 = 82;

pub(super) fn scale(bytes: &[u8], max_pixel_size: u32, out_png: bool) -> Option<Vec<u8>> {
    let context = ndk_context::android_context();
    if context.vm().is_null() {
        return None;
    }
    // SAFETY: ndk-context 里的 JavaVM 指针由 Tauri 在启动时设置，整个进程生命周期内有效。
    let vm = unsafe { JavaVM::from_raw(context.vm().cast()) };
    let max = i32::try_from(max_pixel_size).ok()?;
    vm.attach_current_thread(|env| run(env, bytes, max, out_png))
        .ok()
        .flatten()
}

fn run(
    env: &mut Env,
    bytes: &[u8],
    max: i32,
    out_png: bool,
) -> jni::errors::Result<Option<Vec<u8>>> {
    let length = i32::try_from(bytes.len())
        .map_err(|_| jni::errors::Error::JniCall(jni::errors::JniError::Unknown))?;
    let data = env.byte_array_from_slice(bytes)?;
    let options = env.new_object(
        jni_str!("android/graphics/BitmapFactory$Options"),
        jni_sig!("()V"),
        &[],
    )?;
    env.set_field(
        &options,
        jni_str!("inJustDecodeBounds"),
        jni_sig!("Z"),
        JValue::Bool(true),
    )?;
    decode(env, &data, length, &options)?;
    let width = env
        .get_field(&options, jni_str!("outWidth"), jni_sig!("I"))?
        .i()?;
    let height = env
        .get_field(&options, jni_str!("outHeight"), jni_sig!("I"))?
        .i()?;
    if width <= 0 || height <= 0 {
        return Ok(None);
    }
    // 降采样只能按 2 的幂，取不小于目标尺寸的最大一档，剩下的交给后面的 Matrix。
    let longest = width.max(height);
    let mut sample = 1;
    while longest / (sample * 2) >= max {
        sample *= 2;
    }
    env.set_field(
        &options,
        jni_str!("inJustDecodeBounds"),
        jni_sig!("Z"),
        JValue::Bool(false),
    )?;
    env.set_field(
        &options,
        jni_str!("inSampleSize"),
        jni_sig!("I"),
        JValue::Int(sample),
    )?;
    let bitmap = decode(env, &data, length, &options)?;
    if bitmap.is_null() {
        return Ok(None);
    }
    // ExifInterface 读不出来（格式不支持）会抛异常，清掉再继续，按无旋转处理。
    let orientation = exif_orientation(env, &data).unwrap_or_else(|_| {
        env.exception_clear();
        1
    });
    let result = transform_and_compress(env, &bitmap, max, orientation, out_png);
    env.call_method(&bitmap, jni_str!("recycle"), jni_sig!("()V"), &[])?;
    result
}

fn decode<'local>(
    env: &mut Env<'local>,
    data: &JByteArray,
    length: i32,
    options: &JObject,
) -> jni::errors::Result<JObject<'local>> {
    env.call_static_method(
        jni_str!("android/graphics/BitmapFactory"),
        jni_str!("decodeByteArray"),
        jni_sig!("([BIILandroid/graphics/BitmapFactory$Options;)Landroid/graphics/Bitmap;"),
        &[
            JValue::Object(data.as_ref()),
            JValue::Int(0),
            JValue::Int(length),
            JValue::Object(options),
        ],
    )?
    .l()
}

/// EXIF 方向（1–8），读不到按 1 处理。
fn exif_orientation(env: &mut Env, data: &JByteArray) -> jni::errors::Result<i32> {
    let stream = env.new_object(
        jni_str!("java/io/ByteArrayInputStream"),
        jni_sig!("([B)V"),
        &[JValue::Object(data.as_ref())],
    )?;
    let exif = env.new_object(
        jni_str!("android/media/ExifInterface"),
        jni_sig!("(Ljava/io/InputStream;)V"),
        &[JValue::Object(&stream)],
    )?;
    let tag = env.new_string("Orientation")?;
    env.call_method(
        &exif,
        jni_str!("getAttributeInt"),
        jni_sig!("(Ljava/lang/String;I)I"),
        &[JValue::Object(&tag), JValue::Int(1)],
    )?
    .i()
}

fn transform_and_compress(
    env: &mut Env,
    bitmap: &JObject,
    max: i32,
    orientation: i32,
    out_png: bool,
) -> jni::errors::Result<Option<Vec<u8>>> {
    let width = env
        .call_method(bitmap, jni_str!("getWidth"), jni_sig!("()I"), &[])?
        .i()?;
    let height = env
        .call_method(bitmap, jni_str!("getHeight"), jni_sig!("()I"), &[])?
        .i()?;
    let ratio = (max as f32 / width.max(height) as f32).min(1.0);
    let matrix = env.new_object(jni_str!("android/graphics/Matrix"), jni_sig!("()V"), &[])?;
    let post_scale = |env: &mut Env, x: f32, y: f32| -> jni::errors::Result<()> {
        env.call_method(
            &matrix,
            jni_str!("postScale"),
            jni_sig!("(FF)Z"),
            &[JValue::Float(x), JValue::Float(y)],
        )?;
        Ok(())
    };
    post_scale(env, ratio, ratio)?;
    let (rotate, mirror) = match orientation {
        2 => (0.0, true),
        3 => (180.0, false),
        4 => (180.0, true),
        5 => (90.0, true),
        6 => (90.0, false),
        7 => (270.0, true),
        8 => (270.0, false),
        _ => (0.0, false),
    };
    if mirror {
        post_scale(env, -1.0, 1.0)?;
    }
    if rotate != 0.0 {
        env.call_method(
            &matrix,
            jni_str!("postRotate"),
            jni_sig!("(F)Z"),
            &[JValue::Float(rotate)],
        )?;
    }
    let scaled = env
        .call_static_method(
            jni_str!("android/graphics/Bitmap"),
            jni_str!("createBitmap"),
            jni_sig!("(Landroid/graphics/Bitmap;IIIILandroid/graphics/Matrix;Z)Landroid/graphics/Bitmap;"),
            &[JValue::Object(bitmap), JValue::Int(0), JValue::Int(0), JValue::Int(width), JValue::Int(height), JValue::Object(&matrix), JValue::Bool(true)],
        )?
        .l()?;
    let format = if out_png {
        jni_str!("PNG")
    } else {
        jni_str!("JPEG")
    };
    let format = env
        .get_static_field(
            jni_str!("android/graphics/Bitmap$CompressFormat"),
            format,
            jni_sig!("Landroid/graphics/Bitmap$CompressFormat;"),
        )?
        .l()?;
    let output = env.new_object(
        jni_str!("java/io/ByteArrayOutputStream"),
        jni_sig!("()V"),
        &[],
    )?;
    let written = env
        .call_method(
            &scaled,
            jni_str!("compress"),
            jni_sig!("(Landroid/graphics/Bitmap$CompressFormat;ILjava/io/OutputStream;)Z"),
            &[
                JValue::Object(&format),
                JValue::Int(JPEG_QUALITY),
                JValue::Object(&output),
            ],
        )?
        .z()?;
    // createBitmap 不需要变换时会直接返回原图，那张图由调用方回收。
    if !env.is_same_object(&scaled, bitmap)? {
        env.call_method(&scaled, jni_str!("recycle"), jni_sig!("()V"), &[])?;
    }
    if !written {
        return Ok(None);
    }
    let array = env
        .call_method(&output, jni_str!("toByteArray"), jni_sig!("()[B"), &[])?
        .l()?;
    let array = env.cast_local::<JByteArray>(array)?;
    let out = env.convert_byte_array(&array)?;
    Ok((!out.is_empty()).then_some(out))
}
