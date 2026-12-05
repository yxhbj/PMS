use super::*;
use std::io::{Cursor, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

struct Member<'a> {
    name: &'a [u8],
    flags: u16,
    extra: Vec<u8>,
    payload: &'a [u8],
}

fn member(name: &[u8], flags: u16) -> Member<'_> {
    Member {
        name,
        flags,
        extra: Vec::new(),
        payload: b"source payload",
    }
}

fn u16le(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn u32le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn archive(members: &[Member<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for member in members {
        let offset = out.len() as u32;
        u32le(&mut out, 0x04034b50);
        u16le(&mut out, 20);
        u16le(&mut out, member.flags);
        u16le(&mut out, 0);
        u32le(&mut out, 0);
        u32le(&mut out, crc32fast::hash(member.payload));
        u32le(&mut out, member.payload.len() as u32);
        u32le(&mut out, member.payload.len() as u32);
        u16le(&mut out, member.name.len() as u16);
        u16le(&mut out, member.extra.len() as u16);
        out.extend_from_slice(member.name);
        out.extend_from_slice(&member.extra);
        out.extend_from_slice(member.payload);

        u32le(&mut central, 0x02014b50);
        u16le(&mut central, 20);
        u16le(&mut central, 20);
        u16le(&mut central, member.flags);
        u16le(&mut central, 0);
        u32le(&mut central, 0);
        u32le(&mut central, crc32fast::hash(member.payload));
        u32le(&mut central, member.payload.len() as u32);
        u32le(&mut central, member.payload.len() as u32);
        u16le(&mut central, member.name.len() as u16);
        u16le(&mut central, member.extra.len() as u16);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u16le(&mut central, 0);
        u32le(&mut central, 0);
        u32le(&mut central, offset);
        central.extend_from_slice(member.name);
        central.extend_from_slice(&member.extra);
    }
    let offset = out.len() as u32;
    out.extend_from_slice(&central);
    u32le(&mut out, 0x06054b50);
    u32le(&mut out, 0);
    u16le(&mut out, members.len() as u16);
    u16le(&mut out, members.len() as u16);
    u32le(&mut out, central.len() as u32);
    u32le(&mut out, offset);
    u16le(&mut out, 0);
    out
}

fn unicode_path(raw: &[u8], unicode: &[u8]) -> Vec<u8> {
    let mut extra = Vec::new();
    u16le(&mut extra, 0x7075);
    u16le(&mut extra, (5 + unicode.len()) as u16);
    extra.push(1);
    u32le(&mut extra, crc32fast::hash(raw));
    extra.extend_from_slice(unicode);
    extra
}

fn read_name_payloads(bytes: Vec<u8>, names: &[&str]) {
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert_eq!(zip.len(), names.len());
    for (index, name) in names.iter().enumerate() {
        assert_eq!(zip.name_for_index(index).unwrap(), *name);
        assert_eq!(zip.index_for_name(name), Some(index));
        let mut data = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut data).unwrap();
        assert_eq!(data, b"source payload");
    }
}

#[test]
fn preserves_cp437_even_when_unflagged_bytes_are_valid_utf8() {
    read_name_payloads(
        archive(&[
            member(b"plain", 0),
            member(b"caf\x82.bin", 0),
            member("caf\u{e9}.bin".as_bytes(), 0),
        ]),
        &["plain", "caf\u{e9}.bin", "caf\u{251c}\u{2310}.bin"],
    );
}

#[test]
fn raw_byte_collision_does_not_override_distinct_decoded_names() {
    let raw = "caf\u{e9}.bin".as_bytes();
    let mut unflagged = member(raw, 0);
    unflagged.payload = b"cp437";
    let mut flagged = member(raw, 1 << 11);
    flagged.payload = b"utf8";
    let mut zip = ZipArchive::new(Cursor::new(archive(&[unflagged, flagged]))).unwrap();
    assert_eq!(zip.len(), 2);
    for (name, expected) in [
        ("caf\u{e9}.bin", "utf8"),
        ("caf\u{251c}\u{2310}.bin", "cp437"),
    ] {
        let mut payload = String::new();
        zip.by_name(name)
            .unwrap()
            .read_to_string(&mut payload)
            .unwrap();
        assert_eq!(payload, expected);
    }
}

#[test]
fn unicode_path_and_flagged_utf8_preserve_payload_lookup() {
    let raw = b"cafe.bin";
    let mut unicode = member(raw, 0);
    unicode.extra = unicode_path(raw, "caf\u{e9}.bin".as_bytes());
    read_name_payloads(
        archive(&[unicode, member("\u{8ba1}\u{5212}.xml".as_bytes(), 1 << 11)]),
        &["caf\u{e9}.bin", "\u{8ba1}\u{5212}.xml"],
    );
}

#[test]
fn invalid_names_fail_explicitly_instead_of_replacement_or_fallback() {
    let raw = b"cafe.bin";
    let valid = unicode_path(raw, "caf\u{e9}.bin".as_bytes());
    let mut bad_crc = valid.clone();
    bad_crc[5] ^= 1;
    let mut bad_version = valid.clone();
    bad_version[4] = 2;
    let mut repeated = valid.clone();
    repeated.extend_from_slice(&valid);
    for extra in [
        bad_crc,
        bad_version,
        repeated,
        unicode_path(raw, b"\x82.bin"),
    ] {
        let mut file = member(raw, 0);
        file.extra = extra;
        let result = ZipArchive::new(Cursor::new(archive(&[file])));
        assert!(matches!(result, Err(ZipError::Io(_))));
    }
    for name in [&b"\x82.bin"[..], b""] {
        assert!(ZipArchive::new(Cursor::new(archive(&[member(name, 1 << 11)]))).is_err());
    }
    assert!(ZipArchive::new(Cursor::new(archive(&[member(b"nul\0.bin", 0)]))).is_err());
    let mut conflicting = member(b"cafe.bin", 1 << 11);
    conflicting.extra = valid;
    assert!(ZipArchive::new(Cursor::new(archive(&[conflicting]))).is_err());
}

#[test]
fn rejects_raw_decoded_unicode_and_separator_collisions() {
    let decoded = "caf\u{251c}\u{2310}.bin";
    let mut unicode = member(b"other.bin", 0);
    unicode.extra = unicode_path(b"other.bin", b"same.bin");
    for members in [
        vec![member(b"same.bin", 0), member(b"same.bin", 0)],
        vec![
            member("caf\u{e9}.bin".as_bytes(), 0),
            member(decoded.as_bytes(), 1 << 11),
        ],
        vec![member(b"same.bin", 0), unicode],
        vec![
            member(b"folder/file.bin", 0),
            member(b"folder\\file.bin", 0),
        ],
    ] {
        let result = ZipArchive::new(Cursor::new(archive(&members)));
        assert!(matches!(result, Err(ZipError::Io(_))));
    }
}

#[test]
fn stored_deflated_and_zip64_payloads_use_the_library_decoder() {
    for compression in [CompressionMethod::Stored, CompressionMethod::Deflated] {
        for large_file in [false, true] {
            let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
            writer
                .start_file(
                    "\u{8ba1}\u{5212}.bin",
                    SimpleFileOptions::default()
                        .compression_method(compression)
                        .large_file(large_file),
                )
                .unwrap();
            writer.write_all(b"source payload").unwrap();
            let bytes = writer.finish().unwrap().into_inner();
            let mut prefixed = b"self-extracting-prefix".to_vec();
            prefixed.extend_from_slice(&bytes);
            read_name_payloads(prefixed, &["\u{8ba1}\u{5212}.bin"]);
            read_name_payloads(bytes, &["\u{8ba1}\u{5212}.bin"]);
        }
    }
}

#[test]
fn corrupted_payload_is_not_successfully_read() {
    let mut bytes = archive(&[member(b"dose.bin", 0)]);
    bytes[30 + b"dose.bin".len()] ^= 1;
    let mut zip = ZipArchive::new(Cursor::new(bytes)).unwrap();
    assert!(zip
        .by_name("dose.bin")
        .unwrap()
        .read_to_end(&mut Vec::new())
        .is_err());
}
