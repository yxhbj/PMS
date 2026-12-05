use std::collections::BTreeMap;
use std::fmt::Display;

use super::LoadedMonacoMachineArchive;

/// Adds an `anyhow`-style context message to a `Result` or `Option`.
pub(crate) trait ResultContext<T> {
    fn ctx(self, message: impl FnOnce() -> String) -> Result<T, String>;
}

impl<T, E: Display> ResultContext<T> for Result<T, E> {
    fn ctx(self, message: impl FnOnce() -> String) -> Result<T, String> {
        self.map_err(|error| format!("{}: {}", message(), error))
    }
}

impl<T> ResultContext<T> for Option<T> {
    fn ctx(self, message: impl FnOnce() -> String) -> Result<T, String> {
        self.ok_or_else(message)
    }
}

pub(super) fn require_suffix<'a>(
    archive: &'a LoadedMonacoMachineArchive,
    suffix: &str,
) -> Result<(&'a str, &'a [u8]), String> {
    let matches = archive
        .files
        .iter()
        .filter(|(path, _)| path.ends_with(suffix))
        .collect::<Vec<_>>();
    ensure!(
        matches.len() == 1,
        "Monaco archive requires exactly one member ending in {suffix}; found {}",
        matches.len()
    );
    Ok((matches[0].0.as_str(), matches[0].1.as_slice()))
}

pub(super) fn decode_text<'a>(path: &str, bytes: &'a [u8]) -> Result<&'a str, String> {
    std::str::from_utf8(bytes)
        .map_err(|error| format!("Monaco member is not UTF-8 text: {path}: {error}"))
}

pub(super) fn parse_numeric_tokens<'a>(
    lines: impl Iterator<Item = &'a str>,
    path: &str,
) -> Result<Vec<f64>, String> {
    let mut values = Vec::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Monaco text members may end with a label line (machine id or
        // spectrum label, e.g. "Elekta 6 MV w/OA"). Stop consuming numeric
        // tokens at the first line whose leading token is not a number; a
        // non-numeric token inside an otherwise numeric line still errors.
        let first_token = trimmed
            .split(|character: char| character == ',' || character.is_ascii_whitespace())
            .find(|token| !token.is_empty())
            .unwrap_or_default();
        if first_token.parse::<f64>().is_err() {
            break;
        }
        for token in
            trimmed.split(|character: char| character == ',' || character.is_ascii_whitespace())
        {
            if !token.is_empty() {
                values.push(parse_finite(token, path)?);
            }
        }
    }
    Ok(values)
}

pub(super) fn parse_finite(value: &str, path: &str) -> Result<f64, String> {
    let parsed = value.parse::<f64>().map_err(|error| {
        format!("Monaco member {path} contains invalid number '{value}': {error}")
    })?;
    ensure!(
        parsed.is_finite(),
        "Monaco member {path} contains a non-finite number"
    );
    Ok(parsed)
}

pub(super) fn finite_count(value: f64, path: &str) -> Result<usize, String> {
    ensure!(
        value >= 0.0 && value.fract() == 0.0 && value <= usize::MAX as f64,
        "Monaco member {path} contains an invalid count {value}"
    );
    Ok(value as usize)
}

pub(super) fn ensure_strictly_increasing(
    values: &[f64],
    path: &str,
    label: &str,
) -> Result<(), String> {
    ensure!(
        values.windows(2).all(|pair| pair[0] < pair[1]),
        "Monaco member {path} {label} must be strictly increasing"
    );
    Ok(())
}

pub(super) fn required_header<'a>(
    headers: &'a BTreeMap<String, String>,
    key: &str,
    path: &str,
) -> Result<&'a str, String> {
    headers
        .get(key)
        .map(String::as_str)
        .ctx(|| format!("Monaco member {path} requires header {key}"))
}

pub(super) fn scalar_parameter(
    parameters: &BTreeMap<String, Vec<f64>>,
    key: &str,
    path: &str,
) -> Result<f64, String> {
    let values = parameters
        .get(key)
        .ctx(|| format!("Monaco member {path} requires parameter {key}"))?;
    ensure!(
        values.len() == 1,
        "Monaco member {path} parameter {key} must be scalar"
    );
    Ok(values[0])
}

pub(super) fn single_metadata_value(
    metadata: &BTreeMap<String, Vec<f64>>,
    key: &str,
    path: &str,
) -> Result<f64, String> {
    let values = metadata
        .get(key)
        .ctx(|| format!("Monaco RPB member {path} requires metadata {key}"))?;
    ensure!(
        values.len() == 1,
        "Monaco RPB member {path} metadata {key} must be scalar"
    );
    Ok(values[0])
}

pub(super) fn parse_key_value(line: &str, expected_key: &str, path: &str) -> Result<f64, String> {
    let (key, value) = line
        .split_once('=')
        .ctx(|| format!("Monaco RPB member {path} has invalid line '{line}'"))?;
    ensure!(
        key == expected_key,
        "Monaco RPB member {path} expected {expected_key}, found {key}"
    );
    parse_finite(value, path)
}
