use std::path::{Path, PathBuf};

/// The cap the domain reads attachments under, in bytes.
const MAX_IMAGE_BYTES: usize = ride_runtime::MAX_MEDIA_BYTES;

/// Why an image could not be staged as an attachment.
#[derive(Debug, thiserror::Error)]
pub enum AttachmentError {
    #[error("clipboard: {0}")]
    Clipboard(#[from] arboard::Error),

    #[error("no image in clipboard")]
    NoClipboardImage,

    #[error("clipboard image has invalid dimensions")]
    InvalidClipboardImage,

    #[error("encode png: {0}")]
    Encode(#[from] image::ImageError),

    #[error("image exceeds {}MB limit", MAX_IMAGE_BYTES / 1024 / 1024)]
    TooLarge,

    #[error("file is not an image or a video")]
    UnsupportedImage,

    #[error("decode image: {0}")]
    Decode(#[from] base64::DecodeError),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub fn save_clipboard_image() -> Result<(PathBuf, bool), AttachmentError> {
    let mut cb = arboard::Clipboard::new()?;

    if let Ok(files) = cb.get().file_list() {
        for f in files {
            if media_type_for(&f).is_ok() && size_ok(&f) {
                // The file is the person's own: only a reference is kept.
                return Ok((f, false));
            }
        }
    }

    #[cfg(target_os = "macos")]
    if let Some((bytes, media_type)) = read_clipboard_image_raw() {
        return write_temp(&bytes, media_type).map(|path| (path, true));
    }

    if let Ok(img) = cb.get_image() {
        let rgba =
            image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
                .ok_or(AttachmentError::InvalidClipboardImage)?;
        let mut buf = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba).write_to(&mut buf, image::ImageFormat::Png)?;
        return write_temp(&buf.into_inner(), "image/png").map(|path| (path, true));
    }

    Err(AttachmentError::NoClipboardImage)
}

fn write_temp(bytes: &[u8], media_type: &str) -> Result<PathBuf, AttachmentError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(AttachmentError::TooLarge);
    }
    let ext = media_type.rsplit('/').next().unwrap_or("png");
    let path = std::env::temp_dir().join(format!("ride-clipboard-{}.{ext}", uuid::Uuid::new_v4()));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

fn size_ok(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.len() as usize <= MAX_IMAGE_BYTES)
        .unwrap_or(false)
}

fn media_type_for(path: &Path) -> Result<String, AttachmentError> {
    use std::io::Read;
    let mut head = [0u8; 256];
    let mut file = std::fs::File::open(path)?;
    let read = file.read(&mut head)?;
    ride_runtime::image_type(&head[..read])
        .map(str::to_string)
        .ok_or(AttachmentError::UnsupportedImage)
}

#[cfg(target_os = "macos")]
fn read_clipboard_image_raw() -> Option<(Vec<u8>, &'static str)> {
    use objc2::ClassType;
    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG};
    use objc2_foundation::NSString;

    autoreleasepool(|_| {
        let pasteboard: Option<objc2::rc::Retained<NSPasteboard>> =
            unsafe { objc2::msg_send![NSPasteboard::class(), generalPasteboard] };
        let pb = pasteboard?;

        unsafe {
            if let Some(data) = pb.dataForType(NSPasteboardTypePNG) {
                return Some((data.to_vec(), "image/png"));
            }
        }
        let jpeg = NSString::from_str("public.jpeg");
        if let Some(data) = pb.dataForType(&jpeg) {
            return Some((data.to_vec(), "image/jpeg"));
        }
        None
    })
}

pub struct StagedAttachment {
    pub path: PathBuf,
    pub media_type: String,

    pub is_temp: bool,
}

#[derive(Default)]
pub struct EditorAttachments {
    items: Vec<StagedAttachment>,
}

impl EditorAttachments {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn stage(&mut self, path: PathBuf, media_type: String, is_temp: bool) -> usize {
        self.items.push(StagedAttachment {
            path,
            media_type,
            is_temp,
        });
        self.items.len()
    }

    pub fn token(n: usize) -> String {
        format!("[image #{n}]")
    }

    pub fn remove(&mut self, n: usize) {
        if n >= 1 && n <= self.items.len() {
            let removed = self.items.remove(n - 1);
            if removed.is_temp {
                let _ = std::fs::remove_file(&removed.path);
            }
        }
    }

    pub fn take(&mut self) -> Vec<StagedAttachment> {
        std::mem::take(&mut self.items)
    }

    pub fn clear(&mut self) {
        for it in std::mem::take(&mut self.items).iter().filter(|i| i.is_temp) {
            let _ = std::fs::remove_file(&it.path);
        }
    }
}

pub fn stage_path(path: &Path) -> Result<(PathBuf, String), AttachmentError> {
    let media_type = media_type_for(path)?;
    if !size_ok(path) {
        return Err(AttachmentError::TooLarge);
    }
    Ok((path.to_path_buf(), media_type))
}

pub fn stage_clipboard(attachments: &mut EditorAttachments) -> Result<usize, AttachmentError> {
    let (path, temp) = save_clipboard_image()?;
    let (path, media_type) = stage_path(&path)?;
    Ok(attachments.stage(path, media_type, temp))
}

