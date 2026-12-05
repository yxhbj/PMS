//! Digitally reconstructed radiograph (DRR) computation.
//!
//! Reads a DICOM CT series into a plain voxel volume and renders a
//! ray-driven DRR: for every detector pixel a ray is cast from a virtual
//! source through the detector (after gantry/couch/collimator rotations),
//! and the interpolated CT values along the ray are summed. This is an
//! independent, clean-room implementation and does not reuse any
//! vendor-derived viewer code.

use std::path::Path;

use dicom_core::Tag;
use dicom_object::InMemDicomObject;
use rayon::prelude::*;

/// A stacked CT volume in raw (stored) `i16` values, indexed row-major:
/// `voxels[z * rows * columns + y * columns + x]`.
#[derive(Clone, Debug)]
pub struct CtVolume {
    pub voxels: Vec<i16>,
    pub columns: u32,
    pub rows: u32,
    pub slices: u32,
    /// Voxel spacing in millimetres, ordered `[x, y, z]` (column, row, slice).
    pub spacing_mm: [f64; 3],
    /// Position of the first voxel (first slice, first row, first column)
    /// in DICOM patient coordinates, ordered `[x, y, z]`.
    pub origin_mm: [f64; 3],
}

impl CtVolume {
    /// Centre of the volume in DICOM patient coordinates.
    pub fn center_mm(&self) -> [f64; 3] {
        [
            self.origin_mm[0] + (self.columns as f64 - 1.0) * 0.5 * self.spacing_mm[0],
            self.origin_mm[1] + (self.rows as f64 - 1.0) * 0.5 * self.spacing_mm[1],
            self.origin_mm[2] + (self.slices as f64 - 1.0) * 0.5 * self.spacing_mm[2],
        ]
    }
}

/// Parameters controlling the DRR projection geometry.
#[derive(Clone, Debug)]
pub struct DrrParams {
    /// Gantry angle in degrees.
    pub gantry_angle_deg: f64,
    /// Couch angle in degrees.
    pub couch_angle_deg: f64,
    /// Collimator angle in degrees.
    pub collimator_angle_deg: f64,
    /// Detector width in pixels.
    pub width: u32,
    /// Detector height in pixels.
    pub height: u32,
    /// Detector pixel size in millimetres.
    pub pixel_size_mm: f64,
    /// Source-to-isocenter distance in millimetres.
    pub source_isocenter_mm: f64,
    /// Isocenter in DICOM patient coordinates.
    pub isocenter_mm: [f64; 3],
    /// Sampling step along each ray in millimetres.
    pub step_mm: f64,
}

impl Default for DrrParams {
    fn default() -> Self {
        Self {
            gantry_angle_deg: 0.0,
            couch_angle_deg: 0.0,
            collimator_angle_deg: 0.0,
            width: 256,
            height: 256,
            pixel_size_mm: 1.0,
            source_isocenter_mm: 1000.0,
            // The default isocenter is the volume centre; it cannot be
            // derived here because `Default` has no access to a volume.
            // Use `DrrParams::for_volume` to get the volume-centred default.
            isocenter_mm: [0.0; 3],
            step_mm: 1.0,
        }
    }
}

impl DrrParams {
    /// Default parameters with the isocenter set to the volume centre.
    pub fn for_volume(volume: &CtVolume) -> Self {
        Self {
            isocenter_mm: volume.center_mm(),
            ..Self::default()
        }
    }
}

