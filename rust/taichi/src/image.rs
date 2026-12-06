//! TaiChiPro image block decoding.
//!
//! An image payload is a zstd frame (preceded by a short fixed prefix) that
//! decompresses to a 42-byte header followed by two `rows * columns` arrays of
//! little-endian signed 16-bit integers. The first array is an auxiliary layer;
//! the second is the axial image in Hounsfield units, stored bottom-up relative
//! to the DICOM row order.

/// Bytes of block header before the two arrays.
pub const IMAGE_HEADER_BYTES: usize = 42;

/// One decoded image block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaichiImageBlock {
    pub header: Vec<u8>,
    pub rows: Option<usize>,
    pub columns: Option<usize>,
    /// Number of values in each of the two arrays.
    pub pixel_area: usize,
    /// Auxiliary layer.
    pub auxiliary: Vec<i16>,
    /// Axial image in Hounsfield units, stored bottom-up.
    pub image: Vec<i16>,
}

impl TaichiImageBlock {
    pub fn min_value(&self) -> Option<i16> {
        self.image.iter().copied().min()
    }

    pub fn max_value(&self) -> Option<i16> {
        self.image.iter().copied().max()
    }

    /// Returns the image rows in DICOM order (top row first).
    pub fn rows_top_down(&self) -> Vec<i16> {
        let Some(columns) = self.columns else {
            return self.image.clone();
        };
        if columns == 0 {
            return self.image.clone();
        }
        let mut out = Vec::with_capacity(self.image.len());
        for chunk in self.image.chunks_exact(columns).rev() {
            out.extend_from_slice(chunk);
        }
        out
    }

    /// FNV-1a over the little-endian pixel bytes in DICOM row order, so external
    /// tools can prove they decoded the same pixels.
    pub fn pixel_checksum(&self) -> u64 {
        let mut hash = FNV_OFFSET_BASIS;
        for value in self.rows_top_down() {
            for byte in value.to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(FNV_PRIME);
            }
        }
        hash
    }
}

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Decodes one image payload.
pub fn decode_image_payload(payload: &[u8]) -> Result<TaichiImageBlock, String> {
    let data = crate::container::decompress_payload(payload)?;
    if data.len() <= IMAGE_HEADER_BYTES {
        return Err(format!(
            "TaiChiPro image payload decompressed to {} bytes, which is too small for a header",
            data.len()
        ));
    }
    let remaining = data.len() - IMAGE_HEADER_BYTES;
    if !remaining.is_multiple_of(4) {
        return Err(format!(
            "TaiChiPro image payload has {} bytes after the header, which is not two int16 arrays",
            remaining
        ));
    }
    let pixel_area = remaining / 4;
    let split = IMAGE_HEADER_BYTES + pixel_area * 2;
    let auxiliary = read_i16_array(&data[IMAGE_HEADER_BYTES..split]);
    let image = read_i16_array(&data[split..]);
    let side = (pixel_area as f64).sqrt().round() as usize;
    let (rows, columns) = if side > 0 && side * side == pixel_area {
        (Some(side), Some(side))
    } else {
        (None, None)
    };
    Ok(TaichiImageBlock {
        header: data[..IMAGE_HEADER_BYTES].to_vec(),
        rows,
        columns,
        pixel_area,
        auxiliary,
        image,
    })
}

fn read_i16_array(bytes: &[u8]) -> Vec<i16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(header: [u8; IMAGE_HEADER_BYTES], auxiliary: &[i16], image: &[i16]) -> Vec<u8> {
        let mut data = header.to_vec();
        for value in auxiliary.iter().chain(image.iter()) {
            data.extend_from_slice(&value.to_le_bytes());
        }
        let mut framed = vec![0x2A, 0x00, 0x10, 0x00];
        framed.extend_from_slice(&zstd::stream::encode_all(&data[..], 3).unwrap());
        framed
    }

    #[test]
    fn decodes_two_arrays_and_square_geometry() {
        let header = [0u8; IMAGE_HEADER_BYTES];
        let auxiliary = [-32768i16, 0, 1, 2];
        let image = [-1024i16, -1000, -900, 1181];
        let decoded = decode_image_payload(&payload(header, &auxiliary, &image)).unwrap();
        assert_eq!(decoded.pixel_area, 4);
        assert_eq!(decoded.rows, Some(2));
        assert_eq!(decoded.columns, Some(2));
        assert_eq!(decoded.auxiliary, auxiliary.to_vec());
        assert_eq!(decoded.image, image.to_vec());
        assert_eq!(decoded.min_value(), Some(-1024));
        assert_eq!(decoded.max_value(), Some(1181));
    }

    #[test]
    fn reverses_rows_to_dicom_order() {
        let header = [0u8; IMAGE_HEADER_BYTES];
        // 2x2 image stored bottom-up: bottom row first.
        let image = [3i16, 4, 1, 2];
        let decoded = decode_image_payload(&payload(header, &[0i16; 4], &image)).unwrap();
        assert_eq!(decoded.rows_top_down(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn pixel_checksum_uses_dicom_row_order() {
        let header = [0u8; IMAGE_HEADER_BYTES];
        let stored_bottom_up = decode_image_payload(&payload(header, &[0i16; 4], &[3, 4, 1, 2]))
            .unwrap()
            .pixel_checksum();
        let already_top_down =
            decode_image_payload(&payload(header, &[0i16; 4], &[1, 2, 3, 4])).unwrap();
        let expected = {
            let mut hash = FNV_OFFSET_BASIS;
            for value in already_top_down.image.clone() {
                for byte in value.to_le_bytes() {
                    hash ^= u64::from(byte);
                    hash = hash.wrapping_mul(FNV_PRIME);
                }
            }
            hash
        };
        assert_eq!(stored_bottom_up, expected);
    }

    #[test]
    fn rejects_a_payload_without_a_zstd_frame() {
        assert!(decode_image_payload(&[0u8; 64])
            .unwrap_err()
            .contains("zstd"));
    }
}
