//! Framing shared by the observed PatientData fragment schemas.

pub(crate) struct Reader<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) offset: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.offset)
    }

    pub(crate) fn take(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| format!("Geometry length overflow at offset {}", self.offset))?;
        let bytes = self.data.get(self.offset..end).ok_or_else(|| {
            format!(
                "Truncated geometry: need {count} bytes at offset {}",
                self.offset
            )
        })?;
        self.offset = end;
        Ok(bytes)
    }

    pub(crate) fn byte(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn zero(&mut self) -> Result<(), String> {
        let offset = self.offset;
        let value = self.byte()?;
        if value != 0 {
            return Err(format!(
                "Unknown geometry marker {value:#04x} at offset {offset}"
            ));
        }
        Ok(())
    }

    pub(crate) fn buffer(&mut self, count: usize) -> Result<&'a [u8], String> {
        let offset = self.offset;
        let expected_size = if count < 256 { count as u8 } else { 0 };
        let header = self.take(2)?;
        if header != [0, expected_size] {
            return Err(format!(
                "Unexpected buffer prefix {:02x?} for {count} bytes at offset {offset}",
                header
            ));
        }
        self.take(count)
    }

    pub(crate) fn u16(&mut self) -> Result<u16, String> {
        let bytes = self.buffer(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.buffer(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, String> {
        let bytes = self.buffer(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    pub(crate) fn count(&mut self, limit: usize, label: &str) -> Result<usize, String> {
        let count = self.u32()? as usize;
        if count > limit {
            return Err(format!(
                "Geometry {label} count {count} exceeds limit {limit} at offset {}",
                self.offset
            ));
        }
        Ok(count)
    }

    pub(crate) fn f64(&mut self) -> Result<f64, String> {
        let offset = self.offset;
        finite_f64(self.buffer(8)?, offset)
    }

    pub(crate) fn f32(&mut self) -> Result<f32, String> {
        let offset = self.offset;
        let bytes = self.buffer(4)?;
        let value = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if !value.is_finite() {
            return Err(format!("Non-finite geometry value at offset {offset}"));
        }
        Ok(value)
    }

    pub(crate) fn string(&mut self) -> Result<String, String> {
        let count = self.count(4096, "UTF-16 units")?;
        if count == 0 {
            return Ok(String::new());
        }
        let offset = self.offset;
        let units = self
            .buffer(count * 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .collect::<Vec<_>>();
        String::from_utf16(&units)
            .map_err(|error| format!("Invalid UTF-16 at offset {offset}: {error}"))
    }

    pub(crate) fn uid(&mut self) -> Result<String, String> {
        let offset = self.offset;
        let uid = self.string()?;
        if uid.len() > 64
            || !uid.contains('.')
            || !uid
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|value| value.is_ascii_digit()))
        {
            return Err(format!("Invalid geometry UID at offset {offset}"));
        }
        Ok(uid)
    }
}

pub(crate) fn finite_f64(bytes: &[u8], offset: usize) -> Result<f64, String> {
    let value = f64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    if !value.is_finite() {
        return Err(format!("Non-finite geometry value at offset {offset}"));
    }
    Ok(value)
}
