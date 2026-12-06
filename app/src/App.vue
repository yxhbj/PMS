<script setup>
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref } from 'vue'
import { message, notification, theme } from 'ant-design-vue'
import { PlusOutlined, EyeOutlined, DeleteOutlined, FolderOpenOutlined } from '@ant-design/icons-vue'
import { decodeVolume, decodeDose, renderSlice, drawSlice } from './viewerRender.js'

const themeConfig = { algorithm: theme.darkAlgorithm }

const tpsOptions = [
  { value: 'pinnacle', label: 'Pinnacle' },
  { value: 'eclipse', label: 'Eclipse' },
  { value: 'monaco', label: 'Monaco' },
  { value: 'tomo', label: 'TOMO' },
  { value: 'taichi', label: 'TaiChi' },
  { value: 'venusx', label: 'VenusX' },
  { value: 'raystation', label: 'RayStation' }
]

const statusMeta = {
  queued: { label: '排队中', color: 'default' },
  running: { label: '转换中', color: 'processing' },
  completed: { label: '已完成', color: 'success' },
  failed: { label: '失败', color: 'error' },
  cancelled: { label: '已取消', color: 'warning' }
}

const itemStatusMeta = {
  queued: { label: '排队中', color: 'default' },
  running: { label: '转换中', color: 'processing' },
  completed: { label: '成功', color: 'success' },
  failed: { label: '失败', color: 'error' },
  skipped: { label: '跳过', color: 'warning' }
}

const tasks = ref([])

const leftTab = ref('sources')
const leftWidth = ref(480)

function startPaneDrag (event) {
  const startX = event.clientX
  const startWidth = leftWidth.value
  const move = (e) => {
    const next = startWidth + (e.clientX - startX)
    leftWidth.value = Math.min(Math.max(300, next), Math.round(window.innerWidth * 0.75))
  }
  const up = () => {
    document.body.style.cursor = ''
    window.removeEventListener('pointermove', move)
    window.removeEventListener('pointerup', up)
  }
  document.body.style.cursor = 'col-resize'
  window.addEventListener('pointermove', move)
  window.addEventListener('pointerup', up)
}

const selectedSourceId = ref(null)
const selectedTaskId = ref(null)
const selectedResultPath = ref(null)

const sources = ref([])
const sourceFormVisible = ref(false)
const sourceForm = reactive({ name: '', tps: 'pinnacle', path: '', data: '', output: '' })

const results = ref([])

const rightPanel = reactive({
  mode: 'empty', // empty | source | task | viewer
  source: null,
  patients: [],
  patientsLoading: false,
  task: null
})

const viewer = reactive({
  tab: 'ct',
  task: null,
  inputs: null,
  dvh: null,
  bev: null,
  bevUrl: null,
  bevRotate: false,
  vol: null,
  dose: null,
  rois: null,
  sliceIndex: 0,
  coronalIndex: 0,
  sagittalIndex: 0,
  loading: false,
  error: '',
  beam: 1,
  beams: [],
  beamInfo: null,
  planInfo: null,
  cpIndex: 0,
  cpCount: 0,
  dvhMaxDose: null,
  dvhStep: 1.0,
  window: 400,
  level: 40,
  zoom: 1
})

const axialCanvas = ref(null)
const coronalCanvas = ref(null)
const sagittalCanvas = ref(null)

const columns = [
  { title: '数据源', dataIndex: 'source', key: 'source', ellipsis: true },
  { title: 'TPS', dataIndex: 'tps', key: 'tps', width: 80 },
  { title: '状态', key: 'status', width: 90 },
  { title: '进度', key: 'progress', width: 110 },
  { title: '操作', key: 'action', width: 90 }
]

const sourceColumns = [
  { title: '名称', dataIndex: 'name', key: 'name', width: 140 },
  { title: 'TPS', dataIndex: 'tps', key: 'tps', width: 90 },
  { title: '路径', dataIndex: 'path', key: 'path', ellipsis: true },
  { title: '操作', key: 'action', width: 110 }
]

const resultColumns = [
  { title: '结果', key: 'name', ellipsis: true },
  { title: 'TPS', key: 'tps', width: 90 },
  { title: '操作', key: 'action', width: 70 }
]

async function api (name, args = {}) {
  const response = await fetch('/api/' + name, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(args)
  })
  return response.json()
}

function tpsLabel (value) {
  const option = tpsOptions.find((item) => item.value === value)
  return option ? option.label : value
}

function statusOf (task) {
  return statusMeta[task.status] || { label: task.status, color: 'default' }
}

function itemStatusOf (item) {
  return itemStatusMeta[item.status] || { label: item.status, color: 'default' }
}

function shortName (p) {
  const parts = String(p || '').split(/[\\/]/)
  return parts[parts.length - 1] || p
}

const prevStatus = ref({})

const queueSummary = computed(() => {
  const list = tasks.value
  let total = 0
  let done = 0
  let failed = 0
  let running = 0
  let queued = 0
  for (const task of list) {
    total += task.total || 0
    done += task.completed || 0
    failed += task.failed || 0
    running += task.status === 'running' ? 1 : 0
    queued += task.status === 'queued' ? 1 : 0
  }
  const settled = done + failed
  const percent = total ? Math.round((settled / total) * 100) : 0
  return { total, done, failed, running, queued, percent }
})

async function refreshTasks () {
  const list = await api('list-tasks')
  const before = prevStatus.value
  const after = {}
  for (const task of list) {
    after[task.id] = task.status
    const old = before[task.id]
    if (old && old !== task.status) {
      if (task.status === 'completed') {
        notification.success({
          message: '转换完成',
          description: `${shortName(task.source)}（${task.completed}/${task.total}）`
        })
      } else if (task.status === 'failed') {
        notification.error({
          message: '转换失败',
          description: `${shortName(task.source)}\n${task.error || ''}`,
          duration: 0
        })
      }
    }
  }
  prevStatus.value = after
  tasks.value = list
  if (rightPanel.mode === 'task' && rightPanel.task) {
    const active = tasks.value.find((task) => task.id === rightPanel.task.id)
    if (active) {
      rightPanel.task = active
    } else {
      selectedTaskId.value = null
      rightPanel.mode = 'empty'
      rightPanel.task = null
    }
  }
}

function deriveOutput (p) {
  const cleaned = p.replace(/[\\/]+$/, '')
  const sep = Math.max(cleaned.lastIndexOf('\\'), cleaned.lastIndexOf('/'))
  const dot = cleaned.lastIndexOf('.')
  const stem = dot > sep ? cleaned.slice(0, dot) : cleaned
  return stem + '_DICOM'
}

