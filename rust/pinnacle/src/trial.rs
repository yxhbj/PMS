//! Parsing of `plan.Trial`: beams, control points and the prescription.
//!
//! `plan.Trial` wraps a nested `Trial ={ ... }` block that carries the
//! `BeamList` (one `Beam ={ ... }` per beam with a `CPManager` control-point
//! list) and a `PrescriptionList`. All geometry is in Pinnacle internal
//! coordinates (centimetres, degrees).

/// A single control point of a step-and-shoot or dynamic beam.
#[derive(Clone, Debug, Default)]
pub struct ControlPoint {
    pub gantry: f64,
    pub couch: f64,
    pub collimator: f64,
    /// X jaw positions (Pinnacle "Left"/"Right", centimetres).
    pub left_jaw: f64,
    pub right_jaw: f64,
    /// Y jaw positions (Pinnacle "Top"/"Bottom", centimetres).
    pub top_jaw: f64,
    pub bottom_jaw: f64,
    /// MLC leaf pairs `(A, B)` = `(X1 bank, X2 bank)`, 60 pairs ordered from
    /// the most negative Y to the most positive Y.
    pub mlc: Vec<(f64, f64)>,
    /// Cumulative meterset weight (0..=1).
    pub weight: f64,
}

/// One beam of the plan.
#[derive(Clone, Debug, Default)]
pub struct Beam {
    pub name: String,
    pub machine_name_and_version: String,
    pub machine_energy_name: String,
    pub modality: String,
    pub set_beam_type: String,
    pub isocenter_name: String,
    pub prescription_name: String,
    /// Monitor units for the beam (`MUForODM` at beam level).
    pub mu: f64,
    /// Beam weight in percent (beam-level `Weight`, `iBeam_QWeight`).
    pub weight_percent: f64,
    /// `MonitorUnitInfo.PrescriptionDose` (cGy for photons, Gy for electrons).
    pub prescription_dose: f64,
    /// `MonitorUnitInfo.NormalizedDose` (unitless ratio for photons,
    /// Gy/MU for electrons).
    pub normalized_dose: f64,
    /// XDR index of the per-beam dose volume (`DoseVolume = \XDR:N\`).
    pub dose_volume_xdr: Option<u32>,
    pub control_points: Vec<ControlPoint>,
}

/// The fractionation prescription.
#[derive(Clone, Debug, Default)]
pub struct Prescription {
    pub name: String,
    /// Prescription dose in cGy.
    pub dose_cgy: f64,
    /// Requested monitor units per fraction.
    pub monitor_units: f64,
    pub fractions: f64,
    pub roi_name: String,
    /// Prescription method (`Set Monitor Units`, `Prescribe`, ...).
    pub method: String,
}

/// A parsed plan trial.
#[derive(Clone, Debug, Default)]
pub struct TrialPlan {
    pub name: String,
    pub beams: Vec<Beam>,
    /// All prescriptions declared by the trial, in file order. A plan may
    /// carry several prescriptions (e.g. an initial plan plus a boost) and
    /// each beam references one by name.
    pub prescriptions: Vec<Prescription>,
    /// Dose grid specification (voxel size in cm, dimensions, origin in cm).
    pub dose_grid: Option<DoseGridSpec>,
}

/// The plan's dose grid geometry, in Pinnacle internal centimetres.
#[derive(Clone, Debug, Default)]
pub struct DoseGridSpec {
    pub voxel_size_cm: [f64; 3],
    pub dimensions: [usize; 3],
    pub origin_cm: [f64; 3],
}

/// Parses a `plan.Trial` file into its component trials. A file usually wraps
/// a single `Trial ={ ... }` block, but may carry several (for example a
/// `TrialList` with an initial plan plus a boost).
pub fn parse_trials(text: &str) -> Vec<TrialPlan> {
    let blocks = find_blocks(text, "Trial ={");
    if blocks.is_empty() {
        return vec![parse_trial_block(text)];
    }
    blocks
        .into_iter()
        .map(|block| parse_trial_block(&block))
        .collect()
}

