// PMS Node service: serves the built Vue UI and exposes the conversion task
// queue and viewer API, driving the Rust kernels through the N-API addon
// (node_addon.node). Run with `npm start` (no .exe involved).
//
// Queue model (mirrors PMS): a conversion TASK is the whole source -> output
// job; each patient/archive is an ITEM under that task. Tasks run FIFO, one at
// a time; a task's items run concurrently (PMS_CONCURRENCY workers). Tasks and
// items persist in SQLite and resume after a restart.
import http from 'http'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { Worker } from 'node:worker_threads'
import { createRequire } from 'node:module'
import { DatabaseSync } from 'node:sqlite'

const require = createRequire(import.meta.url)
const __dirname = path.dirname(fileURLToPath(import.meta.url))
const DIST = path.join(__dirname, '..', 'dist')
const DB_FILE = path.join(__dirname, 'pms.db')

let addon
try {
  addon = require('./node_addon.node')
} catch (error) {
  console.error('failed to load node_addon.node (build it with `cargo build -p node-addon`):', error)
  process.exit(1)
}

// ---- SQLite-backed data store ----
const db = new DatabaseSync(DB_FILE)
db.exec(`
  CREATE TABLE IF NOT EXISTS sources (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    tps TEXT NOT NULL DEFAULT 'pinnacle',
    path TEXT NOT NULL,
    data TEXT NOT NULL DEFAULT '',
    output TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
  );
  CREATE TABLE IF NOT EXISTS conversion_tasks (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'queued',
    source TEXT NOT NULL DEFAULT '',
    data TEXT NOT NULL DEFAULT '',
    output TEXT NOT NULL DEFAULT '',
    tps TEXT NOT NULL DEFAULT 'pinnacle',
    plan_id TEXT NOT NULL DEFAULT '',
    total INTEGER NOT NULL DEFAULT 0,
    completed INTEGER NOT NULL DEFAULT 0,
    failed INTEGER NOT NULL DEFAULT 0,
    skipped INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    started_at TEXT,
    finished_at TEXT,
    updated_at TEXT DEFAULT (datetime('now'))
  );
  CREATE TABLE IF NOT EXISTS conversion_task_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL,
    item_index INTEGER NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT '',
    output TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'queued',
    attempts INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    updated_at TEXT DEFAULT (datetime('now')),
    UNIQUE(task_id, item_index)
  );
  CREATE INDEX IF NOT EXISTS idx_conversion_items_queue ON conversion_task_items(task_id, status, item_index);
`)

// Move the previous flat `tasks` table out of the way (kept for reference).
const hasOldTasks = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'tasks'").get()
const hasNewTasks = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'conversion_tasks'").get()
if (hasOldTasks && !hasNewTasks) {
  db.exec('ALTER TABLE tasks RENAME TO tasks_legacy')
}

// One-time migration from the previous JSON store (sources.json) to SQLite.
const LEGACY_SOURCES_FILE = path.join(__dirname, 'sources.json')
if (fs.existsSync(LEGACY_SOURCES_FILE)) {
  try {
    const legacy = JSON.parse(fs.readFileSync(LEGACY_SOURCES_FILE, 'utf8'))
    const count = db.prepare('SELECT COUNT(*) AS n FROM sources').get().n
    if (Array.isArray(legacy) && legacy.length && count === 0) {
      const insert = db.prepare('INSERT INTO sources (id, name, tps, path, data, output) VALUES (?, ?, ?, ?, ?, ?)')
      for (const item of legacy) {
        insert.run(
          String(item.id || newId()),
          (item.name || '').trim(),
          item.tps || 'pinnacle',
          (item.path || '').trim(),
          item.data || '',
          (item.output || '').trim()
        )
      }
      console.log(`migrated ${legacy.length} data source(s) from sources.json to SQLite`)
    }
    fs.rmSync(LEGACY_SOURCES_FILE, { force: true })
  } catch (error) {
    console.error('failed to migrate sources.json:', error)
  }
}

function newId () {
  return `${process.pid}-${Date.now()}-${Math.floor(Math.random() * 1e6)}`
}

function rowToTask (row) {
  return {
    id: row.id,
    name: row.name || '',
    status: row.status,
    source: row.source || '',
    data: row.data || '',
    output: row.output || '',
    tps: row.tps || '',
    planId: row.plan_id || '',
    total: Number(row.total) || 0,
    completed: Number(row.completed) || 0,
    failed: Number(row.failed) || 0,
    skipped: Number(row.skipped) || 0,
    error: row.error || '',
    created_at: row.created_at,
    started_at: row.started_at || null,
    finished_at: row.finished_at || null
  }
}