async function convertSource (source) {
  const output = (source.output || '').trim() || deriveOutput(source.path)
  const result = await api('add-task', {
    source: source.path,
    output,
    tps: source.tps,
    planId: '',
    data: source.data || ''
  })
  if (result && result.error) {
    message.warning(result.error)
    return
  }
  await refreshTasks()
  const count = (result && result.total) || 1
  leftTab.value = 'tasks'
  onLeftTabChange('tasks')
  message.success(`已加入转换队列：${count} 个患者`)
}

async function pickSourceNative (target, kind) {
  const start = sourceForm[target] || ''
  const result = await api('native-pick', { kind, start: start.trim() })
  if (result.ok && result.path) {
    sourceForm[target] = result.path
  } else if (result.error) {
    message.error(result.error)
  }
}

async function refreshSources () {
  sources.value = await api('list-sources')
}

function openSourceForm () {
  sourceForm.name = ''
  sourceForm.tps = 'pinnacle'
  sourceForm.path = ''
  sourceForm.data = ''
  sourceForm.output = ''
  sourceFormVisible.value = true
}

async function addSource () {
  if (!sourceForm.name.trim()) { message.warning('请输入数据源名称'); return }
  if (!sourceForm.path.trim()) { message.warning('请选择数据源路径'); return }
  sources.value = await api('add-source', {
    name: sourceForm.name.trim(),
    tps: sourceForm.tps,
    path: sourceForm.path.trim(),
    data: sourceForm.data.trim(),
    output: sourceForm.output.trim()
  })
  sourceFormVisible.value = false
  message.success('已保存数据源')
}

async function removeSource (source) {
  sources.value = await api('remove-source', { id: source.id })
  if (selectedSourceId.value === source.id) {
    selectedSourceId.value = null
    if (rightPanel.mode === 'source' && rightPanel.source && rightPanel.source.id === source.id) {
      rightPanel.mode = 'empty'
      rightPanel.source = null
      rightPanel.patients = []
    }
  }
}

async function refreshResults () {
  try {
    results.value = await api('list-results')
  } catch { /* ignore transient errors */ }
}

const resultRows = computed(() => {
  const rows = []
  for (const task of results.value) {
    for (const result of (task.results || [])) {
      rows.push({ task, result })
    }
  }
  return rows
})

async function removeResult (row) {
  const result = await api('remove-result', {
    taskId: row.task.id,
    itemId: row.result.itemId,
    path: row.result.path
  })
  if (result && (result.ok || result === true)) {
    if (selectedResultPath.value === row.result.path) {
      selectedResultPath.value = null
      rightPanel.mode = 'empty'
    }
    message.success('已删除转换结果')
  } else {
    message.error((result && result.error) || '删除失败')
  }
  await refreshResults()
  await refreshTasks()
}

async function removeTask (task) {
  if (task.status === 'running') return
  await api('remove-task', { taskId: task.id })
  if (selectedTaskId.value === task.id) {
    selectedTaskId.value = null
    if (rightPanel.mode === 'task' && rightPanel.task && rightPanel.task.id === task.id) {
      rightPanel.mode = 'empty'
      rightPanel.task = null
    }
  }
  await refreshTasks()
}

function selectSource (source) {
  selectedSourceId.value = source.id
  rightPanel.mode = 'source'
  rightPanel.source = source
  rightPanel.patients = []
  loadPatients(source)
}

async function loadPatients (source) {
  rightPanel.patientsLoading = true
  try {
    const list = await api('list-source-patients', {
      tps: source.tps,
      source: source.path,
      data: source.data || ''
    })
    rightPanel.patients = Array.isArray(list) ? list : []
  } catch {
    rightPanel.patients = []
  } finally {
    rightPanel.patientsLoading = false
  }
}

function selectTask (task) {
  selectedTaskId.value = task.id
  rightPanel.mode = 'task'
  rightPanel.task = task
}

async function openResultViewer (row) {
  const result = row.result
  selectedResultPath.value = result.path
  rightPanel.mode = 'viewer'
  viewer.task = { source: result.path }
  viewer.tab = 'ct'
  viewer.inputs = {
    ctDir: result.ctDir,
    ctCount: result.ctCount,
    ctRows: result.ctRows,
    ctColumns: result.ctColumns,
    rtdose: result.rtdose,
    rtstruct: result.rtstruct,
    rtplan: result.rtplan
  }
  viewer.dvh = null
  viewer.bev = null
  viewer.bevUrl = null
  viewer.bevRotate = false
  viewer.vol = null
  viewer.dose = null
  viewer.rois = null
  viewer.sliceIndex = 0
  viewer.coronalIndex = Math.max(0, Math.floor(((result.ctRows || 1) - 1) / 2))
  viewer.sagittalIndex = Math.max(0, Math.floor(((result.ctColumns || 1) - 1) / 2))
  viewer.beam = 1
  viewer.beams = []
  viewer.beamInfo = null
  viewer.planInfo = null
  viewer.cpIndex = 0
  viewer.cpCount = 0
  viewer.window = 400
  viewer.level = 40
  viewer.zoom = 1
  viewer.error = ''
  loadViewerTab()
}

function onLeftTabChange (key) {
  if (key === 'sources') {
    if (selectedSourceId.value) {
      const source = sources.value.find((item) => item.id === selectedSourceId.value)
      if (source) { selectSource(source); return }
    }
    if (sources.value.length) { selectSource(sources.value[0]); return }
    rightPanel.mode = 'empty'
  } else if (key === 'tasks') {
    if (selectedTaskId.value) {
      const task = tasks.value.find((item) => item.id === selectedTaskId.value)
      if (task) { selectTask(task); return }
    }
    if (tasks.value.length) { selectTask(tasks.value[0]); return }
    rightPanel.mode = 'empty'
  } else if (key === 'results') {
    if (selectedResultPath.value) {
      const row = resultRows.value.find((item) => item.result.path === selectedResultPath.value)
      if (row) { openResultViewer(row); return }
    }
    if (resultRows.value.length) { openResultViewer(resultRows.value[0]); return }
    rightPanel.mode = 'empty'
  }
}