/// Reads all `*.dcm` files in `dir` and stacks them into a [`CtVolume`].
///
/// Slices are ordered by `ImagePositionPatient[2]`. Geometry (rows, columns,
/// pixel spacing and image orientation) must be identical across slices.
pub fn read_ct_series(dir: &Path) -> Result<CtVolume, String> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .map(|e| e.eq_ignore_ascii_case("dcm"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();

    if paths.is_empty() {
        return Err(format!("no .dcm files found in {}", dir.display()));
    }

    let mut slices: Vec<Slice> = Vec::with_capacity(paths.len());
    for path in &paths {
        if let Some(slice) = read_slice(path)? {
            slices.push(slice);
        }
    }
    slices.sort_by(|a, b| a.z.total_cmp(&b.z));

    if slices.is_empty() {
        return Err(format!("no CT slices found in {}", dir.display()));
    }

    let first = &slices[0];
    for slice in &slices[1..] {
        if slice.rows != first.rows || slice.columns != first.columns {
            return Err(format!(
                "slice geometry mismatch: {}x{} vs {}x{}",
                first.columns, first.rows, slice.columns, slice.rows
            ));
        }
        if (slice.pixel_spacing[0] - first.pixel_spacing[0]).abs() > 1e-6
            || (slice.pixel_spacing[1] - first.pixel_spacing[1]).abs() > 1e-6
        {
            return Err("slice pixel spacing mismatch across the series".to_string());
        }
        for axis in 0..6 {
            if (slice.orientation[axis] - first.orientation[axis]).abs() > 1e-6 {
                return Err("slice image orientation mismatch across the series".to_string());
            }
        }
    }

    let columns = first.columns;
    let rows = first.rows;
    let frame_pixels = (columns * rows) as usize;

    let mut voxels = Vec::with_capacity(frame_pixels * slices.len());
    for slice in &slices {
        if slice.voxels.len() != frame_pixels {
            return Err(format!(
                "slice {} has {} pixels but the geometry declares {}",
                slice.path.display(),
                slice.voxels.len(),
                frame_pixels
            ));
        }
        voxels.extend_from_slice(&slice.voxels);
    }

    let slice_spacing = slice_spacing_mm(&slices);

    Ok(CtVolume {
        voxels,
        columns,
        rows,
        slices: slices.len() as u32,
        spacing_mm: [
            first.pixel_spacing[1],
            first.pixel_spacing[0],
            slice_spacing,
        ],
        origin_mm: first.position,
    })
}

/// Computes a ray-driven DRR as a row-major `width * height` image of
/// summed, trilinearly interpolated voxel values along each ray.
pub fn compute_drr(volume: &CtVolume, params: &DrrParams) -> Vec<f32> {
    let width = params.width as usize;
    let height = params.height as usize;

    let geometry = BeamGeometry::new(params);
    let bounds = VolumeBounds::new(volume);

    let mut image = vec![0.0f32; width * height];

    image
        .par_chunks_mut(width)
        .enumerate()
        .for_each(|(row, out_row)| {
            let v = (row as f64 - (height as f64 - 1.0) * 0.5) * params.pixel_size_mm;
            for (col, out) in out_row.iter_mut().enumerate() {
                let u = (col as f64 - (width as f64 - 1.0) * 0.5) * params.pixel_size_mm;
                *out = cast_ray(volume, params, &geometry, &bounds, u, v);
            }
        });

    image
}

/// Casts a single ray for the detector pixel at in-plane offsets `(u, v)`.
fn cast_ray(
    volume: &CtVolume,
    params: &DrrParams,
    geometry: &BeamGeometry,
    bounds: &VolumeBounds,
    u: f64,
    v: f64,
) -> f32 {
    let detector_point = [
        geometry.detector_center[0] + u * geometry.u[0] + v * geometry.v[0],
        geometry.detector_center[1] + u * geometry.u[1] + v * geometry.v[1],
        geometry.detector_center[2] + u * geometry.u[2] + v * geometry.v[2],
    ];

    let mut dir = [
        detector_point[0] - geometry.source[0],
        detector_point[1] - geometry.source[1],
        detector_point[2] - geometry.source[2],
    ];
    let dist = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
    if dist <= f64::EPSILON {
        return 0.0;
    }
    dir[0] /= dist;
    dir[1] /= dist;
    dir[2] /= dist;

    // Restrict the sampling range to the ray's overlap with the volume.
    let Some((t_start, t_end)) = bounds.ray_intersection(&geometry.source, &dir, dist) else {
        return 0.0;
    };

    let steps = ((t_end - t_start) / params.step_mm).ceil() as usize;
    let mut sum = 0.0f32;
    for i in 0..=steps {
        let t = (t_start + i as f64 * params.step_mm).min(t_end);
        let point = [
            geometry.source[0] + t * dir[0],
            geometry.source[1] + t * dir[1],
            geometry.source[2] + t * dir[2],
        ];
        sum += sample_volume(volume, point);
    }
    sum
}

/// Trilinearly interpolates the volume at a patient-space point, returning
/// zero outside the volume.
fn sample_volume(volume: &CtVolume, point: [f64; 3]) -> f32 {
    let x = (point[0] - volume.origin_mm[0]) / volume.spacing_mm[0];
    let y = (point[1] - volume.origin_mm[1]) / volume.spacing_mm[1];
    let z = (point[2] - volume.origin_mm[2]) / volume.spacing_mm[2];
    trilinear(volume, x, y, z)
}

fn trilinear(volume: &CtVolume, x: f64, y: f64, z: f64) -> f32 {
    let cols = volume.columns as i64;
    let rows = volume.rows as i64;
    let slices = volume.slices as i64;

    if x < 0.0 || y < 0.0 || z < 0.0 {
        return 0.0;
    }
    if x > (cols - 1) as f64 || y > (rows - 1) as f64 || z > (slices - 1) as f64 {
        return 0.0;
    }

    let x0 = (x.floor() as i64).min(cols - 1);
    let y0 = (y.floor() as i64).min(rows - 1);
    let z0 = (z.floor() as i64).min(slices - 1);
    let x1 = (x0 + 1).min(cols - 1);
    let y1 = (y0 + 1).min(rows - 1);
    let z1 = (z0 + 1).min(slices - 1);

    let fx = (x - x0 as f64) as f32;
    let fy = (y - y0 as f64) as f32;
    let fz = (z - z0 as f64) as f32;

    let v000 = voxel(volume, x0, y0, z0) as f32;
    let v100 = voxel(volume, x1, y0, z0) as f32;
    let v010 = voxel(volume, x0, y1, z0) as f32;
    let v110 = voxel(volume, x1, y1, z0) as f32;
    let v001 = voxel(volume, x0, y0, z1) as f32;
    let v101 = voxel(volume, x1, y0, z1) as f32;
    let v011 = voxel(volume, x0, y1, z1) as f32;
    let v111 = voxel(volume, x1, y1, z1) as f32;

    let c00 = v000 + (v100 - v000) * fx;
    let c10 = v010 + (v110 - v010) * fx;
    let c01 = v001 + (v101 - v001) * fx;
    let c11 = v011 + (v111 - v011) * fx;

    let c0 = c00 + (c10 - c00) * fy;
    let c1 = c01 + (c11 - c01) * fy;

    c0 + (c1 - c0) * fz
}

fn voxel(volume: &CtVolume, x: i64, y: i64, z: i64) -> i16 {
    let index = z as usize * (volume.rows as usize * volume.columns as usize)
        + y as usize * volume.columns as usize
        + x as usize;
    volume.voxels[index]
}

/// Axis-aligned bounding box of the volume in patient coordinates.
struct VolumeBounds {
    min: [f64; 3],
    max: [f64; 3],
}

impl VolumeBounds {
    fn new(volume: &CtVolume) -> Self {
        Self {
            min: volume.origin_mm,
            max: [
                volume.origin_mm[0] + (volume.columns as f64 - 1.0) * volume.spacing_mm[0],
                volume.origin_mm[1] + (volume.rows as f64 - 1.0) * volume.spacing_mm[1],
                volume.origin_mm[2] + (volume.slices as f64 - 1.0) * volume.spacing_mm[2],
            ],
        }
    }

    /// Slab-method ray/AABB intersection returning the `t` range of overlap
    /// (clamped to `[0, dist]`), or `None` when the ray misses the volume.
    fn ray_intersection(&self, source: &[f64; 3], dir: &[f64; 3], dist: f64) -> Option<(f64, f64)> {
        let mut t_min: f64 = 0.0;
        let mut t_max: f64 = dist;
        for axis in 0..3 {
            if dir[axis].abs() < 1e-12 {
                if source[axis] < self.min[axis] || source[axis] > self.max[axis] {
                    return None;
                }
            } else {
                let t1: f64 = (self.min[axis] - source[axis]) / dir[axis];
                let t2: f64 = (self.max[axis] - source[axis]) / dir[axis];
                t_min = t_min.max(t1.min(t2));
                t_max = t_max.min(t1.max(t2));
            }
        }
        if t_min > t_max {
            None
        } else {
            Some((t_min, t_max))
        }
    }
}

/// Resolved source/detector geometry for a single projection.
struct BeamGeometry {
    source: [f64; 3],
    detector_center: [f64; 3],
    u: [f64; 3],
    v: [f64; 3],
}

impl BeamGeometry {
    /// Builds the source/detector frame in DICOM patient coordinates.
    ///
    /// The patient coordinate system is LPS (x: left, y: posterior→anterior,
    /// z: inferior→superior). The beam is modelled on the IEC 61217 fixed
    /// system: at gantry 0 the source sits directly above the patient (the
    /// `+y`, anterior, direction), the gantry rotates the beam about the
    /// patient z-axis, and the couch rotates about the patient y-axis. The
    /// collimator then rotates the detector plane about the beam axis.
    fn new(params: &DrrParams) -> Self {
        let gantry = params.gantry_angle_deg.to_radians();
        let couch = params.couch_angle_deg.to_radians();
        let collimator = params.collimator_angle_deg.to_radians();

        // Rotation applied to the beam frame: couch about patient y, gantry
        // about patient z.
        let rotation = mat_mul(&rot_y(couch), &rot_z(gantry));

        let beam_dir = mat_vec(&rotation, [0.0, 1.0, 0.0]);
        let sad = params.source_isocenter_mm;
        let source = [
            params.isocenter_mm[0] + sad * beam_dir[0],
            params.isocenter_mm[1] + sad * beam_dir[1],
            params.isocenter_mm[2] + sad * beam_dir[2],
        ];
        let detector_center = [
            params.isocenter_mm[0] - sad * beam_dir[0],
            params.isocenter_mm[1] - sad * beam_dir[1],
            params.isocenter_mm[2] - sad * beam_dir[2],
        ];

        let mut u = mat_vec(&rotation, [1.0, 0.0, 0.0]);
        let mut v = mat_vec(&rotation, [0.0, 0.0, 1.0]);

        // Collimator: rotate the in-plane axes about the beam axis.
        if collimator.abs() > 1e-12 {
            let (s, c) = collimator.sin_cos();
            let u_rot = [
                c * u[0] + s * v[0],
                c * u[1] + s * v[1],
                c * u[2] + s * v[2],
            ];
            let v_rot = [
                -s * u[0] + c * v[0],
                -s * u[1] + c * v[1],
                -s * u[2] + c * v[2],
            ];
            u = u_rot;
            v = v_rot;
        }

        Self {
            source,
            detector_center,
            u,
            v,
        }
    }
}

// ---------------------------------------------------------------------------
// Rotation matrices (right-handed, DICOM patient coordinates).
// ---------------------------------------------------------------------------

fn rot_z(angle: f64) -> [[f64; 3]; 3] {
    let (s, c) = angle.sin_cos();
    [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]]
}

