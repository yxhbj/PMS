'use strict'

const { app, BrowserWindow, ipcMain, dialog } = require('electron')
const { spawn } = require('child_process')
const path = require('path')
const fs = require('fs')

let mainWindow = null
const tasks = new Map()
const queue = []
let nextTaskId = 1

function resolvePmsBin () {
  if (process.env.PMS_BIN && fs.existsSync(process.env.PMS_BIN)) {
    return process.env.PMS_BIN
  }
  const candidate = path.join(__dirname, '..', '..', 'target', 'debug', 'pms.exe')
  if (fs.existsSync(candidate)) return candidate
  return 'pms'
}

function listOutputFiles (output) {
  const files = []
  const walk = (dir) => {
    let entries
    try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch (_) { return }
    for (const entry of entries) {
      const full = path.join(dir, entry.name)
      if (entry.isDirectory()) walk(full)
      else if (/\.(dcm|json)$/i.test(entry.name)) files.push(full)
    }
  }
  walk(output)
  files.sort()
  if (files.length > 500) {
    files.length = 500
    files.push('... (truncated)')
  }
  return files
}

function buildArgs (request) {
  const args = []
  if (request.tps === 'pinnacle') {
    args.push('convert', '--input', request.source, '--output', request.output)
  } else {
    args.push('convert-tps', '--tps', request.tps, '--source', request.source, '--output', request.output)
    if (request.planId) args.push('--plan-id', request.planId)
  }
  return args
}

function emit (channel, payload) {
  if (mainWindow && !mainWindow.isDestroyed()) {
    mainWindow.webContents.send(channel, payload)
  }
}

function startTask (taskId) {
  const task = tasks.get(taskId)
  if (!task) return
  task.status = 'running'
  emit('pms:task-update', { taskId, status: 'running' })
  const child = spawn(resolvePmsBin(), buildArgs(task.request), { windowsHide: true })
  task.child = child
  child.stdout.on('data', (data) => {
    task.log += data.toString()
    emit('pms:task-log', { taskId, chunk: data.toString() })
  })
  child.stderr.on('data', (data) => {
    task.log += data.toString()
    emit('pms:task-log', { taskId, chunk: data.toString() })
  })
  child.on('close', (code) => {
    task.status = code === 0 ? 'success' : 'error'
    task.files = listOutputFiles(task.request.output)
    task.child = null
    emit('pms:task-update', { taskId, status: task.status, files: task.files })
    pump()
  })
  child.on('error', (error) => {
    task.status = 'error'
    task.log += String(error)
    task.child = null
    emit('pms:task-update', { taskId, status: 'error' })
    pump()
  })
}

function pump () {
  const running = [...tasks.values()].filter((task) => task.status === 'running').length
  if (running >= 1) return
  const taskId = queue.shift()
  if (taskId != null) startTask(taskId)
}

ipcMain.handle('pms:add-task', (_event, request) => {
  const taskId = String(nextTaskId++)
  tasks.set(taskId, { request, status: 'queued', log: '', files: [] })
  queue.push(taskId)
  pump()
  return taskId
})

ipcMain.handle('pms:list-tasks', () => {
  return [...tasks.entries()].map(([id, task]) => ({
    id,
    source: task.request.source,
    output: task.request.output,
    tps: task.request.tps,
    planId: task.request.planId || '',
    status: task.status,
    log: task.log,
    files: task.files
  }))
})

ipcMain.handle('pms:remove-task', (_event, taskId) => {
  const task = tasks.get(taskId)
  if (task && task.status !== 'running') tasks.delete(taskId)
  const index = queue.indexOf(taskId)
  if (index >= 0) queue.splice(index, 1)
  return true
})

ipcMain.handle('pms:pick-dir', async () => {
  const result = await dialog.showOpenDialog({ properties: ['openDirectory'] })
  return result.canceled ? null : result.filePaths[0]
})

ipcMain.handle('pms:pick-file', async () => {
  const result = await dialog.showOpenDialog({ properties: ['openFile'] })
  return result.canceled ? null : result.filePaths[0]
})

// ---- viewer ----

function collectDcm (dir, out) {
  let entries
  try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch (_) { return }
  for (const entry of entries) {
    const full = path.join(dir, entry.name)
    if (entry.isDirectory()) collectDcm(full, out)
    else if (/\.dcm$/i.test(entry.name)) out.push(full)
  }
}

function findFile (root, regex) {
  const files = []
  collectDcm(root, files)
  return files.find((file) => regex.test(path.basename(file))) || null
}

