// Client-side orthogonal CT/MPR slice renderer for the PMS viewer.
//
// The server exports the raw CT volume, dose grid and ROI contours once; this
// module reconstructs them and renders axial / coronal / sagittal slices with
// window/level grayscale, dose colourwash and contour overlays locally, so
// paging through slices needs no per-slice network round-trip.
//
// The compositing follows the same window/level, trilinear dose sampling and
// contour projection rules as the Rust reference implementation in
// rust/cli/src/slice_view.rs.

function decodeBase64 (base64) {
  const bin = atob(base64)
  const bytes = new Uint8Array(bin.length)
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i)
  return bytes
}

// DICOM pixel data is little-endian; the viewer runs on little-endian hosts
// so the raw bytes can be viewed directly as typed arrays.
export function decodeVolume (json) {
  const bytes = decodeBase64(json.voxels)
  const voxels = new Int16Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 2)
  return {
    columns: json.columns,
    rows: json.rows,
    slices: json.slices,
    spacing: json.spacing,
    origin: json.origin,
    voxels
  }
}

export function decodeDose (json) {
  const bytes = decodeBase64(json.values)
  const values = new Float32Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 4)
  return {
    columns: json.columns,
    rows: json.rows,
    slices: json.slices,
    spacing: json.spacing,
    origin: json.origin,
    cd: json.columnDirection,
    rd: json.rowDirection,
    sd: json.sliceDirection,
    values,
    max: json.max
  }
}

export function decodeRois (json) {
  return json
}

const ROI_COLORS = [
  [255, 80, 80],
  [80, 189, 255],
  [80, 220, 100],
  [255, 193, 80],
  [186, 130, 255],
  [80, 240, 200],
  [255, 130, 200],
  [210, 210, 90],
  [255, 160, 80],
  [130, 220, 255],
  [160, 255, 130],
  [255, 120, 120],
  [200, 160, 255],
  [120, 255, 255],
  [255, 220, 120],
  [220, 120, 255]
]

function roiColor (index) {
  return ROI_COLORS[index % ROI_COLORS.length]
}

function makeLut (window, level) {
  const lut = new Uint8ClampedArray(65536)
  const half = window / 2
  const scale = 255 / window
  for (let i = 0; i < 65536; i++) {
    const hu = i - 32768
    const v = (hu - (level - half)) * scale
    lut[i] = v < 0 ? 0 : v > 255 ? 255 : v
  }
  return lut
}

function doseColor (t) {
  let r, g, b
  if (t < 0.25) {
    r = 0; g = t / 0.25; b = 1
  } else if (t < 0.5) {
    r = 0; g = 1; b = 1 - (t - 0.25) / 0.25
  } else if (t < 0.75) {
    r = (t - 0.5) / 0.25; g = 1; b = 0
  } else {
    r = 1; g = 1 - (t - 0.75) / 0.25; b = 0
  }
  return [r * 255, g * 255, b * 255]
}

function blend (base, overlay, alpha) {
  return Math.round(base * (1 - alpha) + overlay * alpha)
}

function sampleDose (dose, x, y, z) {
  const nx = dose.columns
  const ny = dose.rows
  const nz = dose.slices
  const px = x - dose.origin[0]
  const py = y - dose.origin[1]
  const pz = z - dose.origin[2]
  const ix = (px * dose.cd[0] + py * dose.cd[1] + pz * dose.cd[2]) / dose.spacing[0]
  const iy = (px * dose.rd[0] + py * dose.rd[1] + pz * dose.rd[2]) / dose.spacing[1]
  const iz = (px * dose.sd[0] + py * dose.sd[1] + pz * dose.sd[2]) / dose.spacing[2]

  const x0 = Math.floor(ix)
  const y0 = Math.floor(iy)
  const z0 = Math.floor(iz)
  if (x0 < 0 || y0 < 0 || z0 < 0 || x0 + 1 >= nx || y0 + 1 >= ny || z0 + 1 >= nz) return 0
  const fx = ix - x0
  const fy = iy - y0
  const fz = iz - z0

  const at = (xi, yi, zi) => dose.values[(zi * ny + yi) * nx + xi]
  const c000 = at(x0, y0, z0)
  const c100 = at(x0 + 1, y0, z0)
  const c010 = at(x0, y0 + 1, z0)
  const c110 = at(x0 + 1, y0 + 1, z0)
  const c001 = at(x0, y0, z0 + 1)
  const c101 = at(x0 + 1, y0, z0 + 1)
  const c011 = at(x0, y0 + 1, z0 + 1)
  const c111 = at(x0 + 1, y0 + 1, z0 + 1)

  const c00 = c000 * (1 - fx) + c100 * fx
  const c10 = c010 * (1 - fx) + c110 * fx
  const c01 = c001 * (1 - fx) + c101 * fx
  const c11 = c011 * (1 - fx) + c111 * fx
  const c0 = c00 * (1 - fy) + c10 * fy
  const c1 = c01 * (1 - fy) + c11 * fy
  return c0 * (1 - fz) + c1 * fz
}

