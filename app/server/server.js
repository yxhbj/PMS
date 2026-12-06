// PMS Node service: serves the built Vue UI and exposes the task queue and
// viewer API, driving the Rust kernels through the N-API addon
// (node_addon.node). Run with `npm start` (no .exe involved).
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
  CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    data TEXT NOT NULL DEFAULT '',
    output TEXT NOT NULL,
    tps TEXT NOT NULL,
    plan_id TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL,
    log TEXT NOT NULL DEFAULT '',
    files TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL DEFAULT (datetime('now')),
    finished_at TEXT
  );
`)
// Workers do not survive a restart: tasks left in 'running' state are stale.
db.prepare("UPDATE tasks SET status = 'error', log = 'service restarted during conversion', finished_at = ? WHERE status = 'running'")
  .run(new Date().toISOString())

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
    source: row.source,
    data: row.data,
    output: row.output,
    tps: row.tps,
    planId: row.plan_id,
    status: row.status,
    log: row.log,
    files: JSON.parse(row.files || '[]')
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

function listTasks () {
  return db.prepare('SELECT * FROM tasks ORDER BY rowid').all().map(rowToTask)
}

function insertTask (task) {
  db.prepare('INSERT INTO tasks (id, source, data, output, tps, plan_id, status, log, files) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)')
    .run(task.id, task.source, task.data, task.output, task.tps, task.planId, task.status, task.log, JSON.stringify(task.files || []))
}

function getTask (id) {
  const row = db.prepare('SELECT * FROM tasks WHERE id = ?').get(id)
  return row ? rowToTask(row) : null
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
  db.prepare(`UPDATE tasks SET ${sets.join(', ')} WHERE id = ?`).run(...values)
}

function deleteTask (id) {
  db.prepare('DELETE FROM tasks WHERE id = ?').run(id)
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

function startConversion (taskId, tps, source, data, planId, output) {
  const worker = new Worker(path.join(__dirname, 'convert-worker.js'), {
    workerData: { taskId, tps, source, data: data || null, planId: planId || null, output }
  })
  const finish = (fields) => {
    setTask(taskId, { ...fields, finished_at: new Date().toISOString() })
    worker.terminate()
  }
  worker.on('message', (result) => {
    if (result.ok) {
      finish({ status: 'success', log: `converted to ${output}`, files: JSON.stringify(result.files || []) })
    } else {
      finish({ status: 'error', log: result.error || 'conversion failed', files: JSON.stringify(result.files || []) })
    }
  })
  worker.on('error', (error) => {
    setTask(taskId, { status: 'error', log: String(error), finished_at: new Date().toISOString() })
  })
  worker.on('exit', (code) => {
    if (code !== 0) {
      const task = getTask(taskId)
      if (task && task.status === 'running') {
        setTask(taskId, { status: 'error', log: `conversion worker exited with code ${code}`, finished_at: new Date().toISOString() })
      }
    }
  })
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
    const task = {
      id: newId(),
      source,
      data: value.data || '',
      output,
      tps,
      planId: value.planId || '',
      status: 'running',
      log: '',
      files: []
    }
    insertTask(task)
    startConversion(task.id, tps, source, value.data || '', value.planId || '', output)
    return json(res, { id: task.id })
  }

  if (url === '/api/list-tasks') {
    return json(res, listTasks())
  }

  if (url === '/api/remove-task') {
    const task = getTask(value.taskId)
    if (task && task.status !== 'running') {
      deleteTask(value.taskId)
      return json(res, true)
    }
    return json(res, false)
  }

  if (url === '/api/viewer-inputs') {
    return json(res, JSON.parse(addon.viewerInputs(value.output || '')))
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
    const result = addon.dvhFromDicom(value.rtdose || '', value.rtstruct || '', value.roi || [])
    return json(res, { ok: true, data: JSON.parse(result) })
  }

  if (url === '/api/viewer-bev') {
    const result = JSON.parse(addon.renderBev(value.rtplan || '', Number(value.beam || 1), value.ctDir || null))
    return json(res, result)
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
    for (const task of listTasks()) {
      if (task.status !== 'success') continue
      let sets = []
      try {
        sets = JSON.parse(addon.listResultSets(task.output))
      } catch { /* ignore */ }
      results.push({ taskId: task.id, source: task.source, tps: task.tps, output: task.output, results: sets })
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