async function loadViewerTab () {
  if (!viewer.inputs) return
  viewer.loading = true
  viewer.error = ''
  try {
    if (viewer.tab === 'ct') {
      if (!viewer.inputs.ctDir) { viewer.error = '输出中未找到 CT 目录'; return }
      await loadCtImages()
    } else if (viewer.tab === 'dvh') {
      if (!viewer.inputs.rtdose || !viewer.inputs.rtstruct) { viewer.error = '输出中未找到 RTDOSE / RTSTRUCT 文件'; return }
      const [dvh, plan] = await Promise.all([
        api('viewer-dvh', {
          rtdose: viewer.inputs.rtdose,
          rtstruct: viewer.inputs.rtstruct,
          maxDose: viewer.dvhMaxDose || null,
          doseStep: viewer.dvhStep || null
        }),
        viewer.inputs.rtplan ? api('plan-info', { rtplan: viewer.inputs.rtplan }) : Promise.resolve(null)
      ])
      if (!dvh.ok) viewer.error = dvh.error
      else viewer.dvh = dvh.data
      if (plan && plan.ok) viewer.planInfo = plan.info
    } else if (viewer.tab === 'bev') {
      if (!viewer.inputs.rtplan) { viewer.error = '输出中未找到 RTPLAN 文件'; return }
      if (!viewer.beams.length) {
        const beams = await api('list-beams', { rtplan: viewer.inputs.rtplan })
        if (beams.ok) {
          viewer.beams = beams.beams || []
          viewer.beamInfo = viewer.beams.find((b) => b.beam_number === viewer.beam) || null
          viewer.cpCount = (viewer.beamInfo && viewer.beamInfo.deliverable_control_points) || 0
          viewer.cpIndex = 0
        }
      }
      const result = await api('viewer-bev', {
        rtplan: viewer.inputs.rtplan,
        beam: viewer.beam,
        ctDir: viewer.inputs.ctDir || '',
        cpIndex: viewer.cpIndex,
        zoom: viewer.zoom
      })
      if (!result.ok) viewer.error = result.error
      else if (result.png) viewer.bevUrl = 'data:image/png;base64,' + result.png
    }
  } finally {
    viewer.loading = false
  }
}

function onViewerTab (key) {
  viewer.tab = key
  loadViewerTab()
}

async function loadCtImages () {
  if (!viewer.inputs || !viewer.inputs.ctDir) return
  if (viewer.vol) {
    renderAllCt()
    return
  }
  try {
    const [volJson, doseJson, roisJson] = await Promise.all([
      api('viewer-volume', { ctDir: viewer.inputs.ctDir }),
      viewer.inputs.rtdose ? api('viewer-dose', { rtdose: viewer.inputs.rtdose }) : Promise.resolve(null),
      viewer.inputs.rtstruct ? api('viewer-rois', { rtstruct: viewer.inputs.rtstruct }) : Promise.resolve(null)
    ])
    if (!volJson || !volJson.voxels) {
      viewer.error = (volJson && volJson.error) || 'CT 体积加载失败'
      return
    }
    viewer.vol = decodeVolume(volJson)
    viewer.dose = doseJson && doseJson.values ? decodeDose(doseJson) : null
    viewer.rois = Array.isArray(roisJson) ? roisJson : null
    await nextTick()
    renderAllCt()
  } catch (error) {
    viewer.error = String(error)
  }
}

function renderCtCanvas (axis) {
  if (!viewer.vol) return
  const state = {
    vol: viewer.vol,
    dose: viewer.dose,
    rois: viewer.rois,
    window: viewer.window,
    level: viewer.level
  }
  const index = axis === 'axial'
    ? viewer.sliceIndex
    : axis === 'coronal' ? viewer.coronalIndex : viewer.sagittalIndex
  const rendered = renderSlice(state, axis, index)
  const canvas = axis === 'axial'
    ? axialCanvas.value
    : axis === 'coronal' ? coronalCanvas.value : sagittalCanvas.value
  drawSlice(canvas, rendered, axis === 'axial' ? viewer.zoom : 1)
}

function renderAllCt () {
  renderCtCanvas('axial')
  renderCtCanvas('coronal')
  renderCtCanvas('sagittal')
}

function scheduleCtSlice (axis) {
  renderCtCanvas(axis)
}

async function selectBeam (beam) {
  viewer.beam = beam.beam_number
  viewer.beamInfo = beam
  viewer.cpCount = beam.deliverable_control_points || 0
  viewer.cpIndex = 0
  await loadViewerTab()
}

async function pageControlPoint (delta) {
  if (!viewer.cpCount) return
  const next = viewer.cpIndex + delta
  if (next < 0 || next >= viewer.cpCount) return
  viewer.cpIndex = next
  await loadViewerTab()
}

const wlPresets = [
  { label: '软组织', window: 400, level: 40 },
  { label: '肺', window: 1500, level: -600 },
  { label: '骨', window: 2000, level: 500 },
  { label: '脑', window: 80, level: 40 },
  { label: '纵隔', window: 350, level: 50 }
]

function applyWlPreset (preset) {
  viewer.window = preset.window
  viewer.level = preset.level
  renderAllCt()
}

function applyWlChange () {
  renderAllCt()
}

function zoomBy (factor) {
  viewer.zoom = Math.min(8, Math.max(0.25, Math.round(viewer.zoom * factor * 100) / 100))
  applyZoom()
}

function resetZoom () {
  viewer.zoom = 1
  applyZoom()
}

function applyZoom () {
  if (viewer.tab === 'ct') renderCtCanvas('axial')
  else if (viewer.tab === 'bev') loadViewerTab()
}

const dvhColumns = [
  { title: 'ROI', key: 'roi', dataIndex: 'roi', ellipsis: true },
  { title: 'D98', key: 'd98', dataIndex: 'd98', width: 64 },
  { title: 'D95', key: 'd95', dataIndex: 'd95', width: 64 },
  { title: 'D50', key: 'd50', dataIndex: 'd50', width: 64 },
  { title: 'D2', key: 'd2', dataIndex: 'd2', width: 64 },
  { title: '平均', key: 'mean', dataIndex: 'mean', width: 64 }
]

const dvhRows = computed(() => {
  const results = (viewer.dvh && viewer.dvh.results) || []
  return results.map((r) => ({
    roi: r.roi_name,
    d98: r.d98 != null ? r.d98.toFixed(2) : '-',
    d95: r.d95 != null ? r.d95.toFixed(2) : '-',
    d50: r.d50 != null ? r.d50.toFixed(2) : '-',
    d2: r.d2 != null ? r.d2.toFixed(2) : '-',
    mean: r.mean_dose != null ? r.mean_dose.toFixed(2) : '-'
  }))
})

