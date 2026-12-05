use super::common::{
    decode_text, ensure_strictly_increasing, finite_count, parse_finite, parse_numeric_tokens,
    require_suffix, ResultContext,
};
use super::{
    LoadedMonacoMachineArchive, MonacoDepthDoseCurve, MonacoOutputFactorTable, MonacoProfileCurve,
    MonacoProfileSet, DEPTH_DOSE_FORMAT, OUTPUT_FACTOR_FORMAT, PROFILE_FORMAT,
};

pub(super) fn parse_all_depth_dose(
    archive: &LoadedMonacoMachineArchive,
) -> Result<Vec<MonacoDepthDoseCurve>, String> {
    let prefix = format!("{}/meas/pr", archive.root_directory);
    archive
        .files
        .iter()
        .filter(|(path, _)| path.starts_with(&prefix))
        .map(|(path, bytes)| parse_depth_dose(path, decode_text(path, bytes)?))
        .collect()
}

pub(super) fn parse_all_profiles(
    archive: &LoadedMonacoMachineArchive,
) -> Result<Vec<MonacoProfileSet>, String> {
    let prefix = format!("{}/meas/oc", archive.root_directory);
    archive
        .files
        .iter()
        .filter(|(path, _)| path.starts_with(&prefix))
        .map(|(path, bytes)| parse_profile(path, decode_text(path, bytes)?))
        .collect()
}

fn parse_depth_dose(path: &str, text: &str) -> Result<MonacoDepthDoseCurve, String> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(DEPTH_DOSE_FORMAT),
        "Monaco depth-dose member {path} has an unsupported format marker"
    );
    let values = parse_numeric_tokens(lines, path)?;
    ensure!(
        !values.is_empty(),
        "Monaco depth-dose member {path} is empty"
    );
    let count = finite_count(values[0], path)?;
    let expected = 2_usize
        .checked_add(
            count
                .checked_mul(2)
                .ctx(|| "depth-dose shape overflow".to_string())?,
        )
        .ctx(|| "depth-dose shape overflow".to_string())?;
    ensure!(
        values.len() == expected,
        "Monaco depth-dose member {path} declares {count} points but contains {} numeric values after its marker; expected {expected}",
        values.len()
    );
    let axis_native = values[1..1 + count].to_vec();
    let dose_native = values[1 + count..1 + count * 2].to_vec();
    validate_curve(&axis_native, &dose_native, path)?;
    let parameters = parse_depth_dose_filename(path)?;
    Ok(MonacoDepthDoseCurve {
        member_path: path.to_string(),
        format_marker: DEPTH_DOSE_FORMAT.to_string(),
        ssd_native: parameters[0],
        field_x_native: parameters[1],
        field_y_native: parameters[2],
        axis_native,
        dose_native,
        trailer_native: values[expected - 1],
    })
}

fn parse_profile(path: &str, text: &str) -> Result<MonacoProfileSet, String> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(PROFILE_FORMAT),
        "Monaco profile member {path} has an unsupported format marker"
    );
    let values = parse_numeric_tokens(lines, path)?;
    ensure!(!values.is_empty(), "Monaco profile member {path} is empty");
    let depth_count = finite_count(values[0], path)?;
    ensure!(
        values.len() > depth_count + 2,
        "Monaco profile member {path} is truncated"
    );
    let depths = &values[1..1 + depth_count];
    ensure_strictly_increasing(depths, path, "profile depths")?;
    let mut cursor = 1 + depth_count;
    let mut curves = Vec::with_capacity(depth_count);
    for depth in depths {
        let count = finite_count(
            *values
                .get(cursor)
                .ctx(|| format!("Monaco profile member {path} is missing point count"))?,
            path,
        )?;
        cursor += 1;
        let axis_end = cursor
            .checked_add(count)
            .ctx(|| "Monaco profile axis shape overflow".to_string())?;
        let dose_end = axis_end
            .checked_add(count)
            .ctx(|| "Monaco profile dose shape overflow".to_string())?;
        ensure!(
            dose_end <= values.len(),
            "Monaco profile member {path} is truncated inside a curve"
        );
        let axis_native = values[cursor..axis_end].to_vec();
        let dose_native = values[axis_end..dose_end].to_vec();
        validate_curve(&axis_native, &dose_native, path)?;
        curves.push(MonacoProfileCurve {
            depth_native: *depth,
            axis_native,
            dose_native,
        });
        cursor = dose_end;
    }
    ensure!(
        values.len() == cursor + 1,
        "Monaco profile member {path} must contain exactly one trailing numeric field; found {} extra values",
        values.len().saturating_sub(cursor)
    );
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let (profile_geometry, prefix) = if file_name.starts_with("ocrr.") {
        ("orthogonal", "ocrr")
    } else if file_name.starts_with("ocdr.") {
        ("diagonal", "ocdr")
    } else {
        bail!("Monaco profile member has an unsupported filename: {path}")
    };
    let parameters = parse_measurement_filename(path, prefix, 4)?;
    Ok(MonacoProfileSet {
        member_path: path.to_string(),
        format_marker: PROFILE_FORMAT.to_string(),
        profile_geometry: profile_geometry.to_string(),
        ssd_native: parameters[0],
        orientation_code_native: parameters[1],
        field_x_native: parameters[2],
        field_y_native: parameters[3],
        curves,
        trailer_native: values[cursor],
    })
}

