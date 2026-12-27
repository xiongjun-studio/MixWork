//! On-device OCR. Only a bounded, re-encoded PNG crosses the UI boundary.
//! No path, temporary file or external service is involved.
use base64::{engine::general_purpose::STANDARD, Engine};
use std::sync::atomic::{AtomicBool, Ordering};

const INVALID: &str = "图片无法读取，请重新选择清晰的图片。";
const LIMIT: usize = 24 * 1024 * 1024;
const EDGE: u32 = 2400;
static BUSY: AtomicBool = AtomicBool::new(false);

struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

fn decode(png: &str) -> Result<Vec<u8>, String> {
    if png.len() > LIMIT / 3 * 4 {
        return Err("图片过大，请先裁剪。".into());
    }
    let bytes = STANDARD.decode(png).map_err(|_| INVALID)?;
    if bytes.len() < 33 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Err(INVALID.into());
    }
    for side in [&bytes[16..20], &bytes[20..24]] {
        if !(1..=EDGE).contains(&u32::from_be_bytes(side.try_into().unwrap())) {
            return Err("图片尺寸超出限制，请先裁剪。".into());
        }
    }
    Ok(bytes)
}

#[tauri::command]
pub async fn recognize_image(png: String) -> Result<String, String> {
    if BUSY.swap(true, Ordering::Acquire) {
        return Err("上一张图片仍在识别，请稍后重试。".into());
    }
    let permit = Permit;
    tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let bytes = decode(&png)?;
        drop(png);
        let text = platform_ocr(&bytes)?;
        let text = text.trim();
        if text.is_empty() {
            return Err("图片中没有识别到文字，请换一张清晰的图片或补充描述。".into());
        }
        Ok(text.to_owned())
    })
    .await
    .map_err(|_| "本机图片识别暂不可用。".to_owned())?
}

#[cfg(target_os = "macos")]
#[link(name = "Vision", kind = "framework")]
extern "C" {}

#[cfg(target_os = "macos")]
fn platform_ocr(bytes: &[u8]) -> Result<String, String> {
    use objc2::{
        class, msg_send,
        rc::{autoreleasepool, Allocated, Retained},
        runtime::AnyObject,
    };
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};

    autoreleasepool(|_| {
        let data = NSData::with_bytes(bytes);
        let options = NSDictionary::<NSString, AnyObject>::new();
        // SAFETY: all selectors and types follow Vision's VNRequestHandler,
        // VNRecognizeTextRequest and VNObservation headers on macOS 13+.
        // performRequests is synchronous. Keep all objects on this thread.
        unsafe {
            let request: Retained<AnyObject> = msg_send![class!(VNRecognizeTextRequest), new];
            let _: () = msg_send![&request, setAutomaticallyDetectsLanguage: true];
            let requests = NSArray::from_slice(&[&*request]);
            let handler: Allocated<AnyObject> = msg_send![class!(VNImageRequestHandler), alloc];
            let handler: Option<Retained<AnyObject>> =
                msg_send![handler, initWithData: &*data, options: &*options];
            let handler = handler.ok_or(INVALID)?;
            let success: bool = msg_send![&handler, performRequests: &*requests,
                error: std::ptr::null_mut::<*mut AnyObject>()];
            if !success {
                return Err(INVALID.into());
            }
            let rows: Option<Retained<NSArray<AnyObject>>> = msg_send![&request, results];
            let rows = rows.ok_or(INVALID)?;
            let mut lines = Vec::new();
            for index in 0..rows.len() {
                let row = rows.objectAtIndex(index);
                let candidates: Retained<NSArray<AnyObject>> =
                    msg_send![&row, topCandidates: 1usize];
                if let Some(candidate) = candidates.firstObject() {
                    let text: Retained<NSString> = msg_send![&candidate, string];
                    lines.push(text.to_string());
                }
            }
            Ok(lines.join("\n"))
        }
    })
}

#[cfg(windows)]
fn platform_ocr(bytes: &[u8]) -> Result<String, String> {
    use windows::{
        Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat},
        Media::Ocr::OcrEngine,
        Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
        Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
    };
    const UNAVAILABLE: &str = "Windows 图片文字识别不可用，请检查系统 OCR 语言包。";
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: paired on the same thread with a successful RoInitialize.
            unsafe { RoUninitialize() }
        }
    }
    // SAFETY: the blocking worker does not migrate during this call.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(|_| UNAVAILABLE)?;
    let _apartment = Apartment;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let language = OcrEngine::AvailableRecognizerLanguages()?.GetAt(0)?;
            OcrEngine::TryCreateFromLanguage(&language)
        })
        .map_err(|_| UNAVAILABLE)?;
    let read = || -> windows::core::Result<String> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::new()?;
        writer.WriteBytes(bytes)?;
        stream.WriteAsync(&writer.DetachBuffer()?)?.join()?;
        stream.Seek(0)?;
        let decoder = BitmapDecoder::CreateAsync(&stream)?.join()?;
        let bitmap = decoder
            .GetSoftwareBitmapConvertedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
            )?
            .join()?;
        let result = engine.RecognizeAsync(&bitmap)?.join()?;
        let lines = result.Lines()?;
        (0..lines.Size()?)
            .map(|i| Ok(lines.GetAt(i)?.Text()?.to_string()))
            .collect::<windows::core::Result<Vec<_>>>()
            .map(|lines| lines.join("\n"))
    };
    read().map_err(|_| INVALID.into())
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_ocr(_: &[u8]) -> Result<String, String> {
    Err("此系统暂不支持图片文字识别。".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounds_png_before_native_decoding() {
        assert!(decode("invalid?").is_err());
        assert!(decode(&STANDARD.encode([0; 40])).is_err());
        let mut header = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        header.resize(33, 0);
        for (w, h, accepted) in [
            (0, EDGE, false),
            (EDGE, 0, false),
            (EDGE, EDGE, true),
            (EDGE + 1, 1, false),
            (1, u32::MAX, false),
        ] {
            header[16..20].copy_from_slice(&w.to_be_bytes());
            header[20..24].copy_from_slice(&h.to_be_bytes());
            assert_eq!(decode(&STANDARD.encode(&header)).is_ok(), accepted);
        }
    }
}
