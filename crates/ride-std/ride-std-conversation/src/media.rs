//! Reading media bytes off disk. The names and magic numbers live in
//! `ride-std-core`; this is the workspace-side file access, moved home in a
//! later step.
use ride_std_core::error::RideError;
use ride_std_core::media::{MAX_MEDIA_BYTES, MAX_VIDEO_BYTES, media_type};
use std::path::Path;

pub async fn read_file(path: &Path) -> Result<(Vec<u8>, &'static str), RideError> {
    let meta = std::fs::metadata(path)?;
    let head = read_head(path).await?;
    let media_type = media_type(&head).ok_or_else(|| RideError::Usage {
        usage: "media must be an image or a video".into(),
    })?;
    let limit = if media_type.starts_with("video/") {
        MAX_VIDEO_BYTES
    } else {
        MAX_MEDIA_BYTES
    };
    if meta.len() > limit as u64 {
        return Err(RideError::Usage {
            usage: format!("a media file is at most {limit} bytes"),
        });
    }
    let bytes = std::fs::read(path)?;
    Ok((bytes, media_type))
}

pub async fn read_head(path: &Path) -> Result<Vec<u8>, RideError> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut head = vec![0u8; 256];
    let read = file.read(&mut head)?;
    head.truncate(read);
    Ok(head)
}