const dvhSvg = computed(() => {
  const results = (viewer.dvh && viewer.dvh.results) || []
  if (!results.length) return ''
  const W = 760
  const H = 760
  const padL = 62
  const padB = 46
  const padT = 18
  const padR = 18
  const maxDose = Math.max(...results.map((r) => Math.max(...r.cumulative.map((p) => p.dose))))
  const x = (d) => padL + (d / maxDose) * (W - padL - padR)
  const y = (v) => padT + (1 - v) * (H - padT - padB)
  const colors = ['#58a6ff', '#3fb950', '#f0883e', '#d2a8ff', '#ff7b72', '#79c0ff']
  const colorOf = (r, i) => {
    const c = r.color
    if (c && c.length === 3) return `rgb(${c[0]},${c[1]},${c[2]})`
    return colors[i % colors.length]
  }
  let polylines = ''
  results.forEach((r, i) => {
    const pts = r.cumulative.map((p) => `${x(p.dose).toFixed(1)},${y(p.volume).toFixed(1)}`).join(' ')
    polylines += `<polyline points="${pts}" fill="none" stroke="${colorOf(r, i)}" stroke-width="2"/>`
  })
  let yTicks = ''
  for (let f = 0; f <= 1.0001; f += 0.2) {
    yTicks += `<line x1="${padL}" y1="${y(f)}" x2="${W - padR}" y2="${y(f)}" stroke="#30363d"/><text x="${padL - 6}" y="${y(f) + 4}" text-anchor="end" font-size="11" fill="#8b949e">${Math.round(f * 100)}%</text>`
  }
  let xTicks = ''
  for (let d = 0; d <= maxDose + 1e-9; d += maxDose / 5) {
    xTicks += `<text x="${x(d)}" y="${H - padB + 18}" text-anchor="middle" font-size="11" fill="#8b949e">${d.toFixed(1)}</text>`
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}" style="width:100%;height:100%;background:#0d1117">
    <text x="${padL}" y="${padT - 2}" font-size="11" fill="#8b949e">体积百分比</text>
    <text x="${(W - padL - padR) / 2 + padL}" y="${H - 6}" text-anchor="middle" font-size="11" fill="#8b949e">剂量 (Gy)</text>
    ${yTicks}${xTicks}${polylines}
  </svg>`
})

const bevSvg = computed(() => {
  const a = viewer.bev
  if (!a) return ''
  const range = Math.max(Math.abs(a.jaw_x1), Math.abs(a.jaw_x2), Math.abs(a.jaw_y1), Math.abs(a.jaw_y2), 150) + 15
  const size = 440
  const scale = size / (2 * range)
  const cx = range * scale
  const cy = range * scale
  const X = (v) => cx + v * scale
  const Y = (v) => cy - v * scale
  let leaves = ''
  a.mlc.forEach((leaf) => {
    const [x1, x2, y1, y2] = leaf
    leaves += `<rect x="${X(x1).toFixed(1)}" y="${Y(y2).toFixed(1)}" width="${((x2 - x1) * scale).toFixed(1)}" height="${((y2 - y1) * scale).toFixed(1)}" fill="#3fb950" fill-opacity="0.55" stroke="#238636"/>`
  })
  const jaws = `<rect x="${X(a.jaw_x1).toFixed(1)}" y="${Y(a.jaw_y2).toFixed(1)}" width="${((a.jaw_x2 - a.jaw_x1) * scale).toFixed(1)}" height="${((a.jaw_y2 - a.jaw_y1) * scale).toFixed(1)}" fill="none" stroke="#f0883e" stroke-width="2.5"/>`
  const cross = `<line x1="${cx}" y1="0" x2="${cx}" y2="${size}" stroke="#30363d"/><line x1="0" y1="${cy}" x2="${size}" y2="${cy}" stroke="#30363d"/>`
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}" style="width:100%;height:100%;background:#0d1117">
    ${cross}${leaves}${jaws}
    <text x="${cx + 6}" y="${cy - 6}" font-size="12" fill="#8b949e">X1=${a.jaw_x1.toFixed(1)} / X2=${a.jaw_x2.toFixed(1)} / Y1=${a.jaw_y1.toFixed(1)} / Y2=${a.jaw_y2.toFixed(1)} mm</text>
  </svg>`
})

let pollTimer = null
onMounted(async () => {
  await refreshTasks()
  await refreshSources()
  await refreshResults()
  pollTimer = setInterval(() => {
    refreshTasks()
    refreshResults()
  }, 2000)
})
onBeforeUnmount(() => {
  if (pollTimer) clearInterval(pollTimer)
})
</script>

