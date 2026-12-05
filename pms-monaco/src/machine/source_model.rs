use std::collections::BTreeMap;

use super::common::{
    decode_text, ensure_strictly_increasing, finite_count, parse_finite, parse_numeric_tokens,
    required_header, scalar_parameter, ResultContext,
};
use super::{
    LoadedMonacoMachineArchive, MonacoMlcGeometry, MonacoSpectrum, MonacoXvmcSourcePrior,
    SPECTRUM_FORMAT, XVMC_FORMAT,
};

pub(super) fn parse_xvmc_source_prior(
    archive: &LoadedMonacoMachineArchive,
) -> Result<MonacoXvmcSourcePrior, String> {
    let (path, bytes) = super::common::require_suffix(archive, "/XVMC/linac.bdt")?;
    let text = decode_text(path, bytes)?;
    let lines = text.lines().map(str::trim).collect::<Vec<_>>();
    ensure!(
        lines.first().copied() == Some(XVMC_FORMAT),
        "Monaco XVMC member {path} has an unsupported format marker"
    );
    let mut headers = BTreeMap::new();
    let mut parameters = BTreeMap::new();
    let mut inside_parameters = false;
    let mut saw_entry = false;
    for line in lines.iter().skip(1) {
        match *line {
            "BASE-DATA-ENTRY" => saw_entry = true,
            "BEGIN-PARAMETERS" => inside_parameters = true,
            "END-PARAMETERS" => inside_parameters = false,
            "" => {}
            value => {
                let (key, raw_value) = value.split_once(':').ctx(|| {
                    format!("Monaco XVMC member {path} contains an invalid line: {value}")
                })?;
                let key = key.trim().to_string();
                let raw_value = raw_value.trim();
                if inside_parameters {
                    ensure!(
                        !parameters.contains_key(&key),
                        "Monaco XVMC member {path} repeats parameter {key}"
                    );
                    let native_values = raw_value
                        .split_ascii_whitespace()
                        .map(|token| parse_finite(token, path))
                        .collect::<Result<Vec<_>, String>>()?;
                    ensure!(
                        !native_values.is_empty(),
                        "Monaco XVMC member {path} parameter {key} is empty"
                    );
                    parameters.insert(key, native_values);
                } else {
                    ensure!(
                        headers.insert(key.clone(), raw_value.to_string()).is_none(),
                        "Monaco XVMC member {path} repeats header {key}"
                    );
                }
            }
        }
    }
    ensure!(
        saw_entry && !inside_parameters,
        "Monaco XVMC member {path} has an incomplete parameter block"
    );
    let base_data_file_version = required_header(&headers, "BASE-DATA-FILE-VERSION", path)?;
    ensure!(
        base_data_file_version == "1.6",
        "Monaco XVMC member {path} uses unsupported base-data version {base_data_file_version}"
    );
    let particle_type = required_header(&headers, "PARTICLE-TYPE", path)?.to_string();
    let nominal_energy_native =
        parse_finite(required_header(&headers, "NOMINAL-ENERGY", path)?, path)?;
    let beam_model_id = required_header(&headers, "BEAM-MODEL-ID", path)?
        .parse::<u32>()
        .ctx(|| format!("Monaco XVMC member {path} has invalid BEAM-MODEL-ID"))?;
    for required in [
        "PRIMARY-PHOTONS",
        "PRIMARY-SIGMA",
        "SCATTER-DIST",
        "SCATTER-SIGMA",
        "NORM-VALUE",
        "GY/MU-DMAX",
        "ENERGY-MIN",
        "ENERGY-MAX",
        "B-VALUE",
        "A-VALUE",
        "Z-VALUE",
        "CHARGED-PARTICLES",
        "CHARGED-DIST",
        "CHARGED-RADIUS",
        "CHARGED-E-MEAN",
        "CHARGED-E-MAX",
        "OAS-UNIT",
        "OAS-PROFILE",
        "COMMONSCOREPLANE",
        "MAX-FIELD-RADIUS",
    ] {
        ensure!(
            parameters.contains_key(required),
            "Monaco XVMC member {path} is missing parameter {required}"
        );
    }
    ensure!(
        scalar_parameter(&parameters, "ENERGY-MIN", path)?
            < scalar_parameter(&parameters, "ENERGY-MAX", path)?,
        "Monaco XVMC member {path} has an invalid energy range"
    );
    for fraction in ["PRIMARY-PHOTONS", "CHARGED-PARTICLES"] {
        ensure!(
            (0.0..=1.0).contains(&scalar_parameter(&parameters, fraction, path)?),
            "Monaco XVMC member {path} parameter {fraction} is outside 0..=1"
        );
    }
    ensure!(
        parameters["OAS-PROFILE"].len() >= 2,
        "Monaco XVMC member {path} OAS-PROFILE is too short"
    );
    Ok(MonacoXvmcSourcePrior {
        member_path: path.to_string(),
        format_marker: XVMC_FORMAT.to_string(),
        base_data_file_version: base_data_file_version.to_string(),
        particle_type,
        nominal_energy_native,
        beam_model_id,
        parameters,
        parameter_unit_status:
            "native-monaco-values-preserved-units-and-sampling-equations-not-declared-in-archive"
                .to_string(),
        classification: "monaco-xvmc-commissioned-virtual-source-prior.v1".to_string(),
        executable_gemini_source: false,
        particle_phase_space: false,
        missing_execution_requirements: vec![
            "documented XVMC sampling equations".to_string(),
            "source-surface geometry and coordinate convention".to_string(),
            "particle-level energy-position-direction-type-weight records".to_string(),
            "history identifiers and independent-history count".to_string(),
            "component ownership across jaws MLC accessories and patient".to_string(),
        ],
    })
}

