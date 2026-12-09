//! Host clipboard access (`arboard`) gated by module capabilities.

use std::sync::Mutex;

/// Abstraction over host clipboard read/write so production uses `arboard`
/// while headless tests stay isolated from the desktop pasteboard.
pub trait ClipboardProvider: Send + Sync {
    fn read_text(&self) -> Result<Option<String>, String>;
    fn write_text(&self, text: &str) -> Result<(), String>;
    fn read_image(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
}

/// Live OS clipboard backed by `arboard`.
#[derive(Debug, Default)]
pub struct SystemClipboard;

impl ClipboardProvider for SystemClipboard {
    fn read_text(&self) -> Result<Option<String>, String> {
        let mut board = arboard::Clipboard::new().map_err(|err| err.to_string())?;
        match board.get_text() {
            Ok(text) => Ok(Some(text)),
            Err(arboard::Error::ContentNotAvailable) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    fn write_text(&self, text: &str) -> Result<(), String> {
        let mut board = arboard::Clipboard::new().map_err(|err| err.to_string())?;
        board
            .set_text(text.to_owned())
            .map_err(|err| err.to_string())
    }

    fn read_image(&self) -> Result<Option<Vec<u8>>, String> {
        let Ok(mut board) = arboard::Clipboard::new() else {
            return Ok(None);
        };
        let Ok(img) = board.get_image() else {
            return Ok(None);
        };
        encode_rgba_png(img.width, img.height, &img.bytes).map(Some)
    }
}

fn encode_rgba_png(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let w = u32::try_from(width).map_err(|_| "clipboard image width overflow".to_string())?;
    let h = u32::try_from(height).map_err(|_| "clipboard image height overflow".to_string())?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|err| err.to_string())?;
    writer
        .write_image_data(rgba)
        .map_err(|err| err.to_string())?;
    writer.finish().map_err(|err| err.to_string())?;
    Ok(out)
}

/// In-memory clipboard for deterministic headless tests.
#[derive(Debug, Default)]
pub struct MemoryClipboard {
    text: Mutex<Option<String>>,
    image: Mutex<Option<Vec<u8>>>,
}

impl MemoryClipboard {
    pub fn new(initial: Option<String>) -> Self {
        Self {
            text: Mutex::new(initial),
            image: Mutex::new(None),
        }
    }

    pub fn set_image(&self, bytes: Option<Vec<u8>>) {
        *self.image.lock().unwrap_or_else(|e| e.into_inner()) = bytes;
    }
}

impl ClipboardProvider for MemoryClipboard {
    fn read_text(&self) -> Result<Option<String>, String> {
        Ok(self.text.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    fn write_text(&self, text: &str) -> Result<(), String> {
        *self.text.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_string());
        Ok(())
    }

    fn read_image(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.image.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }
}

/// Verifies whether `caps` permits clipboard read or write for a TUI module.
pub fn check_clipboard_cap(caps: &[String], write: bool) -> Result<(), String> {
    let needed = if write {
        "clipboard:write"
    } else {
        "clipboard:read"
    };
    let ok = caps
        .iter()
        .any(|cap| cap == "*" || cap == "clipboard:*" || cap == "ui.clipboard" || cap == needed);
    if ok {
        Ok(())
    } else {
        Err(format!("403 forbidden: capability denied ({needed})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_check_allows_scoped_and_denies_missing_caps() {
        let read_only = vec!["clipboard:read".to_string()];
        assert!(check_clipboard_cap(&read_only, false).is_ok());
        assert!(check_clipboard_cap(&read_only, true).is_err());

        let ui_clip = vec!["ui.clipboard".to_string()];
        assert!(check_clipboard_cap(&ui_clip, false).is_ok());
        assert!(check_clipboard_cap(&ui_clip, true).is_ok());

        assert!(check_clipboard_cap(&[], false).is_err());
    }

    #[test]
    fn memory_clipboard_roundtrips_text() {
        let clip = MemoryClipboard::new(None);
        assert_eq!(clip.read_text().unwrap(), None);
        clip.write_text("hello 中文").unwrap();
        assert_eq!(clip.read_text().unwrap().as_deref(), Some("hello 中文"));
    }

    #[test]
    fn memory_clipboard_and_png_encoder_produce_png_bytes() {
        let clip = MemoryClipboard::new(None);
        assert_eq!(clip.read_image().unwrap(), None);
        let png = encode_rgba_png(2, 2, &[255u8; 16]).unwrap();
        assert!(png.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]));
        clip.set_image(Some(png.clone()));
        assert_eq!(clip.read_image().unwrap(), Some(png));
    }
}
