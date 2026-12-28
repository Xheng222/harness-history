//! Images embedded in thread files as base64.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::Result;

#[derive(Debug, Clone)]
pub struct Blob {
    pub media_type: String,
    pub bytes: Vec<u8>,
}

impl Blob {
    pub fn decode(media_type: &str, base64: &str) -> Result<Self> {
        Ok(Self {
            media_type: media_type.to_owned(),
            bytes: STANDARD.decode(base64.trim())?,
        })
    }

    /// Split a `data:image/png;base64,…` URL.
    pub fn split_data_url(url: &str) -> Option<(&str, &str)> {
        url.strip_prefix("data:")?.split_once(";base64,")
    }
}

/// Pixel size of a base64 image, read from its first bytes.
pub fn pixel_size(base64: &str) -> Option<(u32, u32)> {
    const HEADER: usize = 64 << 10;
    let base64 = base64.trim_start().as_bytes();
    let end = base64.len().min(HEADER) / 4 * 4;
    let bytes = STANDARD.decode(&base64[..end]).ok()?;
    let size = imagesize::blob_size(&bytes).ok()?;
    Some((size.width as u32, size.height as u32))
}

/// Pixel size of an image file on disk, read from its header.
pub fn file_pixel_size(path: &Path) -> Option<(u32, u32)> {
    let size = imagesize::size(path).ok()?;
    Some((size.width as u32, size.height as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn reads_the_size_from_the_header() {
        assert_eq!(pixel_size(PIXEL), Some((1, 1)));
        assert_eq!(pixel_size("not an image"), None);
    }

    #[test]
    fn reads_the_size_of_a_file_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("dot.png");
        let blob = Blob::decode("image/png", PIXEL).unwrap();
        std::fs::write(&png, &blob.bytes).unwrap();
        assert_eq!(file_pixel_size(&png), Some((1, 1)));

        let bad = dir.path().join("bad.txt");
        std::fs::write(&bad, b"not an image").unwrap();
        assert_eq!(file_pixel_size(&bad), None);
        assert_eq!(file_pixel_size(&dir.path().join("missing.png")), None);
    }

    #[test]
    fn splits_data_urls() {
        let url = format!("data:image/png;base64,{PIXEL}");
        let (media_type, data) = Blob::split_data_url(&url).unwrap();
        assert_eq!(Blob::decode(media_type, data).unwrap().bytes.len(), 70);
    }
}