<template>
  <a-config-provider :theme="themeConfig">
  <div class="page">
    <div class="layout">
      <div class="left" :style="{ flex: '0 0 ' + leftWidth + 'px' }">
        <a-card class="panel left-panel" :bordered="false">
          <div class="left-header">
            <h1>PMS 计划资料转换</h1>
            <p class="sub">左侧选择数据源 / 任务 / 转换结果，右侧显示对应详情、日志或查看器。</p>
          </div>
          <a-tabs v-model:activeKey="leftTab" size="small" @change="onLeftTabChange">
            <a-tab-pane key="sources" tab="数据源">
              <div class="toolbar">
                <a-button type="primary" ghost @click="openSourceForm">
                  <template #icon><PlusOutlined /></template>
                  添加数据源
                </a-button>
              </div>
              <a-table
                :columns="sourceColumns"
                :data-source="sources"
                row-key="id"
                :pagination="false"
                size="small"
                :locale="{ emptyText: '暂无数据源，可保存常用文件夹/归档后一键转换' }"
                :custom-row="(record) => ({ onClick: () => selectSource(record) })"
                :row-class-name="(record) => record.id === selectedSourceId ? 'clickable-row selected-row' : 'clickable-row'"
              >
                <template #bodyCell="{ column, record }">
                  <template v-if="column.key === 'tps'">{{ tpsLabel(record.tps) }}</template>
                  <template v-else-if="column.key === 'action'">
                    <a-space>
                      <a-button size="small" type="link" @click.stop="convertSource(record)">转换</a-button>
                      <a-button size="small" type="text" danger @click.stop="removeSource(record)">
                        <template #icon><DeleteOutlined /></template>
                      </a-button>
                    </a-space>
                  </template>
                </template>
              </a-table>
            </a-tab-pane>

            <a-tab-pane key="tasks" tab="任务队列">
              <template v-if="queueSummary.total">
                <div class="queue-summary">
                  共 {{ queueSummary.total }} · 成功 {{ queueSummary.done }} · 失败 {{ queueSummary.failed }} · 转换中 {{ queueSummary.running }} · 排队 {{ queueSummary.queued }}
                </div>
                <a-progress :percent="queueSummary.percent" size="small" :status="queueSummary.failed ? 'exception' : undefined" />
              </template>
              <a-table
                :columns="columns"
                :data-source="tasks"
                row-key="id"
                :pagination="false"
                size="small"
                :locale="{ emptyText: '暂无任务，点击数据源的「转换」开始' }"
                :custom-row="(record) => ({ onClick: () => selectTask(record) })"
                :row-class-name="(record) => record.id === selectedTaskId ? 'clickable-row selected-row' : 'clickable-row'"
              >
                <template #bodyCell="{ column, record }">
                  <template v-if="column.key === 'tps'">{{ tpsLabel(record.tps) }}</template>
                  <template v-else-if="column.key === 'status'">
                    <a-tag :color="statusOf(record).color">{{ statusOf(record).label }}</a-tag>
                  </template>
                  <template v-else-if="column.key === 'progress'">
                    <span>{{ record.completed + record.failed }}/{{ record.total }}</span>
                    <span v-if="record.failed" class="task-failed-count"> 失败 {{ record.failed }}</span>
                  </template>
                  <template v-else-if="column.key === 'action'">
                    <a-space>
                      <a-tooltip title="查看详情 / 日志">
                        <a-button size="small" type="text" @click.stop="selectTask(record)">
                          <template #icon><EyeOutlined /></template>
                        </a-button>
                      </a-tooltip>
                      <a-tooltip title="删除">
                        <a-button
                          size="small"
                          type="text"
                          danger
                          :disabled="record.status === 'running'"
                          @click.stop="removeTask(record)"
                        >
                          <template #icon><DeleteOutlined /></template>
                        </a-button>
                      </a-tooltip>
                    </a-space>
                  </template>
                </template>
              </a-table>
            </a-tab-pane>

            <a-tab-pane key="results" tab="转换结果">
              <a-table
                :columns="resultColumns"
                :data-source="resultRows"
                :row-key="(row) => row.result.path"
                :pagination="false"
                size="small"
                :locale="{ emptyText: '暂无转换结果，转换成功后在此浏览' }"
                :custom-row="(record) => ({ onClick: () => openResultViewer(record) })"
                :row-class-name="(record) => record.result.path === selectedResultPath ? 'clickable-row selected-row' : 'clickable-row'"
              >
                <template #bodyCell="{ column, record }">
                  <template v-if="column.key === 'name'">
                    <div class="result-name">{{ record.result.name }}</div>
                    <div v-if="record.result.path" class="result-path">{{ record.result.path }}</div>
                  </template>
                  <template v-else-if="column.key === 'tps'">{{ tpsLabel(record.task.tps) }}</template>
                  <template v-else-if="column.key === 'action'">
                    <a-popconfirm
                      title="删除该转换结果及其文件？"
                      ok-text="删除"
                      cancel-text="取消"
                      @confirm="removeResult(record)"
                    >
                      <a-button size="small" type="text" danger @click.stop>
                        <template #icon><DeleteOutlined /></template>
                      </a-button>
                    </a-popconfirm>
                  </template>
                </template>
              </a-table>
            </a-tab-pane>
          </a-tabs>
        </a-card>
      </div>

      <div class="divider" @pointerdown="startPaneDrag"></div>

      <div class="right">
        <a-card class="panel right-panel" :bordered="false">
          <a-empty
            v-if="rightPanel.mode === 'empty'"
            class="right-empty"
            description="在左侧选择数据源、任务或转换结果，详情将显示在这里"
          />

          <template v-else-if="rightPanel.mode === 'source'">
            <div class="right-detail">
              <a-spin :spinning="rightPanel.patientsLoading">
                <ul v-if="rightPanel.patients.length" class="patient-list">
                  <li v-for="p in rightPanel.patients" :key="p.path">
                    <span class="patient-name">{{ p.name }}</span>
                    <span class="patient-path">{{ p.path }}</span>
                  </li>
                </ul>
                <a-empty v-else-if="!rightPanel.patientsLoading" description="未找到患者 / 备份文件" />
              </a-spin>
            </div>
          </template>

          <template v-else-if="rightPanel.mode === 'task'">
            <div class="right-detail">
              <div class="queue-summary">
                进度 {{ rightPanel.task.completed + rightPanel.task.failed }}/{{ rightPanel.task.total }}
                <span v-if="rightPanel.task.failed"> · 失败 {{ rightPanel.task.failed }}</span>
              </div>
              <a-progress
                :percent="rightPanel.task.total ? Math.round((rightPanel.task.completed + rightPanel.task.failed) / rightPanel.task.total * 100) : 0"
                size="small"
                :status="rightPanel.task.failed ? 'exception' : undefined"
              />
              <ul v-if="rightPanel.task.items && rightPanel.task.items.length" class="patient-list" style="margin-top: 0.75rem">
                <li v-for="item in rightPanel.task.items" :key="item.id">
                  <div class="patient-line">
                    <span class="patient-name">{{ item.name }}</span>
                    <a-tag :color="itemStatusOf(item).color">{{ itemStatusOf(item).label }}</a-tag>
                  </div>
                  <span v-if="item.error" class="patient-path">{{ item.error }}</span>
                </li>
              </ul>
              <a-empty v-else description="无患者明细" />
            </div>
          </template>

          <template v-else>
            <div class="viewer">
              <a-tabs v-model:activeKey="viewer.tab" @change="onViewerTab" size="small">
                <a-tab-pane key="ct" tab="图像 / 剂量 / 轮廓" />
                <a-tab-pane key="bev" tab="BEV" />
                <a-tab-pane key="dvh" tab="DVH" />
              </a-tabs>

              <a-spin :spinning="viewer.loading">
                <div class="viewer-body">
                  <a-alert v-if="viewer.error" type="error" show-icon :message="viewer.error" class="viewer-error" />

                  <template v-else-if="viewer.tab === 'ct'">
                    <div class="split-layout">
                      <div class="split-main">
                        <canvas
                          v-if="viewer.vol"
                          ref="axialCanvas"
                          class="panel-img"
                        ></canvas>
                        <a-empty v-else-if="!viewer.loading" description="暂无 CT 切片" />
                        <div class="canvas-toolbar">
                          <span>层面</span>
                          <a-slider
                            v-model:value="viewer.sliceIndex"
                            :min="0"
                            :max="Math.max(0, (viewer.inputs && viewer.inputs.ctCount ? viewer.inputs.ctCount - 1 : 0))"
                            style="flex: 1; min-width: 160px"
                            @change="scheduleCtSlice('axial')"
                          />
                          <span class="slice-count">{{ viewer.sliceIndex + 1 }} / {{ viewer.inputs ? viewer.inputs.ctCount : 0 }}</span>
                          <span class="zoom-btns">
                            <a-button size="small" @click="zoomBy(0.8)">－</a-button>
                            <a-button size="small" type="text" @click="resetZoom">{{ Math.round(viewer.zoom * 100) }}%</a-button>
                            <a-button size="small" @click="zoomBy(1.25)">＋</a-button>
                          </span>
                        </div>
                      </div>
                      <div class="split-side">
                        <div class="wl-panel">
                          <div class="wl-presets">
                            <a-button
                              v-for="p in wlPresets"
                              :key="p.label"
                              size="small"
                              @click="applyWlPreset(p)"
                            >{{ p.label }}</a-button>
                          </div>
                          <div class="wl-row">
                            <span class="wl-label">窗宽</span>
                            <a-slider
                              v-model:value="viewer.window"
                              :min="1"
                              :max="4000"
                              style="flex: 1"
                              @change="applyWlChange"
                            />
                            <span class="wl-value">{{ viewer.window }}</span>
                          </div>
                          <div class="wl-row">
                            <span class="wl-label">窗位</span>
                            <a-slider
                              v-model:value="viewer.level"
                              :min="-1024"
                              :max="3071"
                              style="flex: 1"
                              @change="applyWlChange"
                            />
                            <span class="wl-value">{{ viewer.level }}</span>
                          </div>
                        </div>
                        <div class="split-cell">
                          <canvas v-if="viewer.vol" ref="coronalCanvas" class="panel-img" />
                          <span class="mpr-tag">冠状位</span>
                          <div class="cell-toolbar">
                            <a-slider
                              v-model:value="viewer.coronalIndex"
                              :min="0"
                              :max="Math.max(0, (viewer.inputs && viewer.inputs.ctRows ? viewer.inputs.ctRows - 1 : 0))"
                              style="flex: 1; min-width: 0"
                              @change="scheduleCtSlice('coronal')"
                            />
                            <span class="slice-count">{{ viewer.coronalIndex + 1 }}/{{ viewer.inputs ? viewer.inputs.ctRows : 0 }}</span>
                          </div>
                        </div>
                        <div class="split-cell">
                          <canvas v-if="viewer.vol" ref="sagittalCanvas" class="panel-img" />
                          <span class="mpr-tag">矢状位</span>
                          <div class="cell-toolbar">
                            <a-slider
                              v-model:value="viewer.sagittalIndex"
                              :min="0"
                              :max="Math.max(0, (viewer.inputs && viewer.inputs.ctColumns ? viewer.inputs.ctColumns - 1 : 0))"
                              style="flex: 1; min-width: 0"
                              @change="scheduleCtSlice('sagittal')"
                            />
                            <span class="slice-count">{{ viewer.sagittalIndex + 1 }}/{{ viewer.inputs ? viewer.inputs.ctColumns : 0 }}</span>
                          </div>
                        </div>
                      </div>
                    </div>
                  </template>

                  <template v-else-if="viewer.tab === 'bev'">
                    <div class="split-layout">
                      <div class="split-main">
                        <img
                          v-if="viewer.bevUrl"
                          :src="viewer.bevUrl"
                          class="panel-img"
                          :style="viewer.bevRotate ? { transform: 'rotate(180deg)' } : null"
                        />
                        <a-empty v-else-if="!viewer.loading" description="暂无 BEV 图像" />
                        <div class="canvas-toolbar">
                          <template v-if="viewer.cpCount > 1">
                            <a-button size="small" :disabled="viewer.cpIndex <= 0" @click="pageControlPoint(-1)">‹</a-button>
                            <span class="slice-count">控制点 {{ viewer.cpIndex + 1 }} / {{ viewer.cpCount }}</span>
                            <a-button size="small" :disabled="viewer.cpIndex >= viewer.cpCount - 1" @click="pageControlPoint(1)">›</a-button>
                          </template>
                          <span class="zoom-btns">
                            <a-button size="small" @click="zoomBy(0.8)">－</a-button>
                            <a-button size="small" type="text" @click="resetZoom">{{ Math.round(viewer.zoom * 100) }}%</a-button>
                            <a-button size="small" @click="zoomBy(1.25)">＋</a-button>
                            <a-button size="small" :type="viewer.bevRotate ? 'primary' : 'default'" @click="viewer.bevRotate = !viewer.bevRotate">旋转180°</a-button>
                          </span>
                        </div>
                      </div>
                      <div class="split-side">
                        <div class="side-title">射束列表</div>
                        <ul v-if="viewer.beams.length" class="beam-list">
                          <li
                            v-for="b in viewer.beams"
                            :key="b.beam_number"
                            :class="{ 'beam-active': viewer.beam === b.beam_number }"
                            @click="selectBeam(b)"
                          >
                            <span class="beam-name">#{{ b.beam_number }} {{ b.beam_name || b.beam_type || '射束' }}</span>
                            <span class="beam-sub">{{ b.nominal_energy }} MV · 机架 {{ b.gantry_deg.toFixed(1) }}°</span>
                          </li>
                        </ul>
                        <a-empty v-else-if="!viewer.loading" description="未读取到射束" />
                        <div v-if="viewer.beamInfo" class="beam-detail">
                          <div class="beam-detail-row"><span>射束号</span><span>#{{ viewer.beamInfo.beam_number }}</span></div>
                          <div class="beam-detail-row"><span>能量</span><span>{{ viewer.beamInfo.nominal_energy ? viewer.beamInfo.nominal_energy + ' MV' : '-' }}</span></div>
                          <div class="beam-detail-row"><span>机架角</span><span>{{ viewer.beamInfo.gantry_deg.toFixed(2) }}°</span></div>
                          <div class="beam-detail-row"><span>准直器角</span><span>{{ viewer.beamInfo.collimator_deg.toFixed(2) }}°</span></div>
                          <div class="beam-detail-row"><span>床角</span><span>{{ viewer.beamInfo.couch_deg.toFixed(2) }}°</span></div>
                          <div class="beam-detail-row"><span>末点权重</span><span>{{ viewer.beamInfo.final_meterset_weight.toFixed(2) }}</span></div>
                          <div class="beam-detail-row"><span>控制点</span><span>{{ viewer.beamInfo.deliverable_control_points }}</span></div>
                          <div class="beam-detail-row"><span>MLC 叶对数</span><span>{{ viewer.beamInfo.number_of_leaf_jaw_pairs }}</span></div>
                          <div class="beam-detail-row"><span>X1 / X2</span><span>{{ viewer.beamInfo.jaw_x1.toFixed(1) }} / {{ viewer.beamInfo.jaw_x2.toFixed(1) }}</span></div>
                          <div class="beam-detail-row"><span>Y1 / Y2</span><span>{{ viewer.beamInfo.jaw_y1.toFixed(1) }} / {{ viewer.beamInfo.jaw_y2.toFixed(1) }}</span></div>
                        </div>
                      </div>
                    </div>
                  </template>

                  <template v-else>
                    <div class="split-layout">
                      <div class="split-main">
                        <div v-html="dvhSvg" v-if="dvhSvg" class="dvh-svg" />
                        <a-empty v-else-if="!viewer.loading" description="暂无 DVH 数据" />
                      </div>
                      <div class="split-side">
                        <div class="dvh-settings">
                          <div class="dvh-settings-row">
                            <span>最大剂量 (Gy)</span>
                            <a-input-number
                              v-model:value="viewer.dvhMaxDose"
                              :min="0"
                              :step="1"
                              placeholder="自动"
                              style="width: 88px"
                              @change="loadViewerTab"
                            />
                          </div>
                          <div class="dvh-settings-row">
                            <span>剂量步长 (Gy)</span>
                            <a-input-number
                              v-model:value="viewer.dvhStep"
                              :min="0.01"
                              :step="0.1"
                              style="width: 88px"
                              @change="loadViewerTab"
                            />
                          </div>
                        </div>
                        <div v-if="viewer.planInfo" class="dvh-info">
                          <div class="dvh-info-row"><span>分次</span><span>{{ viewer.planInfo.fractions }}</span></div>
                          <div class="dvh-info-row"><span>射束数</span><span>{{ viewer.planInfo.beamCount }}</span></div>
                          <template v-for="ref in (viewer.planInfo.doseReferences || [])" :key="ref.description + ref.type">
                            <div class="dvh-info-row"><span>{{ ref.type || '处方' }}</span><span>{{ ref.prescriptionDose }} Gy</span></div>
                          </template>
                        </div>
                        <a-table
                          :columns="dvhColumns"
                          :data-source="dvhRows"
                          :pagination="false"
                          size="small"
                          row-key="roi"
                        />
                      </div>
                    </div>
                  </template>
                </div>
              </a-spin>
            </div>
          </template>
        </a-card>
      </div>
    </div>

    <a-modal
      v-model:open="sourceFormVisible"
      title="添加数据源"
      ok-text="保存"
      cancel-text="取消"
      @ok="addSource"
    >
      <a-form layout="vertical">
        <a-form-item label="名称">
          <a-input v-model:value="sourceForm.name" placeholder="例如 Pinnacle 归档目录" />
        </a-form-item>
        <div class="row">
          <a-form-item label="TPS 类型" style="flex: 1">
            <a-select v-model:value="sourceForm.tps" :options="tpsOptions" />
          </a-form-item>
        </div>
        <a-form-item label="数据源路径">
          <div class="input-with-browse">
            <a-input v-model:value="sourceForm.path" placeholder="文件夹 / .tar / .zip / .rsbak" />
            <a-button @click="pickSourceNative('path', 'folder')">选文件夹</a-button>
            <a-button @click="pickSourceNative('path', 'file')">选文件</a-button>
          </div>
        </a-form-item>
        <a-form-item v-if="sourceForm.tps === 'eclipse'" label="数据路径（Eclipse FileData）">
          <div class="input-with-browse">
            <a-input v-model:value="sourceForm.data" placeholder="Eclipse FileData 根目录" />
            <a-button @click="pickSourceNative('data', 'folder')">浏览</a-button>
          </div>
        </a-form-item>
        <a-form-item label="输出目录（留空则自动生成到数据源旁）">
          <div class="input-with-browse">
            <a-input v-model:value="sourceForm.output" placeholder="例如 C:\pms-out" />
            <a-button @click="pickSourceNative('output', 'folder')">浏览</a-button>
          </div>
        </a-form-item>
      </a-form>
    </a-modal>
  </div>
  </a-config-provider>