pub(super) fn parse_output_factors(
    archive: &LoadedMonacoMachineArchive,
) -> Result<MonacoOutputFactorTable, String> {
    let (path, bytes) = require_suffix(archive, "/op")?;
    let text = decode_text(path, bytes)?;
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some(OUTPUT_FACTOR_FORMAT),
        "Monaco output-factor member {path} has an unsupported format marker"
    );
    let values = parse_numeric_tokens(lines, path)?;
    let count = finite_count(
        *values
            .first()
            .ctx(|| "Monaco output-factor table is empty".to_string())?,
        path,
    )?;
    ensure!(
        values.len() > count * 2,
        "Monaco output-factor member {path} is truncated"
    );
    let coordinates_native = values[1..1 + count].to_vec();
    let relative_output_factors = values[1 + count..1 + count * 2].to_vec();
    ensure_strictly_increasing(&coordinates_native, path, "output-factor coordinates")?;
    ensure!(
        relative_output_factors
            .iter()
            .all(|value| value.is_finite() && *value > 0.0),
        "Monaco output-factor member {path} contains a nonpositive factor"
    );
    Ok(MonacoOutputFactorTable {
        member_path: path.to_string(),
        format_marker: OUTPUT_FACTOR_FORMAT.to_string(),
        coordinate_unit_status:
            "monaco-native-coordinate-not-relabelled-without-format-documentation".to_string(),
        coordinates_native,
        relative_output_factors,
        trailer_native: values[1 + count * 2..].to_vec(),
    })
}

fn parse_measurement_filename(
    path: &str,
    prefix: &str,
    parameter_count: usize,
) -> Result<Vec<f64>, String> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let parts = file_name.split('.').collect::<Vec<_>>();
    ensure!(
        parts.len() == parameter_count + 1 && parts[0] == prefix,
        "Monaco measurement member has an unsupported filename: {path}"
    );
    parts[1..]
        .iter()
        .map(|value| parse_finite(value, path))
        .collect()
}

fn parse_depth_dose_filename(path: &str) -> Result<Vec<f64>, String> {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let parts = file_name.split('.').collect::<Vec<_>>();
    ensure!(
        parts.len() == 3 && parts[0].starts_with("pr") && parts[0].len() > 2,
        "Monaco depth-dose member has an unsupported filename: {path}"
    );
    [parts[0].trim_start_matches("pr"), parts[1], parts[2]]
        .iter()
        .map(|value| parse_finite(value, path))
        .collect()
}

fn validate_curve(axis: &[f64], dose: &[f64], path: &str) -> Result<(), String> {
    ensure!(
        !axis.is_empty() && axis.len() == dose.len(),
        "Monaco curve member {path} has inconsistent arrays"
    );
    ensure_strictly_increasing(axis, path, "curve axis")?;
    ensure!(
        dose.iter().all(|value| value.is_finite() && *value >= 0.0),
        "Monaco curve member {path} contains a negative dose value"
    );
    Ok(())
}
