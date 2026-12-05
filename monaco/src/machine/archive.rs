use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};

use archive::ZipArchive;
use sha2::{Digest, Sha256};

use super::{
    portable_relative_path, sha256_bytes, to_hex, LoadedMonacoMachineArchive,
    MonacoMachineArchiveMember, MAX_ARCHIVE_UNCOMPRESSED_BYTES, MAX_MEMBER_BYTES,
};

pub(super) fn load_zip(path: &Path) -> Result<LoadedMonacoMachineArchive, String> {
    let file = File::open(path).map_err(|error| format!("open Monaco machine archive: {error}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|error| format!("parse Monaco ZIP archive: {error}"))?;
    let mut roots = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut members = Vec::with_capacity(archive.len());
    let mut files = BTreeMap::new();
    let mut total_uncompressed = 0_u64;

    for index in 0..archive.len() {
        let entry_name = archive
            .name_for_index(index)
            .map_err(|error| format!("decode Monaco ZIP member {index}: {error}"))?
            .to_owned();
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("read Monaco ZIP member: {error}"))?;
        // Windows producers (Explorer "Send to > Compressed folder",
        // Compress-Archive) store backslashes; normalise before validating so a
        // locally zipped machine folder still parses. Escaping paths stay
        // rejected.
        let normalized_name = entry_name.replace('\\', "/");
        let entry_path = Path::new(&normalized_name);
        ensure!(
            !normalized_name.starts_with('/')
                && entry_path
                    .components()
                    .all(|component| matches!(component, Component::Normal(_))),
            "Monaco ZIP contains a nonportable member path: {}",
            entry_name
        );
        let root = entry_path
            .components()
            .next()
            .and_then(|component| match component {
                Component::Normal(value) => value.to_str(),
                _ => None,
            })
            .ok_or_else(|| "Monaco ZIP member has no UTF-8 root directory".to_string())?;
        roots.insert(root.to_string());
        let member_path = normalized_name.trim_end_matches('/').to_string();
        ensure!(
            !member_path.is_empty(),
            "Monaco ZIP contains an empty member path: {}",
            entry_name
        );
        ensure!(
            seen.insert((member_path.clone(), entry.is_dir())),
            "Monaco ZIP contains a duplicate member: {}",
            entry_name
        );
        ensure!(
            entry.size() <= MAX_MEMBER_BYTES,
            "Monaco ZIP member exceeds the safety limit: {}",
            entry_name
        );
        total_uncompressed = total_uncompressed
            .checked_add(entry.size())
            .ok_or_else(|| "Monaco ZIP uncompressed byte count overflow".to_string())?;
        ensure!(
            total_uncompressed <= MAX_ARCHIVE_UNCOMPRESSED_BYTES,
            "Monaco ZIP exceeds the uncompressed safety limit"
        );
        let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
        entry
            .read_to_end(&mut bytes)
            .map_err(|error| format!("read Monaco ZIP member {entry_name}: {error}"))?;
        ensure!(
            bytes.len() as u64 == entry.size(),
            "Monaco ZIP member byte count changed while reading: {}",
            entry_name
        );
        let directory = entry.is_dir();
        members.push(MonacoMachineArchiveMember {
            path: if directory {
                format!("{member_path}/")
            } else {
                member_path.clone()
            },
            directory,
            byte_length: entry.size(),
            compressed_byte_length: entry.compressed_size(),
            crc32: entry.crc32(),
            content_sha256: sha256_bytes(&bytes),
        });
        if !directory {
            files.insert(member_path, bytes);
        }
    }

    ensure!(
        roots.len() == 1,
        "Monaco ZIP requires exactly one root directory; found {}",
        roots.len()
    );
    members.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(LoadedMonacoMachineArchive {
        root_directory: roots.into_iter().next().unwrap_or_default(),
        members,
        files,
    })
}

/// Loads one machine directory (`tele/<machine>/`) from an installation root or
/// a restored machine backup.
pub(super) fn load_directory(path: &Path) -> Result<LoadedMonacoMachineArchive, String> {
    let root_directory = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            format!(
                "Monaco machine directory has no UTF-8 name: {}",
                path.display()
            )
        })?
        .to_string();
    let mut members = Vec::new();
    let mut files = BTreeMap::new();
    let mut total_uncompressed = 0_u64;
    collect_directory_members(
        path,
        path,
        &root_directory,
        &mut members,
        &mut files,
        &mut total_uncompressed,
    )?;
    ensure!(
        !files.is_empty(),
        "Monaco machine directory contains no files: {}",
        path.display()
    );
    members.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(LoadedMonacoMachineArchive {
        root_directory,
        members,
        files,
    })
}

fn collect_directory_members(
    root: &Path,
    current: &Path,
    root_directory: &str,
    members: &mut Vec<MonacoMachineArchiveMember>,
    files: &mut BTreeMap<String, Vec<u8>>,
    total_uncompressed: &mut u64,
) -> Result<(), String> {
    let mut entries = fs::read_dir(current)
        .map_err(|error| {
            format!(
                "read Monaco machine directory {}: {error}",
                current.display()
            )
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("enumerate Monaco machine directory: {error}"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let entry_path = entry.path();
        let metadata = entry.metadata().map_err(|error| {
            format!(
                "stat Monaco machine member {}: {error}",
                entry_path.display()
            )
        })?;
        let relative = entry_path
            .strip_prefix(root)
            .map_err(|_| "Monaco machine member escaped its root".to_string())?;
        let member_path = format!("{root_directory}/{}", portable_relative_path(relative)?);
        if metadata.is_dir() {
            members.push(MonacoMachineArchiveMember {
                path: format!("{member_path}/"),
                directory: true,
                byte_length: 0,
                compressed_byte_length: 0,
                crc32: 0,
                content_sha256: String::new(),
            });
            collect_directory_members(
                root,
                &entry_path,
                root_directory,
                members,
                files,
                total_uncompressed,
            )?;
            continue;
        }
        ensure!(
            metadata.len() <= MAX_MEMBER_BYTES,
            "Monaco machine member exceeds the safety limit: {}",
            entry_path.display()
        );
        *total_uncompressed = total_uncompressed
            .checked_add(metadata.len())
            .ok_or_else(|| "Monaco machine byte count overflow".to_string())?;
        ensure!(
            *total_uncompressed <= MAX_ARCHIVE_UNCOMPRESSED_BYTES,
            "Monaco machine directory exceeds the safety limit"
        );
        let bytes = fs::read(&entry_path).map_err(|error| {
            format!(
                "read Monaco machine member {}: {error}",
                entry_path.display()
            )
        })?;
        let content_sha256 = sha256_bytes(&bytes);
        members.push(MonacoMachineArchiveMember {
            path: member_path.clone(),
            directory: false,
            byte_length: bytes.len() as u64,
            compressed_byte_length: bytes.len() as u64,
            crc32: crc32(&bytes),
            content_sha256,
        });
        files.insert(member_path, bytes);
    }
    Ok(())
}

pub(super) fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| format!("open file for SHA-256: {error}"))?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|error| format!("read file for SHA-256: {error}"))?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(to_hex(&hash.finalize()))
}

/// CRC-32 (IEEE 802.3), matching the value a ZIP writer stores for a member.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffff_u32;
    for byte in bytes {
        crc ^= *byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
