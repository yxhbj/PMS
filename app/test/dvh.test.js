import test from 'node:test'
import assert from 'node:assert/strict'

import { DoseGrid, rasterizeContours, computeDvh, generalizedEud, defaultDvhParams } from '../src/lib/dvh/index.js'

function grid2x2x1 (values) {
  assert.equal(values.length, 4)
  return new DoseGrid({
    size: [2, 2, 1],
    spacing: [1, 1, 1],
    origin: [0, 0, 0],
    column_direction: [1, 0, 0],
    row_direction: [0, 1, 0],
    slice_direction: [0, 0, 1],
    values,
    dose_unit: 'Gy'
  })
}

function fullSquareRoi () {
  return {
    name: 'PTV',
    number: 1,
    contours: [{
      points: [
        [0, 0, 0],
        [2, 0, 0],
        [2, 2, 0],
        [0, 2, 0]
      ]
    }]
  }
}

test('fills a square on identity grid', () => {
  const grid = new DoseGrid({
    size: [10, 10, 1],
    spacing: [1, 1, 1],
    origin: [0, 0, 0],
    column_direction: [1, 0, 0],
    row_direction: [0, 1, 0],
    slice_direction: [0, 0, 1],
    values: new Array(100).fill(0),
    dose_unit: 'Gy'
  })
  const contour = {
    points: [
      [1, 1, 0],
      [4, 1, 0],
      [4, 4, 0],
      [1, 4, 0]
    ]
  }
  const voxels = rasterizeContours(grid, [contour])
  assert.equal(voxels.length, 9)
})

test('nested contour preserves hole', () => {
  const grid = new DoseGrid({
    size: [10, 10, 1],
    spacing: [1, 1, 1],
    origin: [0, 0, 0],
    column_direction: [1, 0, 0],
    row_direction: [0, 1, 0],
    slice_direction: [0, 0, 1],
    values: new Array(100).fill(0),
    dose_unit: 'Gy'
  })
  const outer = {
    points: [
      [0, 0, 0],
      [6, 0, 0],
      [6, 6, 0],
      [0, 6, 0]
    ]
  }
  const inner = {
    points: [
      [2, 2, 0],
      [4, 2, 0],
      [4, 4, 0],
      [2, 4, 0]
    ]
  }
  const voxels = rasterizeContours(grid, [outer, inner])
  assert.equal(voxels.length, 32)
})

test('uniform dose yields single step cumulative', () => {
  const grid = grid2x2x1([2, 2, 2, 2])
  const result = computeDvh(grid, fullSquareRoi(), defaultDvhParams())
  assert.ok(Math.abs(result.volume_cc - 0.004) < 1e-9)
  assert.ok(Math.abs(result.min_dose - 2) < 1e-9)
  assert.ok(Math.abs(result.mean_dose - 2) < 1e-9)
  assert.ok(Math.abs(result.d98 - 2) < 0.02)
})

test('mean dose is volume weighted average', () => {
  const grid = grid2x2x1([3, 1, 1, 1])
  const result = computeDvh(grid, fullSquareRoi(), defaultDvhParams())
  assert.ok(Math.abs(result.mean_dose - 1.5) < 1e-9)
})

test('empty ROI errors', () => {
  const grid = grid2x2x1([2, 2, 2, 2])
  const roi = {
    name: 'VOID',
    number: 2,
    contours: [{
      points: [
        [100, 100, 100],
        [101, 100, 100],
        [100, 101, 100]
      ]
    }]
  }
  assert.throws(() => computeDvh(grid, roi, defaultDvhParams()))
})

test('generalized EUD matches mean for a=1', () => {
  assert.ok(Math.abs(generalizedEud([1, 2, 3], 1) - 2) < 1e-12)
})

test('generalized EUD geometric mean for a=0', () => {
  const value = generalizedEud([1, 10], 0)
  assert.ok(Math.abs(value - 3.16227766) < 1e-6)
})