/// Parses a `plan.Trial` file, returning the first trial it contains.
pub fn parse_trial_file(text: &str) -> TrialPlan {
    parse_trials(text).into_iter().next().unwrap_or_default()
}

/// Parses one `Trial ={ ... }` block (or a flat trial file) into a `TrialPlan`.
fn parse_trial_block(block: &str) -> TrialPlan {
    let name = first_string_value(block, "Name");

    let beams = find_blocks(block, "Beam ={")
        .into_iter()
        .map(|entry| parse_beam(&entry))
        .collect::<Vec<_>>();

    let prescriptions = find_blocks(block, "Prescription ={")
        .into_iter()
        .map(|entry| parse_prescription(&entry))
        .collect::<Vec<_>>();

    let dose_grid = parse_dose_grid(block);

    TrialPlan {
        name,
        beams,
        prescriptions,
        dose_grid,
    }
}

fn parse_dose_grid(text: &str) -> Option<DoseGridSpec> {
    let x = number_value(text, "DoseGrid .VoxelSize .X")?;
    let y = number_value(text, "DoseGrid .VoxelSize .Y")?;
    let z = number_value(text, "DoseGrid .VoxelSize .Z")?;
    let dx = number_value(text, "DoseGrid .Dimension .X")? as usize;
    let dy = number_value(text, "DoseGrid .Dimension .Y")? as usize;
    let dz = number_value(text, "DoseGrid .Dimension .Z")? as usize;
    let ox = number_value(text, "DoseGrid .Origin .X")?;
    let oy = number_value(text, "DoseGrid .Origin .Y")?;
    let oz = number_value(text, "DoseGrid .Origin .Z")?;
    Some(DoseGridSpec {
        voxel_size_cm: [x, y, z],
        dimensions: [dx, dy, dz],
        origin_cm: [ox, oy, oz],
    })
}

fn parse_beam(block: &str) -> Beam {
    let head_end = block.find("CPManager").unwrap_or(block.len());
    let head = &block[..head_end];

    // Control points live inside the ControlPointList; parse them there so
    // nested `#N` blocks (labels, rows) are never mistaken for control points.
    let control_points = find_blocks(block, "ControlPointList ={")
        .into_iter()
        .flat_map(|list| find_blocks(&list, "#"))
        .filter(|entry| has_number_field(entry, "Weight"))
        .map(|entry| parse_control_point(&entry))
        .collect::<Vec<_>>();

    let (prescription_dose, normalized_dose) = find_blocks(block, "MonitorUnitInfo ={")
        .into_iter()
        .next()
        .map(|monitor_info| {
            (
                number_value(&monitor_info, "PrescriptionDose").unwrap_or(0.0),
                number_value(&monitor_info, "NormalizedDose").unwrap_or(0.0),
            )
        })
        .unwrap_or((0.0, 0.0));

    Beam {
        name: field_value(head, "Name"),
        machine_name_and_version: field_value(head, "MachineNameAndVersion"),
        machine_energy_name: field_value(head, "MachineEnergyName"),
        modality: field_value(head, "Modality"),
        set_beam_type: field_value(head, "SetBeamType"),
        isocenter_name: field_value(head, "IsocenterName"),
        prescription_name: field_value(head, "PrescriptionName"),
        mu: top_level_number_value(block, "MUForODM").unwrap_or(0.0),
        weight_percent: top_level_number_value(block, "Weight").unwrap_or(0.0),
        prescription_dose,
        normalized_dose,
        dose_volume_xdr: xdr_index_value(block, "DoseVolume"),
        control_points,
    }
}