function setPixel (rgba, width, height, x, y, color) {
  if (x < 0 || y < 0 || x >= width || y >= height) return
  const o = (y * width + x) * 4
  rgba[o] = color[0]
  rgba[o + 1] = color[1]
  rgba[o + 2] = color[2]
  rgba[o + 3] = 255
}

function drawLine (rgba, width, height, start, end, color) {
  const steps = Math.ceil(Math.max(Math.abs(end[0] - start[0]), Math.abs(end[1] - start[1])) * 2)
  if (steps <= 0) return
  for (let step = 0; step <= steps; step++) {
    const t = step / steps
    const x = start[0] + (end[0] - start[0]) * t
    const y = start[1] + (end[1] - start[1]) * t
    setPixel(rgba, width, height, Math.round(x), Math.round(y), color)
  }
}

function drawCrosshair (rgba, width, height, cx, cy, color) {
  for (let dx = -3; dx <= 3; dx++) setPixel(rgba, width, height, cx + dx, cy, color)
  for (let dy = -3; dy <= 3; dy++) setPixel(rgba, width, height, cx, cy + dy, color)
}

function overlayDoseAxial (rgba, vol, dose, zmm, maxDose) {
  if (maxDose <= 0) return
  const cols = vol.columns
  const rows = vol.rows
  const alpha = 0.45
  for (let row = 0; row < rows; row++) {
    const y = vol.origin[1] + row * vol.spacing[1]
    const rowBase = row * cols
    for (let col = 0; col < cols; col++) {
      const x = vol.origin[0] + col * vol.spacing[0]
      const d = sampleDose(dose, x, y, zmm)
      if (d <= 0) continue
      const t = Math.min(1, Math.max(0, d / maxDose))
      const [r, g, b] = doseColor(t)
      const o = (rowBase + col) * 4
      rgba[o] = blend(rgba[o], r, alpha)
      rgba[o + 1] = blend(rgba[o + 1], g, alpha)
      rgba[o + 2] = blend(rgba[o + 2], b, alpha)
    }
  }
}

function overlayDoseCoronal (rgba, vol, dose, ymm, maxDose) {
  if (maxDose <= 0) return
  const cols = vol.columns
  const srcH = vol.slices
  const alpha = 0.45
  for (let z = 0; z < srcH; z++) {
    const zmm = vol.origin[2] + z * vol.spacing[2]
    const outRow = srcH - 1 - z
    const rowBase = outRow * cols
    for (let x = 0; x < cols; x++) {
      const xmm = vol.origin[0] + x * vol.spacing[0]
      const d = sampleDose(dose, xmm, ymm, zmm)
      if (d <= 0) continue
      const t = Math.min(1, Math.max(0, d / maxDose))
      const [r, g, b] = doseColor(t)
      const o = (rowBase + x) * 4
      rgba[o] = blend(rgba[o], r, alpha)
      rgba[o + 1] = blend(rgba[o + 1], g, alpha)
      rgba[o + 2] = blend(rgba[o + 2], b, alpha)
    }
  }
}

function overlayDoseSagittal (rgba, vol, dose, xmm, maxDose) {
  if (maxDose <= 0) return
  const rows = vol.rows
  const srcH = vol.slices
  const alpha = 0.45
  for (let z = 0; z < srcH; z++) {
    const zmm = vol.origin[2] + z * vol.spacing[2]
    const outRow = srcH - 1 - z
    const rowBase = outRow * rows
    for (let y = 0; y < rows; y++) {
      const ymm = vol.origin[1] + y * vol.spacing[1]
      const d = sampleDose(dose, xmm, ymm, zmm)
      if (d <= 0) continue
      const t = Math.min(1, Math.max(0, d / maxDose))
      const [r, g, b] = doseColor(t)
      const o = (rowBase + y) * 4
      rgba[o] = blend(rgba[o], r, alpha)
      rgba[o + 1] = blend(rgba[o + 1], g, alpha)
      rgba[o + 2] = blend(rgba[o + 2], b, alpha)
    }
  }
}