pub(super) fn parse_mlc_geometry(
    archive: &LoadedMonacoMachineArchive,
) -> Result<MonacoMlcGeometry, String> {
    let (path, bytes) = super::common::require_suffix(archive, "/MlcGeometry.xml")?;
    let text = decode_text(path, bytes)?;
    parse_mlc_geometry_text(path, text)
}

/// Parses `MlcGeometry.xml` on its own, so callers that only need machine
/// evidence (for example the jaw-plane model) do not have to provide the full
/// measured-data set.
pub fn parse_mlc_geometry_text(path: &str, text: &str) -> Result<MonacoMlcGeometry, String> {
    let document = roxmltree::Document::parse(text)
        .map_err(|error| format!("parse Monaco MLC XML member {path}: {error}"))?;
    let root = document.root_element();
    if let Some(namespace) = root.tag_name().namespace() {
        ensure!(
            namespace == "Infrastructure.Persistence.Xml.dll",
            "Monaco MLC XML member {path} has an unsupported namespace URI"
        );
    }
    let metadata = find_descendant(root, "Metadata")
        .ctx(|| format!("Monaco MLC XML member {path} requires Metadata"))?;
    let version = find_descendant(metadata, "Version")
        .and_then(|node| node.text())
        .and_then(|text| text.trim().parse::<u32>().ok())
        .ctx(|| format!("Monaco MLC XML member {path} has an invalid format version"))?;
    ensure!(
        version > 0,
        "Monaco MLC XML member {path} has invalid format version"
    );
    let data = find_descendant(root, "MlcGeometryData")
        .ctx(|| format!("Monaco MLC XML member {path} requires MlcGeometryData"))?;

    let mlc_type = find_descendant(data, "Type")
        .and_then(|node| node.text())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
        .ctx(|| format!("Monaco MLC XML member {path} requires Type"))?;
    let mut native_parameters = BTreeMap::new();
    for key in [
        "LeafGap",
        "LeafTransmission",
        "LeafGrooveWidth",
        "TJawTransmission",
        "PJawTransmission",
        "InterLeafLeakage",
        "LeafTipLeakage",
        "TJawTipLeakage",
        "PJawTipLeakage",
        "TJawPlanePosition",
        "PJawPlanePosition",
        "TJawBackscatter",
        "PJawBackscatter",
        "LeafOffset",
    ] {
        let raw = find_descendant(data, key)
            .and_then(|node| node.text())
            .ctx(|| format!("Monaco MLC XML member {path} requires {key}"))?;
        let value = parse_finite(raw.trim(), path)?;
        ensure!(
            value.is_finite(),
            "Monaco MLC XML member {path} contains non-finite {key}"
        );
        native_parameters.insert(key.to_string(), value.to_string());
    }
    let checksum = find_descendant(data, "CheckSum")
        .and_then(|node| node.text())
        .ctx(|| format!("Monaco MLC XML member {path} requires CheckSum"))?;
    let checksum = parse_finite(checksum.trim(), path)?;
    native_parameters.insert("CheckSum".to_string(), checksum.to_string());
    Ok(MonacoMlcGeometry {
        member_path: path.to_string(),
        format_version: version,
        mlc_type,
        native_parameters,
        parameter_unit_status:
            "native-monaco-values-preserved-units-not-relabelled-without-format-documentation"
                .to_string(),
    })
}