fn parse_control_point(block: &str) -> ControlPoint {
    ControlPoint {
        gantry: number_value(block, "Gantry").unwrap_or(0.0),
        couch: number_value(block, "Couch").unwrap_or(0.0),
        collimator: number_value(block, "Collimator").unwrap_or(0.0),
        left_jaw: number_value(block, "LeftJawPosition").unwrap_or(0.0),
        right_jaw: number_value(block, "RightJawPosition").unwrap_or(0.0),
        top_jaw: number_value(block, "TopJawPosition").unwrap_or(0.0),
        bottom_jaw: number_value(block, "BottomJawPosition").unwrap_or(0.0),
        mlc: parse_mlc_points(block),
        weight: number_value(block, "Weight").unwrap_or(0.0),
    }
}

fn parse_mlc_points(block: &str) -> Vec<(f64, f64)> {
    // MLC positions live in `MLCLeafPositions ={ RawData ={ ... Points[] ... } }`.
    // The control point also carries a block-contour `Points[]` under
    // `ModifierList`, so grabbing the first `Points[]` would misparse that
    // contour as MLC leaves. Scope the search to the MLCLeafPositions block.
    let Some(mlc_block) = find_blocks(block, "MLCLeafPositions ={").into_iter().next() else {
        return Vec::new();
    };
    let Some(points) = find_blocks(&mlc_block, "Points[] ={").into_iter().next() else {
        return Vec::new();
    };
    let mut pairs = Vec::new();
    let mut current = String::new();
    for ch in points.chars() {
        if ch == ',' {
            current.push(' ');
        } else {
            current.push(ch);
        }
    }
    let values = current
        .split_whitespace()
        .filter_map(|token| token.trim_matches(['{', '}', ';']).parse::<f64>().ok())
        .collect::<Vec<_>>();
    for index in (0..values.len()).step_by(2) {
        if index + 1 < values.len() {
            pairs.push((values[index], values[index + 1]));
        }
    }
    pairs
}

fn parse_prescription(block: &str) -> Prescription {
    Prescription {
        name: field_value(block, "Name"),
        dose_cgy: number_value(block, "PrescriptionDose").unwrap_or(0.0),
        monitor_units: number_value(block, "RequestedMonitorUnitsPerFraction").unwrap_or(0.0),
        fractions: number_value(block, "NumberOfFractions").unwrap_or(0.0),
        roi_name: field_value(block, "PrescriptionRoi"),
        method: field_value(block, "Method"),
    }
}

/// Finds brace-balanced `marker ={ ... }` blocks.
pub(crate) fn find_blocks(text: &str, marker: &str) -> Vec<String> {
    let mut results = Vec::new();
    let mut search_from = 0usize;
    while let Some(relative) = text[search_from..].find(marker) {
        let start = search_from + relative;
        let Some(open) = text[start..].find('{') else {
            break;
        };
        let open = start + open;
        let mut depth = 1usize;
        let mut end = open + 1;
        for ch in text[open + 1..].chars() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            end += ch.len_utf8();
        }
        results.push(text[start..=end].to_string());
        search_from = end + 1;
    }
    results
}

/// Reads a `key = value;` or `key : value` scalar from the first matching line.
pub(crate) fn field_value(block: &str, key: &str) -> String {
    for line in block.lines() {
        let line = line.trim();
        if let Some((name, value)) = split_field_line(line) {
            if name == key {
                return value;
            }
        }
    }
    String::new()
}

/// Reads the first numeric `key = <number>;` occurrence.
pub(crate) fn number_value(block: &str, key: &str) -> Option<f64> {
    for line in block.lines() {
        let line = line.trim();
        if let Some((name, value)) = split_field_line(line) {
            if name == key {
                if let Ok(number) = value.parse::<f64>() {
                    return Some(number);
                }
            }
        }
    }
    None
}