fn rot_y(angle: f64) -> [[f64; 3]; 3] {
    let (s, c) = angle.sin_cos();
    [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]]
}

fn mat_mul(a: &[[f64; 3]; 3], b: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut out = [[0.0; 3]; 3];
    for (row, out_row) in out.iter_mut().enumerate() {
        for col in 0..3 {
            out_row[col] = a[row][0] * b[0][col] + a[row][1] * b[1][col] + a[row][2] * b[2][col];
        }
    }
    out
}

fn mat_vec(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

// ---------------------------------------------------------------------------
// DICOM helpers.
// ---------------------------------------------------------------------------

struct Slice {
    path: std::path::PathBuf,
    z: f64,
    position: [f64; 3],
    orientation: [f64; 6],
    pixel_spacing: [f64; 2],
    slice_thickness: f64,
    columns: u32,
    rows: u32,
    voxels: Vec<i16>,
}

fn read_slice(path: &Path) -> Result<Option<Slice>, String> {
    let object = dicom_object::open_file(path).map_err(|e| e.to_string())?;

    // Only single-frame CT images contribute to the volume; a patient
    // directory may also contain RTDOSE/RTSTRUCT/RTPLAN files.
    if let Ok(modality) = read_string(&object, dicom_dictionary_std::tags::MODALITY) {
        if !modality.eq_ignore_ascii_case("CT") {
            return Ok(None);
        }
    }
    let columns = read_uint(&object, dicom_dictionary_std::tags::COLUMNS)? as u32;
    let rows = read_uint(&object, dicom_dictionary_std::tags::ROWS)? as u32;

    let pixel_spacing = read_floats(&object, dicom_dictionary_std::tags::PIXEL_SPACING)?;
    if pixel_spacing.len() < 2 {
        return Err(format!("{}: missing PixelSpacing", path.display()));
    }
    let orientation = read_floats(
        &object,
        dicom_dictionary_std::tags::IMAGE_ORIENTATION_PATIENT,
    )?;
    if orientation.len() < 6 {
        return Err(format!(
            "{}: missing ImageOrientationPatient",
            path.display()
        ));
    }
    let position = read_floats(&object, dicom_dictionary_std::tags::IMAGE_POSITION_PATIENT)?;
    if position.len() < 3 {
        return Err(format!("{}: missing ImagePositionPatient", path.display()));
    }

    let pixel_representation =
        read_uint(&object, dicom_dictionary_std::tags::PIXEL_REPRESENTATION).unwrap_or(0);
    let bits_stored = read_uint(&object, dicom_dictionary_std::tags::BITS_STORED).unwrap_or(16);
    let slice_thickness =
        read_float(&object, dicom_dictionary_std::tags::SLICE_THICKNESS).unwrap_or(0.0);

    let pixel_data = object
        .element(dicom_dictionary_std::tags::PIXEL_DATA)
        .map_err(|e| e.to_string())?;
    let stored: Vec<i32> = pixel_data
        .to_multi_int::<i32>()
        .map_err(|e| e.to_string())?;

    let expected = (columns * rows) as usize;
    if stored.len() != expected {
        return Err(format!(
            "{}: pixel data has {} values but the image declares {}x{}",
            path.display(),
            stored.len(),
            columns,
            rows
        ));
    }

    let voxels: Vec<i16> = stored
        .into_iter()
        .map(|value| {
            if pixel_representation == 1 {
                sign_extend(value as u32, bits_stored as u32) as i16
            } else {
                value as i16
            }
        })
        .collect();

    Ok(Some(Slice {
        path: path.to_path_buf(),
        z: position[2],
        position: [position[0], position[1], position[2]],
        orientation: [
            orientation[0],
            orientation[1],
            orientation[2],
            orientation[3],
            orientation[4],
            orientation[5],
        ],
        pixel_spacing: [pixel_spacing[0], pixel_spacing[1]],
        slice_thickness,
        columns,
        rows,
        voxels,
    }))
}

/// Derives the slice spacing from slice positions, falling back to
/// `SliceThickness` and finally to a unit spacing.
fn slice_spacing_mm(slices: &[Slice]) -> f64 {
    if slices.len() >= 2 {
        let spacing = (slices[slices.len() - 1].z - slices[0].z) / (slices.len() - 1) as f64;
        if spacing.abs() > 1e-9 {
            return spacing.abs();
        }
    }
    if let Some(first) = slices.first() {
        if first.slice_thickness > 0.0 {
            return first.slice_thickness;
        }
    }
    1.0
}

/// Sign-extends a value stored in `bits` bits from its two's complement.
fn sign_extend(value: u32, bits: u32) -> i32 {
    if bits == 0 || bits >= 32 {
        return value as i32;
    }
    let mask = (1u32 << bits) - 1;
    let value = value & mask;
    let sign_bit = 1u32 << (bits - 1);
    if value & sign_bit != 0 {
        (value | !mask) as i32
    } else {
        value as i32
    }
}

fn read_uint(object: &InMemDicomObject, tag: Tag) -> Result<i64, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_int::<i64>()
        .map_err(|e| e.to_string())
}

