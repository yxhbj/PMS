//! Reading of DICOM RTDOSE and RTSTRUCT into the neutral `dvh` input
//! types (dose grid + ROI contours), so DVH can be extracted directly from
//! converted DICOM output.

use dicom_object::InMemDicomObject;
use dvh::{Contour, DoseGrid, Roi};

fn read_string(object: &InMemDicomObject, tag: dicom_core::Tag) -> Result<String, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_str()
        .map(|s| s.trim().to_string())
        .map_err(|e| e.to_string())
}

fn read_float(object: &InMemDicomObject, tag: dicom_core::Tag) -> Result<f64, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_float64()
        .map_err(|e| e.to_string())
}

fn read_floats(object: &InMemDicomObject, tag: dicom_core::Tag) -> Result<Vec<f64>, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_multi_float64()
        .map_err(|e| e.to_string())
}

fn read_int(object: &InMemDicomObject, tag: dicom_core::Tag) -> Result<i64, String> {
    object
        .element(tag)
        .map_err(|e| e.to_string())?
        .to_int::<i64>()
        .map_err(|e| e.to_string())
}

/// Reads a DICOM RTDOSE file into a `DoseGrid`.
pub fn read_rtdose(path: &std::path::Path) -> Result<DoseGrid, String> {
    let object = dicom_object::open_file(path).map_err(|e| e.to_string())?;
    let columns = read_int(&object, dicom_dictionary_std::tags::COLUMNS)? as u32;
    let rows = read_int(&object, dicom_dictionary_std::tags::ROWS)? as u32;
    let frames = read_int(&object, dicom_dictionary_std::tags::NUMBER_OF_FRAMES)
        .map(|v| v as u32)
        .unwrap_or(1);

    let pixel_spacing = read_floats(&object, dicom_dictionary_std::tags::PIXEL_SPACING)?;
    let spacing = [
        *pixel_spacing.get(1).ok_or("missing PixelSpacing[1]")?,
        *pixel_spacing.first().ok_or("missing PixelSpacing[0]")?,
        slice_spacing(&object, rows, columns, frames)?,
    ];

    let origin = read_floats(&object, dicom_dictionary_std::tags::IMAGE_POSITION_PATIENT)?;
    let orientation = read_floats(
        &object,
        dicom_dictionary_std::tags::IMAGE_ORIENTATION_PATIENT,
    )?;
    let column_direction = [orientation[0], orientation[1], orientation[2]];
    let row_direction = [orientation[3], orientation[4], orientation[5]];
    let slice_direction = cross(&column_direction, &row_direction);

    let dose_grid_scaling =
        read_float(&object, dicom_dictionary_std::tags::DOSE_GRID_SCALING).unwrap_or(1.0);
    let dose_units = read_string(&object, dicom_dictionary_std::tags::DOSE_UNITS)
        .unwrap_or_else(|_| "GY".to_string());

    let pixel_element = object
        .element(dicom_dictionary_std::tags::PIXEL_DATA)
        .map_err(|e| e.to_string())?;
    let stored: Vec<i32> = pixel_element
        .to_multi_int::<i32>()
        .map_err(|e| e.to_string())?;

    let expected = (columns * rows * frames) as usize;
    if stored.len() != expected {
        return Err(format!(
            "RTDOSE has {} voxels but the grid declares {}",
            stored.len(),
            expected
        ));
    }

    let values: Vec<f32> = stored
        .iter()
        .map(|value| *value as f32 * dose_grid_scaling as f32)
        .collect();

    Ok(DoseGrid {
        size: [columns, rows, frames],
        spacing,
        origin: [origin[0], origin[1], origin[2]],
        column_direction,
        row_direction,
        slice_direction,
        values,
        dose_unit: dose_units,
    })
}

fn slice_spacing(
    object: &dicom_object::DefaultDicomObject,
    _rows: u32,
    _columns: u32,
    frames: u32,
) -> Result<f64, String> {
    let offsets = read_floats(object, dicom_dictionary_std::tags::GRID_FRAME_OFFSET_VECTOR)?;
    if offsets.len() as u32 == frames && offsets.len() >= 2 {
        return Ok(offsets[1] - offsets[0]);
    }
    let slice_thickness =
        read_float(object, dicom_dictionary_std::tags::SLICE_THICKNESS).unwrap_or(0.0);
    if slice_thickness > 0.0 {
        return Ok(slice_thickness);
    }
    Err("unable to derive slice spacing".to_string())
}

/// Reads a DICOM RTSTRUCT file into ROI contour lists.
pub fn read_rtstruct(path: &std::path::Path) -> Result<Vec<Roi>, String> {
    let object = dicom_object::open_file(path).map_err(|e| e.to_string())?;

    // ROI number -> name.
    let mut names = std::collections::HashMap::<i64, String>::new();
    if let Ok(element) = object.element(dicom_dictionary_std::tags::STRUCTURE_SET_ROI_SEQUENCE) {
        for item in element
            .items()
            .ok_or_else(|| "ROI sequence is not a sequence".to_string())?
        {
            let number = read_int(item, dicom_dictionary_std::tags::ROI_NUMBER)?;
            let name = read_string(item, dicom_dictionary_std::tags::ROI_NAME)?;
            names.insert(number, name);
        }
    }

    let mut rois: Vec<Roi> = Vec::new();
    if let Ok(element) = object.element(dicom_dictionary_std::tags::ROI_CONTOUR_SEQUENCE) {
        for item in element
            .items()
            .ok_or_else(|| "contour sequence is not a sequence".to_string())?
        {
            let number = read_int(item, dicom_dictionary_std::tags::REFERENCED_ROI_NUMBER)?;
            let name = names.get(&number).cloned().unwrap_or_default();
            let color = read_roi_color(item);
            let mut contours = Vec::new();
            if let Ok(contour_element) = item.element(dicom_dictionary_std::tags::CONTOUR_SEQUENCE)
            {
                for contour_item in contour_element
                    .items()
                    .ok_or_else(|| "contour data sequence is not a sequence".to_string())?
                {
                    let data = read_floats(contour_item, dicom_dictionary_std::tags::CONTOUR_DATA)?;
                    let mut points = Vec::with_capacity(data.len() / 3);
                    for triple in data.as_chunks::<3>().0 {
                        points.push([triple[0], triple[1], triple[2]]);
                    }
                    contours.push(Contour { points });
                }
            }
            rois.push(Roi {
                name,
                number: number as u32,
                contours,
                color,
            });
        }
    }
    Ok(rois)
}

fn cross(a: &[f64; 3], b: &[f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Reads the retired DICOM `ROIDisplayColor` (3006,002A) triple, when present.
fn read_roi_color(object: &InMemDicomObject) -> Option<[u8; 3]> {
    const ROI_DISPLAY_COLOR: dicom_core::Tag = dicom_core::Tag(0x3006, 0x002a);
    let values = object
        .element(ROI_DISPLAY_COLOR)
        .ok()?
        .to_multi_int::<i32>()
        .ok()?;
    if values.len() >= 3 {
        Some([values[0] as u8, values[1] as u8, values[2] as u8])
    } else {
        None
    }
}
