//! Reading of Pinnacle `ImageSet_*.img` binary pixel volumes.
//!
//! The `.img` file is an uncompressed volume stored one slice after another,
//! each slice row-major (x fastest). For 16-bit images the observed layout is
//! little-endian with values already in the DICOM stored range (i.e. HU+1000
//! for CT). Geometry is carried by the sibling `.header` file.

use std::path::Path;

use crate::header::{parse_image_info, ImageHeader, ImageInfoEntry};
use crate::{PinnacleError, Result};

/// A fully parsed image set: geometry header, per-slice DICOM records, and
/// raw pixel data.
pub struct ImageSet {
    pub header: ImageHeader,
    pub image_info: Vec<ImageInfoEntry>,
    /// Raw pixels, `header.z_dim * y_dim * x_dim` entries, row-major per slice.
    pub pixels: Vec<u16>,
}

impl ImageSet {
    /// Voxel count from the header dimensions.
    pub fn voxel_count(&self) -> usize {
        self.header.x_dim as usize * self.header.y_dim as usize * self.header.z_dim as usize
    }

    /// Pixel value at voxel `(i, j, k)` (column, row, slice).
    pub fn pixel(&self, i: u32, j: u32, k: u32) -> u16 {
        let nx = self.header.x_dim as usize;
        let ny = self.header.y_dim as usize;
        self.pixels[k as usize * nx * ny + j as usize * nx + i as usize]
    }

    /// DICOM z position (mm) for each slice index `k`.
    ///
    /// When the `ImageInfo` file carries one record per slice (the common
    /// case), its `TablePosition` values are exact and preferred; otherwise
    /// the header `z_start`/`z_pixdim` values are used as a fallback.
    pub fn dicom_z_positions_mm(&self) -> Vec<f64> {
        if self.image_info.len() == self.header.z_dim as usize {
            self.image_info
                .iter()
                .map(|entry| -entry.table_position * 10.0)
                .collect()
        } else {
            (0..self.header.z_dim)
                .map(|k| self.header.image_position_mm(k)[2])
                .collect()
        }
    }
}

/// Reads `ImageSet_{index}.header`, `ImageSet_{index}.ImageInfo` (optional)
/// and `ImageSet_{index}.img` from a patient directory.
pub fn read_image_set(patient_dir: &Path, index: usize) -> Result<ImageSet> {
    let header_path = patient_dir.join(format!("ImageSet_{index}.header"));
    let img_path = patient_dir.join(format!("ImageSet_{index}.img"));
    let info_path = patient_dir.join(format!("ImageSet_{index}.ImageInfo"));

    let header_text = read_text_lossy(&header_path)?;
    let header = ImageHeader::parse(&header_text);

    if header.x_dim == 0 || header.y_dim == 0 || header.z_dim == 0 {
        return Err(PinnacleError::Format(format!(
            "image header {} has zero dimensions",
            header_path.display()
        )));
    }

    let expected_bytes = header.voxel_count() * header.bytes_pix.max(1) as usize;
    let raw = std::fs::read(&img_path)
        .map_err(|error| PinnacleError::io("read image pixels", &img_path, error))?;
    if raw.len() != expected_bytes {
        return Err(PinnacleError::Format(format!(
            "image {} declares {} bytes but holds {}",
            img_path.display(),
            expected_bytes,
            raw.len()
        )));
    }

    let little_endian = header.little_endian();
    let pixels = decode_u16(&raw, little_endian);

    let image_info = if info_path.exists() {
        read_text_lossy(&info_path)
            .map(|text| parse_image_info(&text))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    Ok(ImageSet {
        header,
        image_info,
        pixels,
    })
}

fn decode_u16(bytes: &[u8], little_endian: bool) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let b = [pair[0], pair[1]];
            if little_endian {
                u16::from_le_bytes(b)
            } else {
                u16::from_be_bytes(b)
            }
        })
        .collect()
}

/// Reads a Pinnacle text file as bytes and decodes with lossy UTF-8, since
/// these files can carry a non-UTF-8 version marker inside their trailing
/// comment (e.g. `/* W\x89 */`).
pub(crate) fn read_text_lossy(path: &Path) -> Result<String> {
    let bytes =
        std::fs::read(path).map_err(|error| PinnacleError::io("read text file", path, error))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_text_with_non_utf8_version_marker() {
        let dir = std::env::temp_dir().join(format!("pms-pinnacle-text-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ImageSet_0.ImageInfo");
        let bytes = b"ImageInfo ={\n  TablePosition = 27.6;\n};\n\n/* W\x89 */\n".to_vec();
        std::fs::write(&path, &bytes).unwrap();
        let text = read_text_lossy(&path).unwrap();
        assert!(text.contains("TablePosition"));
        assert!(!parse_image_info(&text).is_empty());
        // Ensure the invalid byte was replaced, not discarded as an error.
        assert!(text.contains('\u{FFFD}'));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
