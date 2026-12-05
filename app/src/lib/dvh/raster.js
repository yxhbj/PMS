// ROI contour rasterization onto the dose grid.
//
// Contours are planar polygons in patient coordinates. Each contour is mapped
// through the grid's affine transform and filled on its nearest slice plane
// using an even-odd scanline rule, which preserves holes defined by nested
// contours. Independent, standard implementation — no vendor code copied.

// Rasterizes `contours` onto `grid`, returning the set of occupied voxel
// linear indices (`k * nx * ny + j * nx + i`).
export function rasterizeContours (grid, contours) {
  const nx = grid.size[0]
  const ny = grid.size[1]
  const nz = grid.size[2]
  const total = nx * ny * nz
  const mask = new Uint8Array(total)

  const slices = new Map()
  for (const contour of contours) {
    if (!contour.points || contour.points.length < 3) continue
    const indices = []
    for (const point of contour.points) {
      const index = grid.worldToIndex(point)
      if (index !== null) indices.push(index)
    }
    if (indices.length < 3) continue

    // All points should share one slice plane for an axial contour; use the
    // mean slice index so slightly off-plane points still land correctly.
    const meanK = indices.reduce((sum, p) => sum + p[2], 0) / indices.length
    const k = Math.round(meanK)
    if (k < 0 || k >= nz) continue

    const poly = indices.map((p) => [p[0], p[1]])
    if (!slices.has(k)) slices.set(k, [])
    slices.get(k).push(poly)
  }

  for (const [k, polygons] of slices) {
    fillPolygons(polygons, k, nx, ny, mask)
  }

  const voxels = []
  for (let index = 0; index < mask.length; index++) {
    if (mask[index]) voxels.push(index)
  }
  return voxels
}

// Even-odd scanline fill across every polygon on slice `k`.
function fillPolygons (polygons, k, nx, ny, mask) {
  let minY = Infinity
  let maxY = -Infinity
  for (const poly of polygons) {
    for (const [, y] of poly) {
      if (y < minY) minY = y
      if (y > maxY) maxY = y
    }
  }
  if (!Number.isFinite(minY)) return

  const yStart = Math.max(Math.floor(minY), 0)
  const yEnd = Math.min(Math.ceil(maxY), ny - 1)

  for (let y = yStart; y <= yEnd; y++) {
    const yc = y + 0.5
    const intersections = []

    for (const poly of polygons) {
      const n = poly.length
      for (let i = 0; i < n; i++) {
        const [x1, y1] = poly[i]
        const [x2, y2] = poly[(i + 1) % n]
        if ((y1 > yc) === (y2 > yc)) continue
        if (Math.abs(y2 - y1) < 1e-12) continue
        const x = x1 + (yc - y1) * (x2 - x1) / (y2 - y1)
        intersections.push(x)
      }
    }

    intersections.sort((a, b) => a - b)
    for (let pair = 0; pair + 1 < intersections.length; pair += 2) {
      const left = intersections[pair]
      const right = intersections[pair + 1]
      const xStart = Math.ceil(left - 0.5)
      const xEnd = Math.floor(right - 0.5)
      for (let x = xStart; x <= xEnd; x++) {
        if (x >= 0 && x < nx) {
          mask[(k * ny + y) * nx + x] = 1
        }
      }
    }
  }
}