function findCtDir (root) {
  let found = null
  const walk = (dir) => {
    if (found) return
    let entries
    try { entries = fs.readdirSync(dir, { withFileTypes: true }) } catch (_) { return }
    let hasCt = false
    for (const entry of entries) {
      if (entry.isFile() && /^CT.*\.dcm$/i.test(entry.name)) hasCt = true
    }
    if (hasCt) { found = dir; return }
    for (const entry of entries) {
      if (entry.isDirectory()) walk(path.join(dir, entry.name))
    }
  }
  walk(root)
  return found
}

ipcMain.handle('pms:viewer-inputs', (_event, output) => {
  const ctDir = findCtDir(output)
  let ctCount = 0
  if (ctDir) {
    try {
      ctCount = fs.readdirSync(ctDir).filter((name) => /^CT.*\.dcm$/i.test(name)).length
    } catch (_) {}
  }
  return {
    rtplan: findFile(output, /(^RP\.|RTPLAN)/i),
    rtdose: findFile(output, /(^RD\.|RTDOSE)/i),
    rtstruct: findFile(output, /(^RS\.|RTSTRUCT)/i),
    ctDir,
    ctCount
  }
})

function runPms (args) {
  return new Promise((resolve) => {
    const child = spawn(resolvePmsBin(), args, { windowsHide: true })
    let stdout = ''
    let stderr = ''
    child.stdout.on('data', (data) => { stdout += data.toString() })
    child.stderr.on('data', (data) => { stderr += data.toString() })
    child.on('close', (code) => resolve({ code, stdout, stderr }))
    child.on('error', (error) => resolve({ code: -1, stdout: '', stderr: String(error) }))
  })
}

ipcMain.handle('pms:viewer-bev', async (_event, { rtplan, beam }) => {
  const result = await runPms(['bev', '--input', rtplan, '--beam', String(beam || 1)])
  if (result.code !== 0) return { ok: false, error: result.stderr || result.stdout }
  try { return { ok: true, aperture: JSON.parse(result.stdout) } } catch (error) {
    return { ok: false, error: 'invalid BEV JSON: ' + error }
  }
})

ipcMain.handle('pms:viewer-dvh', async (_event, { rtdose, rtstruct }) => {
  const result = await runPms([
    'dvh', 'from-dicom', '--dose', rtdose, '--structure', rtstruct, '--format', 'json'
  ])
  if (result.code !== 0) return { ok: false, error: result.stderr || result.stdout }
  try { return { ok: true, data: JSON.parse(result.stdout) } } catch (error) {
    return { ok: false, error: 'invalid DVH JSON: ' + error }
  }
})

ipcMain.handle('pms:viewer-drr', async (_event, { ctDir, gantry }) => {
  const output = path.join(ctDir, `_viewer_drr_${Date.now()}.pgm`)
  const result = await runPms([
    'drr', '--input', ctDir, '--gantry', String(gantry || 0), '--output', output
  ])
  if (result.code !== 0) return { ok: false, error: result.stderr || result.stdout }
  try {
    const bytes = fs.readFileSync(output)
    fs.unlinkSync(output)
    return { ok: true, pgm: bytes.toString('base64') }
  } catch (error) {
    return { ok: false, error: String(error) }
  }
})

ipcMain.handle('pms:viewer-slice', async (_event, { ctDir, index, rtdose, rtstruct }) => {
  const output = path.join(ctDir, `_viewer_slice_${Date.now()}.png`)
  const args = ['slice', '--input', ctDir, '--index', String(index || 0), '--output', output]
  if (rtdose) args.push('--dose', rtdose)
  if (rtstruct) args.push('--structure', rtstruct)
  const result = await runPms(args)
  if (result.code !== 0) return { ok: false, error: result.stderr || result.stdout }
  try {
    const bytes = fs.readFileSync(output)
    fs.unlinkSync(output)
    return { ok: true, png: bytes.toString('base64') }
  } catch (error) {
    return { ok: false, error: String(error) }
  }
})

function createWindow () {
  mainWindow = new BrowserWindow({
    width: 1080,
    height: 800,
    backgroundColor: '#0f1419',
    webPreferences: {
      preload: path.join(__dirname, 'preload.cjs'),
      contextIsolation: true,
      nodeIntegration: false
    }
  })
  if (process.env.VITE_DEV_SERVER_URL) {
    mainWindow.loadURL(process.env.VITE_DEV_SERVER_URL)
  } else {
    mainWindow.loadFile(path.join(__dirname, '..', 'dist', 'index.html'))
  }
}

app.whenReady().then(createWindow)

app.on('window-all-closed', () => {
  if (process.platform !== 'darwin') app.quit()
})

app.on('activate', () => {
  if (BrowserWindow.getAllWindows().length === 0) createWindow()
})