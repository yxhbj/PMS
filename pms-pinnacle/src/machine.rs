//! Parsing of `plan.Pinnacle.Machines`: machine geometry and MLC leaf layout.

/// A leaf pair geometry record: center position along Y (cm) and width (cm).
#[derive(Clone, Debug, Default)]
pub struct LeafPairGeometry {
    pub y_center_cm: f64,
    pub width_cm: f64,
}

/// A parsed machine definition.
#[derive(Clone, Debug, Default)]
pub struct Machine {
    pub name: String,
    /// Source-axis distance in centimetres.
    pub sad_cm: f64,
    /// MLC leaf pairs ordered from the most negative Y to the most positive Y.
    pub leaf_pairs: Vec<LeafPairGeometry>,
}

/// Parses a `plan.Pinnacle.Machines` file, returning the first machine block.
pub fn parse_machine_file(text: &str) -> Option<Machine> {
    let block = crate::trial::find_blocks(text, "#0 ={")
        .into_iter()
        .next()?;

    let name = field_value(&block, "Name");
    let sad_cm = number_value(&block, "SAD").unwrap_or(100.0);

    let leaf_pairs = crate::trial::find_blocks(&block, "MLCLeafPair ={")
        .into_iter()
        .map(|leaf| LeafPairGeometry {
            y_center_cm: number_value(&leaf, "YCenterPosition").unwrap_or(0.0),
            width_cm: number_value(&leaf, "Width").unwrap_or(0.0),
        })
        .collect();

    Some(Machine {
        name,
        sad_cm,
        leaf_pairs,
    })
}

fn field_value(block: &str, key: &str) -> String {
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

fn number_value(block: &str, key: &str) -> Option<f64> {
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
#0 ={
  Name = "EdgeSN2655";
  SAD = 100;
  MultiLeaf ={
    LeafPairList ={
      MLCLeafPair ={
        YCenterPosition = -10.75;
        Width = 0.5;
      };
      MLCLeafPair ={
        YCenterPosition = -10.25;
        Width = 0.5;
      };
      MLCLeafPair ={
        YCenterPosition = -3.88;
        Width = 0.25;
      };
    };
  };
};
"#;

    #[test]
    fn parses_machine_geometry() {
        let machine = parse_machine_file(SAMPLE).unwrap();
        assert_eq!(machine.name, "EdgeSN2655");
        assert!((machine.sad_cm - 100.0).abs() < 1e-9);
        assert_eq!(machine.leaf_pairs.len(), 3);
        assert!((machine.leaf_pairs[0].y_center_cm - (-10.75)).abs() < 1e-9);
        assert!((machine.leaf_pairs[2].width_cm - 0.25).abs() < 1e-9);
    }
}
