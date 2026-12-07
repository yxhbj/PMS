use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Mirror the JS layer's `normalizedInputIdentity` (path.resolve + Windows
/// lowercasing). The app passes absolute archive paths, so resolve is the
/// identity transform; we still absolutize relative input for safety.
pub fn normalized_input_identity(input_path: &str) -> String {
    let resolved = if Path::new(input_path).is_absolute() {
        input_path.to_string()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(input_path).to_string_lossy().into_owned())
            .unwrap_or_else(|_| input_path.to_string())
    };
    if cfg!(windows) {
        resolved.to_lowercase()
    } else {
        resolved
    }
}

/// Mirror the JS layer's `safeOutputStem`: basename, replace illegal
/// characters with `_`, trim trailing spaces/dots, truncate to 96 chars,
/// fall back to "tps" when empty.
pub fn safe_output_stem(input_path: &str) -> String {
    let stem = Path::new(input_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tps".to_string());
    let invalid = "<>:\"/\\|?*";
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if (c as u32) < 32 || invalid.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = sanitized.trim_end_matches([' ', '.']).to_string();
    let short: String = trimmed.chars().take(96).collect();
    if short.is_empty() {
        "tps".to_string()
    } else {
        short
    }
}

/// Mirror the JS layer's `buildTpsConversionOutputDir`. The digest input must
/// match `JSON.stringify([identity, selection])` exactly (including escaping),
/// which is what `serde_json::to_string` produces.
///
/// A selection key may be `<label>::<unique identity>`: the label keeps the
/// directory readable, while the whole identity keeps the digest unique when two
/// patients share a folder name.
pub fn build_tps_conversion_output_dir(
    output_root: &str,
    input_path: &str,
    selection_key: &str,
) -> PathBuf {
    let identity = normalized_input_identity(input_path);
    let selection = String::from(selection_key).trim().to_string();
    let (selection_label, selection_identity) = match selection.find("::") {
        Some(index) => (&selection[..index], selection.as_str()),
        None => (selection.as_str(), selection.as_str()),
    };
    let digest_input =
        serde_json::to_string(&[identity, selection_identity.to_string()]).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(digest_input.as_bytes());
    let digest_hex: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let digest12 = &digest_hex[..12];
    let selection_stem = if selection_label.is_empty() {
        String::new()
    } else {
        format!("-{}", safe_output_stem(selection_label))
    };
    Path::new(output_root).join(format!(
        "{}{}-{}_out",
        safe_output_stem(input_path),
        selection_stem,
        digest12
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn matches_js_reference_outputs() {
        let cases = [
            (
                "G:\\SRSS\\TPSBackup2019b\\20191030_2.5.tar",
                "Zhao_Yi_Ping-1030889-8439",
                "20191030_2.5.tar-Zhao_Yi_Ping-1030889-8439-4db5475d86f5_out",
            ),
            (
                "G:\\SRSS\\TPSBackup2019b\\20191030_2.5.tar",
                "Zhao_Zhi_Min-4283163-8358",
                "20191030_2.5.tar-Zhao_Zhi_Min-4283163-8358-b0b00c6fe2b0_out",
            ),
            (
                "G:\\SRSS\\TPSBackup\\2012\\new_rtp_2012-1_2012-6.1.tar",
                "Institution_12/Mount_0/Patient_2913",
                "new_rtp_2012-1_2012-6.1.tar-Patient_2913-b65e64224e1e_out",
            ),
            (
                "G:\\SRSS\\TPSBackup\\2012\\new_rtp_2012-1_2012-6.1.tar",
                "",
                "new_rtp_2012-1_2012-6.1.tar-ca3e9cbb2cd6_out",
            ),
        ];
        for (input, selection, expected_stem) in cases {
            let out = build_tps_conversion_output_dir("D:\\SRSS", input, selection);
            let file_name = out.file_name().unwrap().to_string_lossy().into_owned();
            assert_eq!(
                file_name, expected_stem,
                "input={input} selection={selection}"
            );
        }
    }

    #[test]
    fn keeps_the_label_readable_while_the_identity_keeps_the_digest_unique() {
        let (output_root, input) = if cfg!(windows) {
            ("D:\\SRSS", "D:\\SRSS\\sample.tar")
        } else {
            ("/data/SRSS", "/data/SRSS/sample.tar")
        };
        let first = build_tps_conversion_output_dir(
            output_root,
            input,
            "Alice-123-49::Institution_2/Mount_0/Patient_49",
        );
        let second = build_tps_conversion_output_dir(
            output_root,
            input,
            "Alice-123-49::Institution_12/Mount_0/Patient_49",
        );
        let first_name = first.file_name().unwrap().to_string_lossy().into_owned();
        let second_name = second.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            first_name.starts_with("sample.tar-Alice-123-49-"),
            "got {first_name}"
        );
        assert!(
            second_name.starts_with("sample.tar-Alice-123-49-"),
            "got {second_name}"
        );
        assert_ne!(
            first_name, second_name,
            "the identity must keep equal labels apart"
        );
        assert!(
            !first_name.contains("Institution"),
            "the path must not leak into the directory name"
        );
    }
}