/// Reads a numeric `key = <number>;` scalar that sits directly inside the
/// block (brace depth 1), ignoring same-named fields in nested blocks such as
/// `ODM ={ ... }` or `ControlPointList`.
fn top_level_number_value(block: &str, key: &str) -> Option<f64> {
    let mut depth = 0usize;
    for line in block.lines() {
        let trimmed = line.trim();
        if depth == 1 {
            if let Some((name, value)) = split_field_line(trimmed) {
                if name == key {
                    if let Ok(number) = value.parse::<f64>() {
                        return Some(number);
                    }
                }
            }
        }
        for ch in trimmed.chars() {
            match ch {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
    }
    None
}

/// Whether the block contains a scalar `key = <number>;` field.
fn has_number_field(block: &str, key: &str) -> bool {
    block.lines().any(|line| {
        let line = line.trim();
        split_field_line(line)
            .map(|(name, value)| name == key && value.parse::<f64>().is_ok())
            .unwrap_or(false)
    })
}

/// Reads a `key = \XDR:N\` value, returning the index `N`.
fn xdr_index_value(block: &str, key: &str) -> Option<u32> {
    for line in block.lines() {
        let line = line.trim();
        if let Some((name, value)) = split_field_line(line) {
            if name == key {
                let value = value.trim_matches('\\');
                if let Some(number) = value.strip_prefix("XDR:") {
                    if let Ok(index) = number.parse::<u32>() {
                        return Some(index);
                    }
                }
            }
        }
    }
    None
}

/// Reads the first quoted string value of `key` (quoted or bare).
fn first_string_value(block: &str, key: &str) -> String {
    field_value(block, key)
}

fn split_field_line(line: &str) -> Option<(String, String)> {
    let (name, value) = if let Some(pos) = line.find('=') {
        (line[..pos].trim(), line[pos + 1..].trim())
    } else if let Some(pos) = line.find(':') {
        (line[..pos].trim(), line[pos + 1..].trim())
    } else {
        return None;
    };
    if name.is_empty() {
        return None;
    }
    let value = value.trim_end_matches(';').trim();
    let value = if value.len() >= 2 {
        let bytes = value.as_bytes();
        if (bytes[0] == b'"' && bytes[value.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[value.len() - 1] == b'\'')
        {
            &value[1..value.len() - 1]
        } else {
            value
        }
    } else {
        value
    };
    Some((name.to_string(), value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
Trial ={
  Name = "IMRT";
  Trial ={
    Name = "IMRT";
    PrescriptionList ={
      Prescription ={
        Name = "Prescription_1";
        PrescriptionDose = 200;
        RequestedMonitorUnitsPerFraction = 388;
        NumberOfFractions = 30;
        PrescriptionRoi = "p-6000";
      };
    };
    BeamList ={
      Beam ={
        Name = "Beam_1";
        MachineNameAndVersion = "EdgeSN2655: 2026-09-05 10:56:42";
        MachineEnergyName = "6MV";
        Modality = "Photons";
        SetBeamType = "Step & Shoot MLC";
        IsocenterName = "iso";
        PrescriptionName = "Prescription_1";
        CPManager ={
          CPManagerObject ={
            NumberOfControlPoints = 2;
            ControlPointList ={
              #0 ={
                Gantry = 0;
                Couch = 0;
                Collimator = 0;
                LeftJawPosition = 5.5;
                RightJawPosition = 5;
                TopJawPosition = 4.5;
                BottomJawPosition = 4.5;
                MLCLeafPositions ={
                  RawData ={
                    Points[] ={
                      6,-6,
                      -1.27,3.33
                    };
                  };
                };
                Weight = 0.304248;
              };
              #1 ={
                Gantry = 0;
                Weight = 1;
              };
            };
          };
        };
        MUForODM = 61;
      };
    };
  };
};
"#;

    #[test]
    fn parses_beams_and_control_points() {
        let plan = parse_trial_file(SAMPLE);
        assert_eq!(plan.name, "IMRT");
        assert_eq!(plan.beams.len(), 1);
        let beam = &plan.beams[0];
        assert_eq!(beam.name, "Beam_1");
        assert_eq!(beam.machine_energy_name, "6MV");
        assert_eq!(beam.mu, 61.0);
        assert_eq!(beam.control_points.len(), 2);
        let cp = &beam.control_points[0];
        assert!((cp.left_jaw - 5.5).abs() < 1e-9);
        assert!((cp.weight - 0.304248).abs() < 1e-9);
        assert_eq!(cp.mlc.len(), 2);
        assert!((cp.mlc[1].0 - (-1.27)).abs() < 1e-9);
        assert!((cp.mlc[1].1 - 3.33).abs() < 1e-9);
    }

    #[test]
    fn ignores_block_contour_points_when_parsing_mlc() {
        let sample = r#"Trial ={
            BeamList ={
              Beam ={
                Name = "Beam_1";
                CPManager ={
                  CPManagerObject ={
                    ControlPointList ={
                      #0 ={
                        Gantry = 230;
                        LeftJawPosition = 12;
                        RightJawPosition = -3;
                        TopJawPosition = 17;
                        BottomJawPosition = 0;
                        ModifierList ={
                          BeamModifier ={
                            ContourList ={
                              CurvePainter ={
                                Curve ={
                                  RawData ={
                                    NumberOfPoints = 11;
                                    Points[] ={
                                      2.375,6.20833,
                                      -0.708333,6.04167,
                                      -2.875,0.0416669
                                    };
                                  };
                                };
                              };
                            };
                          };
                        };
                        MLCLeafPositions ={
                          RawData ={
                            NumberOfPoints = 40;
                            Points[] ={
                              4.03,-3.43,
                              11.98,-3.43,
                              3.6,-3
                            };
                          };
                        };
                        Weight = 0.304248;
                      };
                    };
                  };
                };
              };
            };
          };
        "#;
        let plan = parse_trial_file(sample);
        let cp = &plan.beams[0].control_points[0];
        assert_eq!(cp.mlc.len(), 3);
        assert!((cp.mlc[0].0 - 4.03).abs() < 1e-9);
        assert!((cp.mlc[0].1 - (-3.43)).abs() < 1e-9);
        assert!((cp.mlc[2].0 - 3.6).abs() < 1e-9);
    }

    #[test]
    fn parses_multiple_trials_from_trial_list() {
        let sample = r#"TrialList ={
          Trial ={
            Name = "Initial";
            BeamList ={
              Beam ={
                Name = "Beam_1";
                PrescriptionName = "Prescription_1";
              };
            };
            PrescriptionList ={
              Prescription ={
                Name = "Prescription_1";
                PrescriptionDose = 200;
                NumberOfFractions = 30;
              };
            };
          };
          Trial ={
            Name = "Boost";
            BeamList ={
              Beam ={
                Name = "Beam_2";
                PrescriptionName = "Prescription_2";
              };
            };
            PrescriptionList ={
              Prescription ={
                Name = "Prescription_2";
                PrescriptionDose = 100;
                NumberOfFractions = 5;
              };
            };
          };
        };
        "#;
        let trials = parse_trials(sample);
        assert_eq!(trials.len(), 2);
        assert_eq!(trials[0].name, "Initial");
        assert_eq!(trials[0].beams.len(), 1);
        assert_eq!(trials[0].beams[0].name, "Beam_1");
        assert_eq!(trials[0].prescriptions[0].name, "Prescription_1");
        assert_eq!(trials[1].name, "Boost");
        assert_eq!(trials[1].beams[0].name, "Beam_2");
        assert_eq!(trials[1].prescriptions[0].name, "Prescription_2");
    }

    #[test]
    fn parses_prescription() {
        let plan = parse_trial_file(SAMPLE);
        let rx = plan.prescriptions.first().unwrap();
        assert_eq!(rx.name, "Prescription_1");
        assert!((rx.dose_cgy - 200.0).abs() < 1e-9);
        assert!((rx.monitor_units - 388.0).abs() < 1e-9);
        assert!((rx.fractions - 30.0).abs() < 1e-9);
        assert_eq!(rx.roi_name, "p-6000");
    }
}
