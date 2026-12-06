// PMS Node service: serves the built Vue UI and exposes the task queue and
// viewer API, driving the Rust kernels through the N-API addon
// (node_addon.node). Run with `npm start` (no .exe involved).
import http from 'http'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { Worker } from 'node:worker_threads'
import { createRequire } from 'node:module'

const require = createRequire(import.meta.url)
const __dirname = path.dirname(fileURLToPath(import.meta.url))
const DIST = path.join(__dirname, '..', 'dist')
const SOURCES_FILE = path.join(__dirname, 'sources.json')

let addon
try {
  addon = require('./node_addon.node')
} catch (error) {
  console.error('failed to load node_addon.node (build it with `cargo build -p node-addon`):', error)
  process.exit(1)
}

const tasks = new Map()
let taskSeq = 0

// ---- data sources (persisted) ----
function loadSources () {
  try {
    return JSON.parse(fs.readFileSync(SOURCES_FILE, 'utf8'))
  } catch {
    return []
  }
}

function saveSources (sources) {
  fs.writeFileSync(SOURCES_FILE, JSON.stringify(sources, null, 2), 'utf8')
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
  worker.on('message', (result) => {
    const task = tasks.get(taskId)
    if (!task) return
    task.files = result.files || []
    if (result.ok) {
      task.status = 'success'
      task.log = `converted to ${output}`
    } else {
      task.status = 'error'
      task.log = result.error || 'conversion failed'
    }
    worker.terminate()
  })
  worker.on('error', (error) => {
    const task = tasks.get(taskId)
    if (task) {
      task.status = 'error'
      task.log = String(error)
    }
  })
  worker.on('exit', (code) => {
    if (code !== 0) {
      const task = tasks.get(taskId)
      if (task && task.status === 'running') {
        task.status = 'error'
        task.log = `conversion worker exited with code ${code}`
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
    const id = `${process.pid}-${++taskSeq}`
    const task = {
      id,
      source,
      data: value.data || '',
      output,
      tps,
      planId: value.planId || '',
      status: 'running',
      log: '',
      files: []
    }
    tasks.set(id, task)
    startConversion(id, tps, source, value.data || '', value.planId || '', output)
    return json(res, { id })
  }

  if (url === '/api/list-tasks') {
    const list = [...tasks.values()].map((t) => ({ ...t }))
    return json(res, list)
  }

  if (url === '/api/remove-task') {
    const task = tasks.get(value.taskId)
    if (task && task.status !== 'running') {
      tasks.delete(value.taskId)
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
    return json(res, loadSources())
  }

  if (url === '/api/add-source') {
    const sources = loadSources()
    const item = {
      id: `${Date.now()}-${Math.floor(Math.random() * 1e6)}`,
      name: (value.name || '').trim(),
      tps: value.tps || 'pinnacle',
      path: (value.path || '').trim(),
      data: value.data || '',
      output: (value.output || '').trim()
    }
    if (!item.name) return json(res, { error: 'missing name' }, 400)
    if (!item.path) return json(res, { error: 'missing path' }, 400)
    sources.push(item)
    saveSources(sources)
    return json(res, sources)
  }

  if (url === '/api/remove-source') {
    const sources = loadSources().filter((s) => s.id !== value.id)
    saveSources(sources)
    return json(res, sources)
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
    for (const task of tasks.values()) {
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