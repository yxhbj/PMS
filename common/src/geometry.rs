pub fn validate_rigid_matrix(matrix: &[f64; 16], label: &str) -> Result<(), String> {
    if matrix.iter().any(|value| !value.is_finite()) {
        return Err(format!("{} matrix contains a non-finite value", label));
    }
    let last_row = &matrix[12..16];
    if last_row
        .iter()
        .zip([0.0, 0.0, 0.0, 1.0])
        .any(|(actual, expected)| (actual - expected).abs() > 1e-8)
    {
        return Err(format!("{} matrix has a non-homogeneous last row", label));
    }

    for left in 0..3 {
        for right in 0..3 {
            let dot = (0..3)
                .map(|index| matrix[left * 4 + index] * matrix[right * 4 + index])
                .sum::<f64>();
            let expected = if left == right { 1.0 } else { 0.0 };
            if (dot - expected).abs() > 1e-6 {
                return Err(format!("{} matrix rotation is not orthonormal", label));
            }
        }
    }
    let determinant = matrix[0] * (matrix[5] * matrix[10] - matrix[6] * matrix[9])
        - matrix[1] * (matrix[4] * matrix[10] - matrix[6] * matrix[8])
        + matrix[2] * (matrix[4] * matrix[9] - matrix[5] * matrix[8]);
    if (determinant - 1.0).abs() > 1e-6 {
        return Err(format!(
            "{} matrix rotation determinant is {}, expected 1",
            label, determinant
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_identity_rigid_matrix() {
        let identity = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert!(validate_rigid_matrix(&identity, "identity").is_ok());
    }

    #[test]
    fn rejects_non_rigid_matrix() {
        let scaled = [
            2.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        assert!(validate_rigid_matrix(&scaled, "scaled").is_err());
    }
}
