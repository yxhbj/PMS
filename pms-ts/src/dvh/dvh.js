// PMS dose-volume histogram extraction (pure Node.js port of `pms-dvh`).
//
// Computes differential and cumulative DVH curves plus common dose metrics
// from a dose grid and a set of planar ROI contours. Follows the standard
// ICRU 83 / TG-166 definition; independent implementation.

import { rasterizeContours } from './raster.js'

export function defaultDvhParams () {
  return { bin_count: 200, min_dose: null, max_dose: null, eud_a: 1.0 }
}

// Computes the DVH for a single ROI. Throws on invalid grid or an empty mask.
export function computeDvh (grid, roi, params = defaultDvhParams()) {
  grid.validate()
  if (params.bin_count === 0) {
    throw new Error('invalid dose grid: bin_count must be positive')
  }

  const voxels = rasterizeContours(grid, roi.contours)
  if (voxels.length === 0) {
    throw new Error(`ROI '${roi.name}' produced no voxels on the dose grid`)
  }

  const voxelVolumeMm3 = grid.spacing[0] * grid.spacing[1] * grid.spacing[2]
  const totalVolumeMm3 = voxels.length * voxelVolumeMm3

  const doses = []
  for (const index of voxels) {
    const dose = grid.values[index]
    if (Number.isFinite(dose)) doses.push(dose)
  }
  if (doses.length === 0) {
    throw new Error(`ROI '${roi.name}' produced no voxels on the dose grid`)
  }

  const minDose = Math.min(...doses)
  const maxDose = Math.max(...doses)
  const meanDose = doses.reduce((sum, d) => sum + d, 0) / doses.length

  const axisMin = Math.min(params.min_dose ?? 0, minDose)
  const axisMax = Math.max(params.max_dose ?? maxDose, maxDose)
  const binWidth = (axisMax - axisMin) / params.bin_count

  const differential = new Array(params.bin_count).fill(0)
  for (const dose of doses) {
    let bin = Math.floor((dose - axisMin) / binWidth)
    bin = Math.max(0, Math.min(params.bin_count - 1, bin))
    differential[bin] += 1
  }
  for (let bin = 0; bin < differential.length; bin++) {
    differential[bin] /= doses.length
  }

  // Cumulative: fraction of volume receiving >= the bin's left edge.
  const cumulative = new Array(params.bin_count).fill(0)
  let running = 0
  for (let index = params.bin_count - 1; index >= 0; index--) {
    running += differential[index]
    cumulative[index] = running
  }

  const cumulativePoints = cumulative.map((volume, index) => ({
    dose: axisMin + index * binWidth,
    volume
  }))
  const differentialPoints = differential.map((volume, index) => ({
    dose: axisMin + (index + 0.5) * binWidth,
    volume
  }))

  const eud = generalizedEud(doses, params.eud_a)
  const d98 = doseAtVolume(cumulativePoints, 0.98)
  const d95 = doseAtVolume(cumulativePoints, 0.95)
  const d50 = doseAtVolume(cumulativePoints, 0.5)
  const d2 = doseAtVolume(cumulativePoints, 0.02)

  return {
    roi_name: roi.name,
    roi_number: roi.number,
    volume_cc: totalVolumeMm3 / 1000,
    min_dose: minDose,
    max_dose: maxDose,
    mean_dose: meanDose,
    eud,
    d98,
    d95,
    d50,
    d2,
    differential: differentialPoints,
    cumulative: cumulativePoints
  }
}

// Dose received by at least `volume` fraction of the ROI, interpolated from
// the cumulative histogram (dose ascending, volume non-increasing).
export function doseAtVolume (points, volume) {
  if (points.length === 0) return 0
  const target = Math.max(0, Math.min(1, volume))
  for (let index = points.length - 1; index >= 0; index--) {
    if (points[index].volume >= target) {
      if (index + 1 >= points.length) return points[index].dose
      const v0 = points[index].volume
      const v1 = points[index + 1].volume
      const d0 = points[index].dose
      const d1 = points[index + 1].dose
      if (Math.abs(v1 - v0) < 1e-12) return d0
      const t = (target - v0) / (v1 - v0)
      return d0 + t * (d1 - d0)
    }
  }
  return points[0].dose
}

// Fraction of the ROI volume receiving at least `dose`.
export function volumeAtDose (points, dose) {
  if (points.length === 0) return 0
  if (dose <= points[0].dose) return 1
  if (dose >= points[points.length - 1].dose) {
    return points[points.length - 1].volume
  }
  for (let index = 0; index < points.length - 1; index++) {
    const d0 = points[index].dose
    const d1 = points[index + 1].dose
    if (dose >= d0 && dose <= d1) {
      const t = (dose - d0) / (d1 - d0)
      return points[index].volume + t * (points[index + 1].volume - points[index].volume)
    }
  }
  return points[points.length - 1].volume
}

// Generalized equivalent uniform dose: (mean(d^a))^(1/a).
// a === 0 selects the geometric mean; a === 1 is the arithmetic mean.
export function generalizedEud (doses, a) {
  if (doses.length === 0) return 0
  if (a === 1) return doses.reduce((sum, d) => sum + d, 0) / doses.length
  if (a === 0) {
    const positive = doses.filter((d) => d > 0)
    if (positive.length === 0) return 0
    const logSum = positive.reduce((sum, d) => sum + Math.log(d), 0)
    return Math.exp(logSum / positive.length)
  }
  // For negative exponents, zero-dose voxels are undefined; exclude them.
  const usable = a < 0 ? doses.filter((d) => d > 0) : doses
  if (usable.length === 0) return 0
  const meanPow = usable.reduce((sum, d) => sum + Math.pow(d, a), 0) / usable.length
  return Math.pow(meanPow, 1 / a)
}