fn read_string(object: &InMemDicomObject, tag: Tag) -> Result<String, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_str()
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

fn read_float(object: &InMemDicomObject, tag: Tag) -> Result<f64, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_float64()
        .map_err(|e| e.to_string())
}

fn read_floats(object: &InMemDicomObject, tag: Tag) -> Result<Vec<f64>, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_multi_float64()
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn constant_volume(value: i16) -> CtVolume {
        CtVolume {
            voxels: vec![value; 4 * 4 * 4],
            columns: 4,
            rows: 4,
            slices: 4,
            spacing_mm: [1.0, 1.0, 2.0],
            origin_mm: [0.0, 0.0, 0.0],
        }
    }

    #[test]
    fn gantry_90_rotates_source_anterior_to_left() {
        // At gantry 0 the source is along +y (anterior). A 90 degree gantry
        // rotation about z should bring it to -x (patient left).
        let dir = mat_vec(&rot_z(90.0_f64.to_radians()), [0.0, 1.0, 0.0]);
        assert!((dir[0] + 1.0).abs() < 1e-9, "x = {}", dir[0]);
        assert!(dir[1].abs() < 1e-9, "y = {}", dir[1]);
        assert!(dir[2].abs() < 1e-9, "z = {}", dir[2]);
    }

    #[test]
    fn rotation_matrices_are_orthogonal() {
        for angle in [0.0_f64, 30.0, 90.0, 137.0, 270.0] {
            for matrix in [rot_z(angle.to_radians()), rot_y(angle.to_radians())] {
                let identity = mat_mul(&matrix, &transpose(&matrix));
                for (i, row) in identity.iter().enumerate() {
                    for (j, &value) in row.iter().enumerate() {
                        let expected = if i == j { 1.0 } else { 0.0 };
                        assert!(
                            (value - expected).abs() < 1e-9,
                            "M*M^T[{i}][{j}] = {value} for angle {angle}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn couch_rotation_keeps_beam_dir_unit_length() {
        let params = DrrParams {
            couch_angle_deg: 45.0,
            gantry_angle_deg: 30.0,
            ..DrrParams::default()
        };
        let geometry = BeamGeometry::new(&params);
        let mut dir = [
            geometry.source[0] - params.isocenter_mm[0],
            geometry.source[1] - params.isocenter_mm[1],
            geometry.source[2] - params.isocenter_mm[2],
        ];
        let len = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        dir[0] /= len;
        dir[1] /= len;
        dir[2] /= len;
        assert!((len - params.source_isocenter_mm).abs() < 1e-9);
        let norm = (dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2]).sqrt();
        assert!((norm - 1.0).abs() < 1e-9);
    }

    #[test]
    fn constant_volume_drr_is_nonnegative_and_finite() {
        let volume = constant_volume(1000);
        let params = DrrParams {
            width: 64,
            height: 64,
            pixel_size_mm: 0.5,
            step_mm: 1.0,
            ..DrrParams::for_volume(&volume)
        };
        let drr = compute_drr(&volume, &params);
        assert_eq!(drr.len(), 64 * 64);
        let mut positive = 0;
        for value in &drr {
            assert!(value.is_finite(), "non-finite DRR value {value}");
            assert!(*value >= 0.0, "negative DRR value {value}");
            if *value > 0.0 {
                positive += 1;
            }
        }
        assert!(positive > 0, "expected the DRR to sample the volume");
    }

    #[test]
    fn trilinear_interpolates_interior_constant_field() {
        let volume = constant_volume(200);
        assert!((trilinear(&volume, 1.5, 1.5, 3.0) - 200.0).abs() < 1e-6);
        assert_eq!(trilinear(&volume, -0.1, 1.0, 1.0), 0.0);
        assert_eq!(trilinear(&volume, 3.1, 1.0, 1.0), 0.0);
    }

    #[test]
    fn sign_extend_decodes_signed_storage() {
        assert_eq!(sign_extend(0, 16), 0);
        assert_eq!(sign_extend(1, 16), 1);
        assert_eq!(sign_extend(32767, 16), 32767);
        assert_eq!(sign_extend(32768, 16), -32768);
        assert_eq!(sign_extend(65535, 16), -1);
        assert_eq!(sign_extend(0xFFF, 12), -1);
    }

    fn transpose(m: &[[f64; 3]; 3]) -> [[f64; 3]; 3] {
        let mut out = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                out[i][j] = m[j][i];
            }
        }
        out
    }
}