function overlayContoursAxial (rgba, vol, rois, zmm, tolerance) {
  for (let roiIndex = 0; roiIndex < rois.length; roiIndex++) {
    const roi = rois[roiIndex]
    const color = roi.color || roiColor(roiIndex)
    for (const contour of roi.contours) {
      const points = contour.points
      if (!points.length) continue
      if (points.length === 1) {
        const point = points[0]
        if (Math.abs(point[2] - zmm) <= tolerance) {
          const cx = Math.round((point[0] - vol.origin[0]) / vol.spacing[0])
          const cy = Math.round((point[1] - vol.origin[1]) / vol.spacing[1])
          drawCrosshair(rgba, vol.columns, vol.rows, cx, cy, color)
        }
        continue
      }
      const projected = points.map(p => [
        (p[0] - vol.origin[0]) / vol.spacing[0],
        (p[1] - vol.origin[1]) / vol.spacing[1]
      ])
      let avgZ = 0
      for (const p of points) avgZ += p[2]
      avgZ /= points.length
      if (Math.abs(avgZ - zmm) > tolerance) continue
      const first = projected[0]
      let prev = first
      for (let i = 1; i < projected.length; i++) {
        drawLine(rgba, vol.columns, vol.rows, prev, projected[i], color)
        prev = projected[i]
      }
      drawLine(rgba, vol.columns, vol.rows, prev, first, color)
    }
  }
}

function overlayContoursMpr (rgba, vol, rois, axis, planeMm, tolerance, width, height) {
  // axis: 1 = coronal (y fixed), 2 = sagittal (x fixed)
  const project = (p) => {
    const zIndex = (p[2] - vol.origin[2]) / vol.spacing[2]
    const row = (height - 1) - zIndex
    const col = axis === 1
      ? (p[0] - vol.origin[0]) / vol.spacing[0]
      : (p[1] - vol.origin[1]) / vol.spacing[1]
    return [col, row]
  }

  for (let roiIndex = 0; roiIndex < rois.length; roiIndex++) {
    const roi = rois[roiIndex]
    const color = roi.color || roiColor(roiIndex)
    for (const contour of roi.contours) {
      const points = contour.points
      const n = points.length
      if (n === 0) continue
      if (n === 1) {
        const point = points[0]
        const coordinate = axis === 1 ? point[1] : point[0]
        if (Math.abs(coordinate - planeMm) <= tolerance) {
          const [col, row] = project(point)
          drawCrosshair(rgba, width, height, Math.round(col), Math.round(row), color)
        }
        continue
      }
      if (n < 2) continue
      const hits = []
      for (let index = 0; index < n; index++) {
        const a = points[index]
        const b = points[(index + 1) % n]
        const va = axis === 1 ? a[1] : a[0]
        const vb = axis === 1 ? b[1] : b[0]
        if (Math.abs(va - planeMm) <= tolerance && Math.abs(vb - planeMm) <= tolerance) {
          drawLine(rgba, width, height, project(a), project(b), color)
          continue
        }
        if ((va - planeMm) * (vb - planeMm) < 0) {
          const t = (planeMm - va) / (vb - va)
          hits.push([
            a[0] + t * (b[0] - a[0]),
            a[1] + t * (b[1] - a[1]),
            a[2] + t * (b[2] - a[2])
          ])
        }
      }
      for (const p of hits) {
        const [col, row] = project(p)
        const cx = Math.round(col)
        const cy = Math.round(row)
        for (let dx = 0; dx < 2; dx++) {
          for (let dy = 0; dy < 2; dy++) {
            setPixel(rgba, width, height, cx + dx, cy + dy, color)
          }
        }
      }
    }
  }
}

function resizeVertical (rgba, width, srcH, dstH) {
  if (srcH === dstH) return rgba
  const out = new Uint8ClampedArray(width * dstH * 4)
  for (let dstRow = 0; dstRow < dstH; dstRow++) {
    const srcRow = Math.floor(dstRow * srcH / dstH)
    out.set(rgba.subarray(srcRow * width * 4, (srcRow + 1) * width * 4), dstRow * width * 4)
  }
  return out
}

function renderAxial (state, index) {
  const vol = state.vol
  const window = state.window
  const level = state.level
  const cols = vol.columns
  const rows = vol.rows
  const frame = cols * rows
  const z = Math.min(Math.max(index, 0), vol.slices - 1)
  const base = z * frame
  const lut = makeLut(window, level)
  const rgba = new Uint8ClampedArray(frame * 4)
  for (let i = 0; i < frame; i++) {
    const g = lut[vol.voxels[base + i] + 32768]
    const o = i * 4
    rgba[o] = g
    rgba[o + 1] = g
    rgba[o + 2] = g
    rgba[o + 3] = 255
  }
  const zmm = vol.origin[2] + z * vol.spacing[2]
  if (state.dose) overlayDoseAxial(rgba, vol, state.dose, zmm, state.dose.max)
  if (state.rois) overlayContoursAxial(rgba, vol, state.rois, zmm, vol.spacing[2] * 0.6)
  return { width: cols, height: rows, pixels: rgba }
}

