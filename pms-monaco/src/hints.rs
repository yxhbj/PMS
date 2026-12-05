//! Monaco plan/xlog hint parsing helpers.

use crate::parse::{parse_f64, parse_usize};

pub fn parse_hyp_structure_names(text: &str) -> Vec<String> {
    let mut names = Vec::<String>::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim() == "!VOIDEF" {
            for next in lines.by_ref() {
                let trimmed = next.trim();
                if let Some(name) = trimmed.strip_prefix("name=") {
                    names.push(name.trim().to_string());
                    break;
                }
                if trimmed == "!END" || trimmed.starts_with('!') {
                    break;
                }
            }
        }
    }
    names.sort();
    names.dedup();
    names
}

pub fn parse_xlog_segment_count(line: &str) -> Option<usize> {
    if let Some(rest) = line.split("Calculating ").nth(1) {
        if let Some(value) = rest.split(" segments").next().and_then(parse_usize) {
            return Some(value);
        }
    }
    if let Some(rest) = line.split("total of ").nth(1) {
        if let Some(value) = rest.split(" loaded segments").next().and_then(parse_usize) {
            return Some(value);
        }
    }
    None
}

pub fn first_number_after(line: &str, marker: &str) -> Option<f64> {
    let index = line.find(marker)?;
    line[index + marker.len()..]
        .split(|character: char| {
            !character.is_ascii_digit() && character != '.' && character != '-'
        })
        .filter(|value| !value.is_empty())
        .find_map(parse_f64)
}
