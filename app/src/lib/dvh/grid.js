// Dose grid geometry and patient-to-voxel coordinate mapping.
//
// Field names mirror the Rust `pms-dvh` crate so JSON contracts stay stable:
// voxel `(i, j, k)` (column, row, slice) has its centre at
//   origin + i * column_direction * spacing[0]
//         + j * row_direction    * spacing[1]
//         + k * slice_direction  * spacing[2]
// `values` is row-major with stride `size[0]`.

export class DoseGrid {
  constructor({ size, spacing, origin, column_direction, row_direction, slice_direction, values, dose_unit }) {
    this.size = size
    this.spacing = spacing
    this.origin = origin
    this.column_direction = column_direction
    this.row_direction = row_direction
    this.slice_direction = slice_direction
    this.values = values
    this.dose_unit = dose_unit
  }

  voxelCount () {
    return this.size[0] * this.size[1] * this.size[2]
  }

  validate () {
    if (this.size.some((s) => s === 0)) {
      throw new Error('invalid dose grid: dose grid has a zero dimension')
    }
    if (this.spacing.some((s) => s <= 0 || !Number.isFinite(s))) {
      throw new Error('invalid dose grid: dose grid spacing must be positive')
    }
    if (this.values.length !== this.voxelCount()) {
      throw new Error(
        `invalid dose grid: dose grid declares ${this.voxelCount()} voxels but holds ${this.values.length} values`
      )
    }
  }

  // Maps a patient coordinate (mm) to fractional voxel indices [i, j, k].
  // Returns null when the direction-cosine basis is singular.
  worldToIndex ([x, y, z]) {
    const [cx, cy, cz] = this.column_direction
    const [rx, ry, rz] = this.row_direction
    const [sx, sy, sz] = this.slice_direction
    const matrix = [
      [cx * this.spacing[0], rx * this.spacing[1], sx * this.spacing[2]],
      [cy * this.spacing[0], ry * this.spacing[1], sy * this.spacing[2]],
      [cz * this.spacing[0], rz * this.spacing[1], sz * this.spacing[2]]
    ]
    const inverse = invert3(matrix)
    if (inverse === null) return null
    const dx = x - this.origin[0]
    const dy = y - this.origin[1]
    const dz = z - this.origin[2]
    return [
      inverse[0][0] * dx + inverse[0][1] * dy + inverse[0][2] * dz,
      inverse[1][0] * dx + inverse[1][1] * dy + inverse[1][2] * dz,
      inverse[2][0] * dx + inverse[2][1] * dy + inverse[2][2] * dz
    ]
  }
}

// Inverts a 3x3 matrix, returning null when it is singular.
function invert3 (m) {
  const a = m[0][0]
  const b = m[0][1]
  const c = m[0][2]
  const d = m[1][0]
  const e = m[1][1]
  const f = m[1][2]
  const g = m[2][0]
  const h = m[2][1]
  const i = m[2][2]

  const det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g)
  if (!Number.isFinite(det) || Math.abs(det) < 1e-12) {
    return null
  }

  return [
    [(e * i - f * h) / det, (c * h - b * i) / det, (b * f - c * e) / det],
    [(f * g - d * i) / det, (a * i - c * g) / det, (c * d - a * f) / det],
    [(d * h - e * g) / det, (b * g - a * h) / det, (a * e - b * d) / det]
  ]
}