function renderCoronal (state, index) {
  const vol = state.vol
  const window = state.window
  const level = state.level
  const cols = vol.columns
  const srcH = vol.slices
  const y = Math.min(Math.max(index, 0), vol.rows - 1)
  const lut = makeLut(window, level)
  const rgba = new Uint8ClampedArray(cols * srcH * 4)
  for (let z = 0; z < srcH; z++) {
    const src = z * (vol.rows * vol.columns) + y * vol.columns
    const outRow = srcH - 1 - z
    const rowBase = outRow * cols
    for (let x = 0; x < cols; x++) {
      const g = lut[vol.voxels[src + x] + 32768]
      const o = (rowBase + x) * 4
      rgba[o] = g
      rgba[o + 1] = g
      rgba[o + 2] = g
      rgba[o + 3] = 255
    }
  }
  const ymm = vol.origin[1] + y * vol.spacing[1]
  if (state.dose) overlayDoseCoronal(rgba, vol, state.dose, ymm, state.dose.max)
  if (state.rois) overlayContoursMpr(rgba, vol, state.rois, 1, ymm, vol.spacing[1] * 0.6, cols, srcH)
  const dstH = Math.max(1, Math.min(8192, Math.round(srcH * vol.spacing[2] / vol.spacing[0])))
  return { width: cols, height: dstH, pixels: resizeVertical(rgba, cols, srcH, dstH) }
}

function renderSagittal (state, index) {
  const vol = state.vol
  const window = state.window
  const level = state.level
  const rows = vol.rows
  const srcH = vol.slices
  const x = Math.min(Math.max(index, 0), vol.columns - 1)
  const lut = makeLut(window, level)
  const rgba = new Uint8ClampedArray(rows * srcH * 4)
  for (let z = 0; z < srcH; z++) {
    const src = z * (vol.rows * vol.columns)
    const outRow = srcH - 1 - z
    const rowBase = outRow * rows
    for (let yy = 0; yy < rows; yy++) {
      const g = lut[vol.voxels[src + yy * vol.columns + x] + 32768]
      const o = (rowBase + yy) * 4
      rgba[o] = g
      rgba[o + 1] = g
      rgba[o + 2] = g
      rgba[o + 3] = 255
    }
  }
  const xmm = vol.origin[0] + x * vol.spacing[0]
  if (state.dose) overlayDoseSagittal(rgba, vol, state.dose, xmm, state.dose.max)
  if (state.rois) overlayContoursMpr(rgba, vol, state.rois, 2, xmm, vol.spacing[0] * 0.6, rows, srcH)
  const dstH = Math.max(1, Math.min(8192, Math.round(srcH * vol.spacing[2] / vol.spacing[1])))
  return { width: rows, height: dstH, pixels: resizeVertical(rgba, rows, srcH, dstH) }
}

export function renderSlice (state, axis, index) {
  if (axis === 'axial') return renderAxial(state, index)
  if (axis === 'coronal') return renderCoronal(state, index)
  if (axis === 'sagittal') return renderSagittal(state, index)
  return null
}

export function drawSlice (canvas, rendered, zoom = 1) {
  if (!canvas || !rendered) return
  let width = rendered.width
  let height = rendered.height
  let pixels = rendered.pixels

  // Zoom crops the source image rather than scaling the canvas: the central
  // 1/zoom region is extracted and the (fixed-size) canvas displays it, so
  // zooming in magnifies while zooming out returns to the full field of view.
  if (zoom > 1) {
    const cw = Math.max(1, Math.round(width / zoom))
    const ch = Math.max(1, Math.round(height / zoom))
    const sx = Math.floor((width - cw) / 2)
    const sy = Math.floor((height - ch) / 2)
    const crop = new Uint8ClampedArray(cw * ch * 4)
    for (let y = 0; y < ch; y++) {
      const srcStart = ((sy + y) * width + sx) * 4
      crop.set(pixels.subarray(srcStart, srcStart + cw * 4), y * cw * 4)
    }
    pixels = crop
    width = cw
    height = ch
  }

  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext('2d')
  ctx.putImageData(new ImageData(pixels, width, height), 0, 0)
}
