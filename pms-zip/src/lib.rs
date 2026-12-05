//! ZIP names retain the pre-upgrade CP437 convention unless UTF-8 is declared.
//! Invalid or ambiguous names are errors, never replacement text or overwrites.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Seek, SeekFrom};

use codepage_437::{BorrowFromCp437, CP437_CONTROL};
use zip::read::{Config, OwnedZipFileEntry, ZipFile};
use zip::result::{ZipError, ZipResult};
use zip::unstable::read::ZipIterable;
use zip::ZipReadOptions;

pub struct ZipArchive<R> {
    reader: R,
    entries: Vec<OwnedZipFileEntry>,
    names: Vec<String>,
    indices: BTreeMap<String, usize>,
}

impl<R: Read + Seek> ZipArchive<R> {
    pub fn new(mut reader: R) -> ZipResult<Self> {
        let mut archive = ZipIterable::try_new(&mut reader, Config::default())?;
        let mut names = Vec::new();
        let mut entries = Vec::new();
        let mut indices = BTreeMap::new();
        let mut portable_names = BTreeSet::new();
        let files = archive.files()?;
        while let Some(entry) = files.next() {
            let index = entries.len();
            let entry =
                entry.map_err(|error| name_error(format!("ZIP member {index}: {error}")))?;
            // name_raw() may already have been replaced by a Unicode Path field.
            // Read only naming fields at offsets validated by the ZIP library.
            let name = read_central_name(files.reader_mut(), entry.central_header_start())
                .map_err(|error| name_error(format!("ZIP member {index}: {error}")))?;
            if !portable_names.insert(name.replace('\\', "/")) {
                return Err(name_error(format!(
                    "ZIP member {index}: duplicate decoded member name"
                )));
            }
            indices.insert(name.clone(), index);
            names.push(name);
            entries.push(entry.into());
        }
        Ok(Self {
            reader,
            entries,
            names,
            indices,
        })
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    pub fn name_for_index(&self, index: usize) -> ZipResult<&str> {
        self.names
            .get(index)
            .map(String::as_str)
            .ok_or(ZipError::FileNotFound)
    }

    pub fn index_for_name(&self, name: &str) -> Option<usize> {
        self.indices.get(name).copied()
    }

    pub fn by_name(&mut self, name: &str) -> ZipResult<ZipFile<'_, R>> {
        let index = self.index_for_name(name).ok_or(ZipError::FileNotFound)?;
        self.by_index(index)
    }

    /// Reads payloads with the upstream decoder. Use `name_for_index` for names,
    /// not the upstream `ZipFile::name` heuristic.
    pub fn by_index(&mut self, index: usize) -> ZipResult<ZipFile<'_, R>> {
        self.entries
            .get(index)
            .ok_or(ZipError::FileNotFound)?
            .as_ref()
            .with_reader(&mut self.reader, ZipReadOptions::default())
    }
}

fn name_error(message: impl Into<String>) -> ZipError {
    // Probes treat InvalidArchive as "not this format". A recognized ZIP with
    // invalid member names must instead surface a diagnostic to the caller.
    ZipError::Io(io::Error::new(io::ErrorKind::InvalidData, message.into()))
}

fn read_central_name(reader: &mut (impl Read + Seek), offset: u64) -> ZipResult<String> {
    reader.seek(SeekFrom::Start(offset))?;
    let mut header = [0_u8; 46];
    reader.read_exact(&mut header)?;
    if &header[..4] != b"PK\x01\x02" {
        return Err(name_error("invalid central directory header"));
    }
    let flags = u16::from_le_bytes([header[8], header[9]]);
    let name_len = u16::from_le_bytes([header[28], header[29]]) as usize;
    let extra_len = u16::from_le_bytes([header[30], header[31]]) as usize;
    let mut raw = vec![0; name_len];
    let mut extra = vec![0; extra_len];
    reader.read_exact(&mut raw)?;
    reader.read_exact(&mut extra)?;
    decode_name(&raw, flags, &extra)
}

fn decode_name(raw: &[u8], flags: u16, mut extra: &[u8]) -> ZipResult<String> {
    let utf8 = flags & (1 << 11) != 0;
    let base: Cow<'_, str> = if utf8 {
        Cow::Borrowed(
            std::str::from_utf8(raw).map_err(|_| name_error("invalid flagged UTF-8 name"))?,
        )
    } else {
        Cow::borrow_from_cp437(raw, &CP437_CONTROL)
    };
    let mut unicode_name = None;
    while !extra.is_empty() {
        if extra.len() < 4 {
            return Err(name_error("truncated ZIP extra field header"));
        }
        let id = u16::from_le_bytes([extra[0], extra[1]]);
        let len = u16::from_le_bytes([extra[2], extra[3]]) as usize;
        let data = extra
            .get(4..4 + len)
            .ok_or_else(|| name_error("truncated ZIP extra field"))?;
        if id == 0x7075 {
            if unicode_name.is_some() {
                return Err(name_error("multiple Unicode Path fields"));
            }
            if data.len() < 5 || data[0] != 1 {
                return Err(name_error("invalid or unsupported Unicode Path field"));
            }
            let crc = u32::from_le_bytes([data[1], data[2], data[3], data[4]]);
            if crc != crc32fast::hash(raw) {
                return Err(name_error("Unicode Path checksum mismatch"));
            }
            let name = std::str::from_utf8(&data[5..])
                .map_err(|_| name_error("invalid Unicode Path UTF-8"))?;
            if utf8 && name != base {
                return Err(name_error("Unicode Path conflicts with flagged UTF-8 name"));
            }
            unicode_name = Some(name);
        }
        extra = &extra[4 + len..];
    }
    let name = unicode_name
        .map(str::to_owned)
        .unwrap_or_else(|| base.into_owned());
    if name.is_empty() || name.contains('\0') {
        return Err(name_error("empty ZIP member name or embedded NUL"));
    }
    Ok(name)
}

#[cfg(test)]
mod tests;
