//! Parsing of `plan.Points` (points of interest).
//!
//! Each `Poi={ ... }` block carries a named point in Pinnacle internal
//! coordinates (centimetres) plus an interpreted type (e.g. `MARKER`).

use crate::header::parse_nested_blocks;

/// One `Poi={ ... }` record.
#[derive(Clone, Debug, Default)]
pub struct PoiRecord {
    pub name: String,
    /// Position in Pinnacle internal coordinates (centimetres).
    pub position: [f64; 3],
    pub interpreted_type: String,
}

/// Parses a `plan.Points` file into its POI records, preserving file order.
pub fn parse_points_file(text: &str) -> Vec<PoiRecord> {
    parse_nested_blocks(text)
        .into_iter()
        .filter(|(name, _)| name == "Poi")
        .map(|(_, fields)| {
            let get = |key: &str| fields.get(key).map(String::as_str).unwrap_or("");
            PoiRecord {
                name: get("Name").to_string(),
                position: [
                    parse_f64(get("XCoord")).unwrap_or(0.0),
                    parse_f64(get("YCoord")).unwrap_or(0.0),
                    parse_f64(get("ZCoord")).unwrap_or(0.0),
                ],
                interpreted_type: get("PoiInterpretedType").to_string(),
            }
        })
        .collect()
}

fn parse_f64(raw: &str) -> Option<f64> {
    raw.parse::<f64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_poi_records() {
        let text = r#"
Poi ={
  Name = "orgin";
  XCoord = 0.0487633;
  YCoord = 22.5021;
  ZCoord = 52.8006;
  PoiInterpretedType = "MARKER";
};
Poi ={
  Name = "iso";
  XCoord = -4.68755;
  YCoord = 19.8558;
  ZCoord = 46.1005;
  PoiInterpretedType = "MARKER";
};
"#;
        let pois = parse_points_file(text);
        assert_eq!(pois.len(), 2);
        assert_eq!(pois[0].name, "orgin");
        assert!((pois[0].position[2] - 52.8006).abs() < 1e-9);
        assert_eq!(pois[1].interpreted_type, "MARKER");
    }
}