/// Stages an image sent as base64, written to a temp file of ours.
pub fn stage_base64(
    attachments: &mut EditorAttachments,
    media_type: &str,
    data: &str,
) -> Result<usize, AttachmentError> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
    let path = write_temp(&bytes, media_type)?;
    Ok(attachments.stage(path, media_type.to_string(), true))
}

pub fn payloads(items: &[StagedAttachment]) -> Result<Vec<(String, String)>, AttachmentError> {
    use base64::Engine;
    let mut out = Vec::with_capacity(items.len());
    for it in items {
        let bytes = std::fs::read(&it.path)?;
        out.push((
            it.media_type.clone(),
            base64::engine::general_purpose::STANDARD.encode(&bytes),
        ));
    }
    Ok(out)
}

pub fn cleanup_temps(items: &[StagedAttachment]) {
    for it in items.iter().filter(|i| i.is_temp) {
        let _ = std::fs::remove_file(&it.path);
    }
}

pub fn detect_image_path(text: &str) -> Option<PathBuf> {
    let t = text.trim();
    if t.is_empty() || t.contains('\n') {
        return None;
    }
    let raw = match t.strip_prefix("file://") {
        Some(rest) => rest,
        None => t.trim_matches('"').trim_matches('\''),
    };

    let path = if raw.len() > 2 && raw.starts_with('/') && raw.as_bytes()[2] == b':' {
        PathBuf::from(&raw[1..])
    } else {
        PathBuf::from(raw)
    };
    if media_type_for(&path).is_ok() && path.is_file() {
        Some(path)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_token_and_remove_keeps_user_files() {
        let mut att = EditorAttachments::default();
        assert_eq!(att.len(), 0);
        let p1 = std::env::temp_dir().join(format!("ride-test-a-{}.png", uuid::Uuid::new_v4()));
        let p2 = std::env::temp_dir().join(format!("ride-test-b-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&p1, b"x").unwrap();
        std::fs::write(&p2, b"y").unwrap();
        assert_eq!(att.stage(p1.clone(), "image/png".into(), false), 1);
        assert_eq!(att.stage(p2.clone(), "image/png".into(), false), 2);
        assert_eq!(att.len(), 2);
        assert_eq!(EditorAttachments::token(2), "[image #2]");
        att.remove(1);
        assert_eq!(att.len(), 1);
        assert!(p1.exists(), "user-referenced file survives removal");

        let left = att.take();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].path, p2);
        assert_eq!(att.len(), 0);
        let _ = std::fs::remove_file(&p1);
        let _ = std::fs::remove_file(&p2);
    }

    #[test]
    fn clear_deletes_our_temps_not_user_files() {
        let mut att = EditorAttachments::default();
        let tmp = std::env::temp_dir().join(format!("ride-test-t-{}.png", uuid::Uuid::new_v4()));
        let user = std::env::temp_dir().join(format!("ride-test-u-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&tmp, b"x").unwrap();
        std::fs::write(&user, b"y").unwrap();
        att.stage(tmp.clone(), "image/png".into(), true);
        att.stage(user.clone(), "image/png".into(), false);
        att.clear();
        assert!(!tmp.exists(), "clipboard temp file deleted");
        assert!(user.exists(), "user file kept");
        let _ = std::fs::remove_file(&user);
    }

    #[test]
    fn detect_image_path_accepts_bare_quoted_and_rejects_rest() {
        let png = std::env::temp_dir().join(format!("ride-test-d-{}.png", uuid::Uuid::new_v4()));
        // A path is an image by its bytes, not its name.
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).unwrap();
        let s = png.to_str().unwrap();
        assert_eq!(detect_image_path(s).as_ref(), Some(&png));
        assert_eq!(detect_image_path(&format!("\"{s}\"")).as_ref(), Some(&png));
        assert_eq!(detect_image_path(&format!("  {s}  ")).as_ref(), Some(&png));
        assert_eq!(detect_image_path("file:///C:/nope/x.png"), None);
        assert_eq!(detect_image_path("just words"), None);
        assert_eq!(detect_image_path("two\nlines"), None);
        let txt = std::env::temp_dir().join(format!("ride-test-d-{}.txt", uuid::Uuid::new_v4()));
        std::fs::write(&txt, b"x").unwrap();
        assert_eq!(detect_image_path(txt.to_str().unwrap()), None);
        let _ = std::fs::remove_file(&png);
        let _ = std::fs::remove_file(&txt);
    }

    #[test]
    fn payloads_reads_and_base64s() {
        let mut att = EditorAttachments::default();
        let p = std::env::temp_dir().join(format!("ride-test-p-{}.png", uuid::Uuid::new_v4()));
        std::fs::write(&p, b"hello-image").unwrap();
        att.stage(p.clone(), "image/png".into(), false);
        let out = payloads(&att.take()).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "image/png");
        use base64::Engine;
        assert_eq!(
            out[0].1,
            base64::engine::general_purpose::STANDARD.encode(b"hello-image")
        );
        let _ = std::fs::remove_file(&p);
    }
}
