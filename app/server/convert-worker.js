// Conversion worker: runs one conversion task via the N-API addon off the
// Node.js main thread so the HTTP server and task-queue polling stay responsive.
import { parentPort, workerData } from 'worker_threads'
import { createRequire } from 'module'
import fs from 'node:fs'

const require = createRequire(import.meta.url)
const addon = require('./node_addon.node')

const { taskId, tps, source, data, planId, output } = workerData

try {
  // Re-conversion overwrites the previous output for the same record.
  try { fs.rmSync(output, { recursive: true, force: true }) } catch { /* ignore */ }

  let result
  if (tps === 'pinnacle') {
    result = JSON.parse(addon.convertPinnacle(source, output))
  } else {
    result = JSON.parse(addon.convertTps(tps, source, data || null, planId || null, output))
  }
  result.files = addon.listOutputFiles(output)
  parentPort.postMessage({ taskId, ...result })
} catch (error) {
  parentPort.postMessage({ taskId, ok: false, error: String(error), files: [] })
}