function rowToItem (row) {
  return {
    id: row.id,
    taskId: row.task_id,
    itemIndex: row.item_index,
    name: row.name || '',
    source: row.source || '',
    output: row.output || '',
    status: row.status,
    attempts: Number(row.attempts) || 0,
    error: row.error || ''
  }
}

function listSources () {
  return db.prepare('SELECT * FROM sources ORDER BY rowid').all()
}

function addSource (item) {
  db.prepare('INSERT INTO sources (id, name, tps, path, data, output) VALUES (?, ?, ?, ?, ?, ?)')
    .run(item.id, item.name, item.tps, item.path, item.data, item.output)
  return listSources()
}

function removeSourceById (id) {
  db.prepare('DELETE FROM sources WHERE id = ?').run(id)
  return listSources()
}

function createConversionTask ({ name, source, data, output, tps, planId, items }) {
  const id = newId()
  db.prepare('INSERT INTO conversion_tasks (id, name, status, source, data, output, tps, plan_id, total) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
    .run(id, name || '', 'queued', source, data || '', output, tps, planId || '', items.length)
  const insertItem = db.prepare('INSERT INTO conversion_task_items (task_id, item_index, name, source, output) VALUES (?, ?, ?, ?, ?)')
  items.forEach((item, index) => {
    insertItem.run(id, index, item.name || '', item.source || '', item.output || '')
  })
  return { id, total: items.length }
}

function listConversionTasks () {
  return db.prepare('SELECT * FROM conversion_tasks ORDER BY rowid').all().map(rowToTask)
}

function getConversionTask (id) {
  const row = db.prepare('SELECT * FROM conversion_tasks WHERE id = ?').get(id)
  return row ? rowToTask(row) : null
}

function listConversionItems (taskId) {
  return db.prepare('SELECT * FROM conversion_task_items WHERE task_id = ? ORDER BY item_index').all(taskId).map(rowToItem)
}

function taskOutputDirs (taskId) {
  return db.prepare('SELECT DISTINCT output FROM conversion_task_items WHERE task_id = ? AND output != \'\'').all(taskId).map((row) => row.output)
}

function removeTaskWithResults (taskId) {
  for (const dir of taskOutputDirs(taskId)) {
    try { fs.rmSync(dir, { recursive: true, force: true }) } catch { /* ignore */ }
  }
  db.prepare('DELETE FROM conversion_task_items WHERE task_id = ?').run(taskId)
  db.prepare('DELETE FROM conversion_tasks WHERE id = ?').run(taskId)
}

function setTask (id, fields) {
  const sets = []
  const values = []
  for (const [key, value] of Object.entries(fields)) {
    sets.push(`${key} = ?`)
    values.push(value)
  }
  if (!sets.length) return
  values.push(id)
  db.prepare(`UPDATE conversion_tasks SET ${sets.join(', ')} WHERE id = ?`).run(...values)
}

function refreshTaskCounters (taskId) {
  const row = db.prepare(`
    SELECT
      (SELECT COUNT(*) FROM conversion_task_items WHERE task_id = ? AND status = 'completed') AS completed,
      (SELECT COUNT(*) FROM conversion_task_items WHERE task_id = ? AND status = 'failed') AS failed,
      (SELECT COUNT(*) FROM conversion_task_items WHERE task_id = ? AND status = 'skipped') AS skipped
  `).get(taskId, taskId, taskId)
  db.prepare("UPDATE conversion_tasks SET completed = ?, failed = ?, skipped = ?, updated_at = ? WHERE id = ?")
    .run(row.completed, row.failed, row.skipped, new Date().toISOString(), taskId)
}

function settleTaskIfDone (taskId) {
  const remaining = db.prepare("SELECT COUNT(*) AS n FROM conversion_task_items WHERE task_id = ? AND status IN ('queued','running')").get(taskId).n
  if (remaining > 0) return null
  refreshTaskCounters(taskId)
  const task = getConversionTask(taskId)
  const status = task.failed > 0 ? 'failed' : 'completed'
  setTask(taskId, {
    status,
    error: task.failed > 0 ? `${task.failed} 项转换失败` : null,
    finished_at: new Date().toISOString()
  })
  return getConversionTask(taskId)
}

function recoverConversionTasks () {
  // Interrupted items go back to queued; tasks left running/queued go back to
  // queued with recomputed counters so the queue resumes where it stopped.
  db.prepare("UPDATE conversion_task_items SET status = 'queued', error = '' WHERE status = 'running'").run()
  const tasks = db.prepare("SELECT id FROM conversion_tasks WHERE status IN ('running','queued')").all()
  for (const row of tasks) {
    refreshTaskCounters(row.id)
    db.prepare("UPDATE conversion_tasks SET status = 'queued', error = NULL, finished_at = NULL WHERE id = ?").run(row.id)
  }
}

// ---- conversion queue ----
const MAX_CONCURRENCY = Math.max(1, Number(process.env.PMS_CONCURRENCY) || 2)
let runningTaskId = null
const activeItems = new Set()

function pumpQueue () {
  if (runningTaskId) return
  const next = db.prepare("SELECT * FROM conversion_tasks WHERE status = 'queued' ORDER BY rowid LIMIT 1").get()
  if (!next) return
  runningTaskId = next.id
  setTask(next.id, { status: 'running', started_at: new Date().toISOString() })
  pumpItems(next.id)
}

function pumpItems (taskId) {
  const task = getConversionTask(taskId)
  if (!task || task.status !== 'running') return
  while (activeItems.size < MAX_CONCURRENCY) {
    const item = claimItem(taskId)
    if (!item) break
    activeItems.add(item.id)
    runItem(taskId, item)
  }
}

function claimItem (taskId) {
  const row = db.prepare("SELECT * FROM conversion_task_items WHERE task_id = ? AND status = 'queued' ORDER BY item_index LIMIT 1").get(taskId)
  if (!row) return null
  const updated = db.prepare("UPDATE conversion_task_items SET status = 'running', attempts = attempts + 1 WHERE id = ? AND status = 'queued'").run(row.id)
  if (updated.changes !== 1) return null
  return rowToItem({ ...row, status: 'running', attempts: Number(row.attempts) + 1 })
}

function runItem (taskId, item) {
  const task = getConversionTask(taskId)
  const worker = new Worker(path.join(__dirname, 'convert-worker.js'), {
    workerData: { taskId, itemId: item.id, tps: task.tps, source: item.source, data: task.data || null, planId: task.planId || null, output: item.output }
  })
  let settled = false
  const settle = (status, error) => {
    if (settled) return
    settled = true
    db.prepare('UPDATE conversion_task_items SET status = ?, error = ? WHERE id = ?').run(status, error || '', item.id)
    worker.terminate()
    activeItems.delete(item.id)
    refreshTaskCounters(taskId)
    const finished = settleTaskIfDone(taskId)
    if (finished) {
      runningTaskId = null
      pumpQueue()
    } else {
      pumpItems(taskId)
    }
  }
  worker.on('message', (result) => {
    if (result && result.ok) settle('completed', '')
    else settle('failed', (result && result.error) || 'conversion failed')
  })
  worker.on('error', (error) => settle('failed', String(error)))
  worker.on('exit', (code) => {
    if (code !== 0 && !settled) settle('failed', `worker exited with code ${code}`)
  })
}

function readBody (req) {
  return new Promise((resolve) => {
    let body = ''
    req.on('data', (chunk) => { body += chunk })
    req.on('end', () => resolve(body))
  })
}

function json (res, value, status = 200) {
  res.statusCode = status
  res.setHeader('Content-Type', 'application/json')
  res.end(JSON.stringify(value))
}

const MIME = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript',
  '.css': 'text/css',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.json': 'application/json',
  '.woff2': 'font/woff2'
}