</template>

<style>
:root { color-scheme: dark; }
html, body, #app { height: 100%; }
body {
  margin: 0;
  background: #0f1419;
  color: #e6edf3;
  font-family: "Segoe UI", system-ui, sans-serif;
}
.page { height: 100%; padding: 0; box-sizing: border-box; display: flex; flex-direction: column; }
.left-header { flex: none; padding: 0.1rem 0 0.7rem; border-bottom: 1px solid #21262d; margin-bottom: 0.7rem; }
.left-header h1 { font-size: 1.15rem; margin: 0 0 0.2rem; }
.left-header .sub { margin: 0; color: #8b949e; font-size: 0.8rem; line-height: 1.35; }
.layout { flex: 1; min-height: 0; display: flex; align-items: stretch; }
.left { min-width: 0; display: flex; }
.divider { flex: none; width: 10px; cursor: col-resize; position: relative; margin: 0 4px; }
.divider::after {
  content: '';
  position: absolute;
  left: 50%;
  top: 0;
  bottom: 0;
  width: 2px;
  transform: translateX(-50%);
  background: #30363d;
  border-radius: 1px;
}
.divider:hover::after, .divider:active::after { background: #58a6ff; }
.left-panel { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.left-panel .ant-card-body { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.left-panel .ant-tabs { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.left-panel .ant-tabs-content-holder { flex: 1; min-height: 0; overflow: auto; }
.right { flex: 1; min-width: 0; display: flex; }
.right-panel { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; }
.right-panel .ant-card-body { flex: 1; min-height: 0; display: flex; flex-direction: column; overflow: hidden; padding: 0; }
.right-empty { margin: auto; }
.right-detail { flex: 1; min-height: 0; overflow: auto; padding: 0.75rem; }
.clickable-row { cursor: pointer; }
.selected-row > td { background: #1f6feb33 !important; }
.queue-summary { color: #8b949e; font-size: 0.82rem; margin-bottom: 0.4rem; }
.task-failed-count { color: #f85149; font-size: 0.78rem; }
.patient-line { display: flex; align-items: center; gap: 0.5rem; }
.patient-list { margin: 0; padding: 0; list-style: none; }
.patient-list li {
  display: flex;
  flex-direction: column;
  gap: 0.15rem;
  padding: 0.5rem 0.6rem;
  border-radius: 6px;
  background: #0d1117;
  border: 1px solid #21262d;
  margin-bottom: 0.4rem;
}
.patient-name { font-weight: 600; font-size: 0.9rem; }
.patient-path { color: #8b949e; font-size: 0.78rem; word-break: break-all; }
.result-name { font-weight: 600; font-size: 0.88rem; }
.result-path { color: #8b949e; font-size: 0.76rem; word-break: break-all; }
.panel {
  background: #161b22 !important;
  border: 1px solid #30363d !important;
  border-radius: 8px !important;
}
.toolbar { margin-bottom: 1rem; }
.row { display: flex; gap: 1rem; }
.input-with-browse { display: flex; gap: 0.5rem; }
.input-with-browse .ant-input { flex: 1; }
.log {
  background: #0d1117;
  border: 1px solid #30363d;
  border-radius: 6px;
  padding: 0.8rem;
  white-space: pre-wrap;
  word-break: break-all;
  font-size: 0.8rem;
  max-height: 480px;
  overflow: auto;
  margin: 0.5rem 0 0;
}
.files-title { font-weight: 600; margin: 1rem 0 0.5rem; }
.files { margin: 0; padding-left: 1.25rem; font-size: 0.8rem; }
.files li { word-break: break-all; }
.viewer { flex: 1; min-height: 0; display: flex; flex-direction: column; padding: 0.5rem; background: #0d1117; }
.viewer .ant-spin-nested-loading { flex: 1; min-height: 0; display: flex; }
.viewer .ant-spin-container { flex: 1; min-height: 0; display: flex; }
.viewer-body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.viewer-error { margin-bottom: 0.5rem; }
.slice-count { color: #e6edf3; font-size: 0.82rem; white-space: nowrap; }
.zoom-btns { display: inline-flex; align-items: center; gap: 0.2rem; margin-left: 0.3rem; }
.zoom-btns .ant-btn { padding: 0 0.45rem; }
.split-layout { flex: 1; min-height: 0; display: flex; gap: 0.5rem; }
.split-main { flex: 0 0 auto; height: 100%; aspect-ratio: 1 / 1; position: relative; display: flex; overflow: hidden; background: #0d1117; border: 1px solid #21262d; border-radius: 6px; }
.split-side { flex: 1 1 auto; min-width: 240px; display: flex; flex-direction: column; gap: 0.5rem; overflow: auto; }
.split-cell { flex: 1; min-height: 0; position: relative; display: flex; background: #0d1117; border: 1px solid #21262d; border-radius: 6px; overflow: hidden; }
.cell-toolbar {
  position: absolute;
  bottom: 4px;
  left: 6px;
  right: 6px;
  display: flex;
  align-items: center;
  gap: 0.4rem;
  padding: 0.1rem 0.4rem;
  background: rgba(13, 17, 23, 0.8);
  border-radius: 5px;
}
.canvas-toolbar {
  position: absolute;
  bottom: 8px;
  left: 50%;
  transform: translateX(-50%);
  display: flex;
  align-items: center;
  gap: 0.5rem;
  max-width: 92%;
  padding: 0.25rem 0.6rem;
  background: rgba(13, 17, 23, 0.82);
  border-radius: 6px;
  backdrop-filter: blur(3px);
}
.panel-img { width: 100%; height: 100%; object-fit: contain; background: #0d1117; border-radius: 6px; }
.mpr-tag {
  position: absolute;
  top: 4px;
  left: 6px;
  color: #e6edf3;
  font-size: 0.75rem;
  background: rgba(13, 17, 23, 0.7);
  padding: 0 0.3rem;
  border-radius: 4px;
}
.wl-panel { background: #0d1117; border: 1px solid #21262d; border-radius: 6px; padding: 0.5rem; flex: none; }
.wl-presets { display: flex; flex-wrap: wrap; gap: 0.35rem; margin-bottom: 0.5rem; }
.wl-row { display: flex; align-items: center; gap: 0.5rem; padding: 0.15rem 0; }
.wl-label { color: #8b949e; font-size: 0.78rem; flex: none; }
.wl-value { color: #e6edf3; font-size: 0.78rem; min-width: 2.6rem; text-align: right; }
.side-title { font-weight: 600; font-size: 0.85rem; flex: none; }
.beam-list { margin: 0; padding: 0; list-style: none; flex: none; max-height: 40%; overflow: auto; }
.beam-list li {
  padding: 0.35rem 0.5rem;
  border-radius: 6px;
  cursor: pointer;
  display: flex;
  flex-direction: column;
  gap: 0.1rem;
  margin-bottom: 0.25rem;
  background: #0d1117;
  border: 1px solid #21262d;
}
.beam-list li:hover { background: #1f2937; }
.beam-list li.beam-active { border-color: #1f6feb; background: #1f6feb22; }
.beam-name { font-weight: 600; font-size: 0.82rem; }
.beam-sub { color: #8b949e; font-size: 0.75rem; }
.beam-detail {
  margin-top: 0.25rem;
  background: #0d1117;
  border: 1px solid #21262d;
  border-radius: 6px;
  padding: 0.5rem;
  flex: none;
}
.beam-detail-row { display: flex; justify-content: space-between; gap: 0.5rem; padding: 0.2rem 0; font-size: 0.8rem; border-bottom: 1px solid #1c2128; }
.beam-detail-row:last-child { border-bottom: none; }
.beam-detail-row span:first-child { color: #8b949e; }
.dvh-svg { width: 100%; height: 100%; display: flex; }
.dvh-svg svg { width: 100%; height: 100%; }
.dvh-settings { background: #0d1117; border: 1px solid #21262d; border-radius: 6px; padding: 0.5rem; flex: none; }
.dvh-settings-row { display: flex; align-items: center; justify-content: space-between; gap: 0.5rem; padding: 0.2rem 0; font-size: 0.82rem; }
.dvh-settings-row span { color: #8b949e; }
.dvh-info { background: #0d1117; border: 1px solid #21262d; border-radius: 6px; padding: 0.5rem; flex: none; }
.dvh-info-row { display: flex; justify-content: space-between; gap: 0.5rem; padding: 0.25rem 0; font-size: 0.82rem; border-bottom: 1px solid #1c2128; }
.dvh-info-row:last-child { border-bottom: none; }
.dvh-info-row span:first-child { color: #8b949e; }
</style>