pub(super) fn parse_spectrum(
    archive: &LoadedMonacoMachineArchive,
) -> Result<Option<MonacoSpectrum>, String> {
    let members = archive
        .files
        .keys()
        .filter(|path| path.ends_with("/spectrum"))
        .cloned()
        .collect::<Vec<_>>();
    ensure!(
        members.len() <= 1,
        "Monaco archive requires at most one member ending in /spectrum; found {}",
        members.len()
    );
    let Some(path) = members.into_iter().next() else {
        return Ok(None);
    };
    let bytes = archive
        .files
        .get(&path)
        .ctx(|| "Monaco spectrum member disappeared while parsing".to_string())?;
    let text = decode_text(&path, bytes)?;
    let mut lines = text.lines().map(str::trim);
    ensure!(
        lines.next() == Some(SPECTRUM_FORMAT),
        "Monaco spectrum member {path} has an unsupported format marker"
    );
    let component_count = finite_count(
        parse_finite(
            lines
                .next()
                .ctx(|| format!("Monaco spectrum member {path} is missing component count"))?,
            &path,
        )?,
        &path,
    )?;
    let native_parameter_line = lines.next().unwrap_or_default().to_string();
    let bin_count = finite_count(
        parse_finite(
            lines
                .next()
                .ctx(|| format!("Monaco spectrum member {path} is missing bin count"))?,
            &path,
        )?,
        &path,
    )?;
    let values = parse_numeric_tokens(lines, &path)?;
    let expected = bin_count
        .checked_mul(component_count + 1)
        .ctx(|| "Monaco spectrum shape overflow".to_string())?;
    ensure!(
        values.len() == expected,
        "Monaco spectrum member {path} declares {bin_count} bins and {component_count} components but contains {} numeric values; expected {expected}",
        values.len()
    );
    let energy_bins_native = values[..bin_count].to_vec();
    ensure_strictly_increasing(&energy_bins_native, &path, "spectrum energy bins")?;
    let mut components_native = Vec::with_capacity(component_count);
    for index in 0..component_count {
        let start = bin_count * (index + 1);
        components_native.push(values[start..start + bin_count].to_vec());
    }
    Ok(Some(MonacoSpectrum {
        member_path: path,
        format_marker: SPECTRUM_FORMAT.to_string(),
        component_count: component_count as u32,
        native_parameter_line,
        energy_bins_native,
        components_native,
        unit_status: "monaco-native-relative-component-weights-not-relabelled".to_string(),
    }))
}

fn find_descendant<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.descendants()
        .find(|candidate| candidate.is_element() && candidate.tag_name().name() == name)
}