function serveStatic (req, res) {
  let rel = req.url.split('?')[0]
  if (rel === '/') rel = '/index.html'
  const file = path.join(DIST, path.normalize(rel).replace(/^([/\\])+/, ''))
  if (!file.startsWith(DIST) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
    const index = path.join(DIST, 'index.html')
    if (fs.existsSync(index)) {
      res.setHeader('Content-Type', 'text/html; charset=utf-8')
      res.setHeader('Cache-Control', 'no-store')
      return fs.createReadStream(index).pipe(res)
    }
    res.statusCode = 404
    return res.end('not found')
  }
  const ext = path.extname(file)
  res.setHeader('Content-Type', MIME[ext] || 'application/octet-stream')
  if (ext === '.html') {
    res.setHeader('Cache-Control', 'no-store')
  } else {
    res.setHeader('Cache-Control', 'public, max-age=31536000, immutable')
  }
  fs.createReadStream(file).pipe(res)
}

async function handleApi (req, res, url) {
  const body = await readBody(req)
  let value = {}
  try { value = body ? JSON.parse(body) : {} } catch { /* ignore */ }

  if (url === '/api/add-task') {
    const tps = value.tps || 'pinnacle'
    const source = (value.source || '').trim()
    const output = (value.output || '').trim()
    if (!source) return json(res, { error: 'missing source' }, 400)
    if (!output) return json(res, { error: 'missing output' }, 400)

    // Expand a Pinnacle folder source into one item per patient/archive.
    let units = []
    if (tps === 'pinnacle') {
      try {
        const parsed = JSON.parse(addon.listSourcePatients('pinnacle', source, null))
        if (Array.isArray(parsed)) units = parsed
      } catch { /* fall back to a single item */ }
    }

    let items
    if (units.length) {
      const multi = units.length > 1
      items = units.map((unit) => ({
        name: unit.name || 'source',
        source: unit.path || source,
        output: multi ? path.join(output, unit.name || 'source') : output
      }))
    } else {
      items = [{ name: path.basename(source), source, output }]
    }

    // Re-converting the same source/output overwrites the previous record
    // instead of stacking a duplicate task (and leaves the old files for the
    // workers to overwrite). A matching task that is still running is left
    // alone and the duplicate request is rejected.
    const existing = db.prepare(
      'SELECT * FROM conversion_tasks WHERE tps = ? AND source = ? AND output = ? ORDER BY rowid'
    ).all(tps, source, output)
    const running = existing.find((row) => row.status === 'running')
    if (running) {
      return json(res, { error: '该数据源正在转换中' })
    }
    for (const row of existing) {
      removeTaskWithResults(row.id)
    }

    const task = createConversionTask({
      name: path.basename(source),
      source,
      data: value.data || '',
      output,
      tps,
      planId: value.planId || '',
      items
    })
    pumpQueue()
    return json(res, { id: task.id, total: task.total })
  }

  if (url === '/api/list-tasks') {
    const tasks = listConversionTasks().map((task) => ({ ...task, items: listConversionItems(task.id) }))
    return json(res, tasks)
  }

  if (url === '/api/remove-task') {
    const task = getConversionTask(value.taskId)
    if (!task) return json(res, false)
    if (task.status === 'running') return json(res, false)
    removeTaskWithResults(value.taskId)
    return json(res, true)
  }

  if (url === '/api/remove-result') {
    const itemId = Number(value.itemId)
    const resultPath = String(value.path || '')
    if (!itemId || !resultPath) return json(res, { error: 'missing itemId/path' }, 400)
    const item = db.prepare('SELECT * FROM conversion_task_items WHERE id = ?').get(itemId)
    if (!item) return json(res, false)
    if (item.status === 'running') return json(res, false)
    try { fs.rmSync(resultPath, { recursive: true, force: true }) } catch (error) {
      return json(res, { error: String(error) }, 500)
    }
    db.prepare('DELETE FROM conversion_task_items WHERE id = ?').run(itemId)
    refreshTaskCounters(item.task_id)
    const remaining = db.prepare('SELECT COUNT(*) AS n FROM conversion_task_items WHERE task_id = ?').get(item.task_id).n
    if (remaining === 0) {
      db.prepare('DELETE FROM conversion_tasks WHERE id = ?').run(item.task_id)
    }
    return json(res, true)
  }

  if (url === '/api/viewer-inputs') {
    return json(res, JSON.parse(addon.viewerInputs(value.output || '')))
  }

  if (url === '/api/viewer-volume') {
    try {
      return json(res, JSON.parse(addon.viewerVolume(value.ctDir || '')))
    } catch (error) {
      return json(res, { ok: false, error: String(error) })
    }
  }

  if (url === '/api/viewer-dose') {
    try {
      return json(res, JSON.parse(addon.viewerDose(value.rtdose || '')))
    } catch (error) {
      return json(res, { ok: false, error: String(error) })
    }
  }

  if (url === '/api/viewer-rois') {
    try {
      return json(res, JSON.parse(addon.viewerRois(value.rtstruct || '')))
    } catch (error) {
      return json(res, { ok: false, error: String(error) })
    }
  }

  if (url === '/api/viewer-slice') {
    const result = JSON.parse(addon.renderSlice(
      value.ctDir || '',
      Number(value.index || 0),
      value.rtdose || null,
      value.rtstruct || null,
      Number(value.window ?? 400),
      Number(value.level ?? 40)
    ))
    return json(res, result)
  }

  if (url === '/api/viewer-dvh') {
    const maxDose = value.maxDose != null ? Number(value.maxDose) : null
    const doseStep = value.doseStep != null ? Number(value.doseStep) : null
    const result = addon.dvhFromDicom(value.rtdose || '', value.rtstruct || '', value.roi || [], maxDose, doseStep)
    return json(res, { ok: true, data: JSON.parse(result) })
  }

  if (url === '/api/viewer-bev') {
    const result = JSON.parse(addon.renderBev(
      value.rtplan || '',
      Number(value.beam || 1),
      value.ctDir || null,
      value.cpIndex != null ? Number(value.cpIndex) : null,
      Number(value.zoom ?? 1)
    ))
    return json(res, result)
  }

  if (url === '/api/viewer-ortho') {
    const result = JSON.parse(addon.renderOrthogonal(
      value.ctDir || '',
      value.axis || 'axial',
      Number(value.index ?? -1),
      value.rtdose || null,
      value.rtstruct || null,
      Number(value.window ?? 400),
      Number(value.level ?? 40)
    ))
    return json(res, result)
  }

  if (url === '/api/list-beams') {
    try {
      return json(res, { ok: true, beams: JSON.parse(addon.listBeams(value.rtplan || '')) })
    } catch (error) {
      return json(res, { ok: false, error: String(error) })
    }
  }

  if (url === '/api/plan-info') {
    try {
      return json(res, { ok: true, info: JSON.parse(addon.planInfo(value.rtplan || '')) })
    } catch (error) {
      return json(res, { ok: false, error: String(error) })
    }
  }

  if (url === '/api/native-pick') {
    const picked = addon.nativePick(value.kind || 'folder', value.start || '')
    return json(res, picked ? { ok: true, path: picked } : { ok: true, cancelled: true })
  }

  if (url === '/api/dvh') {
    return json(res, JSON.parse(addon.computeDvh(body)))
  }

  if (url === '/api/list-sources') {
    return json(res, listSources())
  }

  if (url === '/api/add-source') {
    const item = {
      id: newId(),
      name: (value.name || '').trim(),
      tps: value.tps || 'pinnacle',
      path: (value.path || '').trim(),
      data: value.data || '',
      output: (value.output || '').trim()
    }
    if (!item.name) return json(res, { error: 'missing name' }, 400)
    if (!item.path) return json(res, { error: 'missing path' }, 400)
    return json(res, addSource(item))
  }

  if (url === '/api/remove-source') {
    return json(res, removeSourceById(value.id))
  }

  if (url === '/api/list-source-patients') {
    try {
      return json(res, JSON.parse(addon.listSourcePatients(value.tps || 'pinnacle', value.source || '', value.data || null)))
    } catch (error) {
      return json(res, { error: String(error) }, 500)
    }
  }

  if (url === '/api/list-results') {
    const results = []
    const items = db.prepare("SELECT * FROM conversion_task_items WHERE status = 'completed' ORDER BY task_id, item_index").all().map(rowToItem)
    for (const item of items) {
      const task = getConversionTask(item.taskId)
      let sets = []
      try {
        sets = JSON.parse(addon.listResultSets(item.output))
      } catch { /* ignore */ }
      if (sets.length) {
        const decorated = sets.map((set) => ({ ...set, itemId: item.id }))
        results.push({ taskId: item.taskId, source: item.name, tps: task ? task.tps : '', output: item.output, results: decorated })
      }
    }
    return json(res, results)
  }

  return json(res, { error: 'not found' }, 404)
}

const server = http.createServer(async (req, res) => {
  const url = req.url.split('?')[0]
  if (req.method === 'GET' && !url.startsWith('/api/')) {
    return serveStatic(req, res)
  }
  if (req.method === 'POST' && url.startsWith('/api/')) {
    try {
      return await handleApi(req, res, url)
    } catch (error) {
      return json(res, { error: String(error) }, 500)
    }
  }
  res.statusCode = 404
  res.end('not found')
})

const port = Number(process.env.PORT || 8079)
server.listen(port, '127.0.0.1', () => {
  console.log(`PMS Node service: http://127.0.0.1:${port}`)
})

// Resume any queued tasks left over from a previous run.
recoverConversionTasks()
pumpQueue()