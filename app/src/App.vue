<script setup>
import { computed, onBeforeUnmount, onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { PlusOutlined, EyeOutlined, DeleteOutlined, PictureOutlined, FolderOpenOutlined } from '@ant-design/icons-vue'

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
  success: { label: '成功', color: 'success' },
  error: { label: '失败', color: 'error' }
}

const tasks = ref([])
const formVisible = ref(false)
const form = reactive({ source: '', output: '', tps: 'pinnacle', planId: '' })
const adding = ref(false)

const browse = reactive({
  visible: false,
  target: 'source',
  path: '',
  parent: null,
  entries: [],
  loading: false,
  error: '',
  selected: ''
})

const detailVisible = ref(false)
const detail = reactive({ id: '', source: '', log: '', files: [] })

const viewer = reactive({
  visible: false,
  tab: 'ct',
  task: null,
  inputs: null,
  dvh: null,
  bev: null,
  bevUrl: null,
  sliceUrl: null,
  sliceIndex: 0,
  loading: false,
  error: '',
  beam: 1
})

const columns = [
  { title: '数据源', dataIndex: 'source', key: 'source', ellipsis: true },
  { title: 'TPS', dataIndex: 'tps', key: 'tps', width: 110 },
  { title: '状态', key: 'status', width: 100 },
  { title: '操作', key: 'action', width: 160 }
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

async function refreshTasks () {
  tasks.value = await api('list-tasks')
  const active = tasks.value.find((task) => task.id === detail.id)
  if (active) detail.log = active.log
}

function openAddForm () {
  form.source = ''
  form.output = ''
  form.tps = 'pinnacle'
  form.planId = ''
  formVisible.value = true
}

async function addTask () {
  if (!form.source.trim()) { message.warning('请选择数据源'); return }
  if (!form.output.trim()) { message.warning('请选择输出目录'); return }
  adding.value = true
  try {
    await api('add-task', {
      source: form.source.trim(),
      output: form.output.trim(),
      tps: form.tps,
      planId: form.planId.trim()
    })
    formVisible.value = false
    await refreshTasks()
    message.success('已加入转换队列')
  } finally {
    adding.value = false
  }
}

async function openBrowse (target) {
  browse.target = target
  browse.visible = true
  browse.error = ''
  const current = target === 'source' ? form.source : form.output
  await browseLoad(current && current.trim() ? current.trim() : '')
}

async function browseLoad (path) {
  browse.loading = true
  browse.error = ''
  try {
    const result = await api('browse', { path: path || '' })
    if (!result.ok) { browse.error = result.error || '无法读取该目录'; return }
    browse.path = result.path
    browse.parent = result.parent
    browse.entries = result.entries
    browse.selected = ''
  } finally {
    browse.loading = false
  }
}

function browseUp () {
  if (browse.parent) browseLoad(browse.parent)
}

function browseEnter (entry) {
  if (entry.isDir) browseLoad(entry.path)
  else {
    form[browse.target] = entry.path
    browse.visible = false
  }
}

function browseSelectDir () {
  form[browse.target] = browse.path
  browse.visible = false
}

async function removeTask (task) {
  if (task.status === 'running') return
  await api('remove-task', { taskId: task.id })
  await refreshTasks()
}

function openDetail (task) {
  detail.id = task.id
  detail.source = task.source
  detail.log = task.log
  detail.files = task.files
  detailVisible.value = true
}

async function openViewer (task) {
  viewer.task = task
  viewer.tab = 'ct'
  viewer.inputs = null
  viewer.dvh = null
  viewer.bev = null
  viewer.bevUrl = null
  viewer.sliceUrl = null
  viewer.sliceIndex = 0
  viewer.error = ''
  viewer.visible = true
  viewer.inputs = await api('viewer-inputs', { output: task.output })
  loadViewerTab()
}

async function loadViewerTab () {
  if (!viewer.inputs) return
  viewer.loading = true
  viewer.error = ''
  viewer.dvh = null
  viewer.bev = null
  viewer.bevUrl = null
  try {
    if (viewer.tab === 'ct') {
      if (!viewer.inputs.ctDir) { viewer.error = '输出中未找到 CT 目录'; return }
      const result = await api('viewer-slice', {
        ctDir: viewer.inputs.ctDir,
        index: viewer.sliceIndex,
        rtdose: viewer.inputs.rtdose,
        rtstruct: viewer.inputs.rtstruct
      })
      if (!result.ok) viewer.error = result.error
      else viewer.sliceUrl = 'data:image/png;base64,' + result.png
    } else if (viewer.tab === 'dvh') {
      if (!viewer.inputs.rtdose || !viewer.inputs.rtstruct) { viewer.error = '输出中未找到 RTDOSE / RTSTRUCT 文件'; return }
      const result = await api('viewer-dvh', { rtdose: viewer.inputs.rtdose, rtstruct: viewer.inputs.rtstruct })
      if (!result.ok) viewer.error = result.error
      else viewer.dvh = result.data
    } else if (viewer.tab === 'bev') {
      if (!viewer.inputs.rtplan) { viewer.error = '输出中未找到 RTPLAN 文件'; return }
      const result = await api('viewer-bev', {
        rtplan: viewer.inputs.rtplan,
        beam: viewer.beam,
        ctDir: viewer.inputs.ctDir || ''
      })
      if (!result.ok) viewer.error = result.error
      else if (result.png) viewer.bevUrl = 'data:image/png;base64,' + result.png
      else viewer.bev = result.aperture
    }
  } finally {
    viewer.loading = false
  }
}

function onViewerTab (key) {
  viewer.tab = key
  loadViewerTab()
}

const dvhSvg = computed(() => {
  const results = (viewer.dvh && viewer.dvh.results) || []
  if (!results.length) return ''
  const W = 760
  const H = 480
  const padL = 62
  const padB = 46
  const padT = 18
  const padR = 18
  const maxDose = Math.max(...results.map((r) => Math.max(...r.cumulative.map((p) => p.dose))))
  const x = (d) => padL + (d / maxDose) * (W - padL - padR)
  const y = (v) => padT + (1 - v) * (H - padT - padB)
  const colors = ['#58a6ff', '#3fb950', '#f0883e', '#d2a8ff', '#ff7b72', '#79c0ff']
  let polylines = ''
  results.forEach((r, i) => {
    const pts = r.cumulative.map((p) => `${x(p.dose).toFixed(1)},${y(p.volume).toFixed(1)}`).join(' ')
    polylines += `<polyline points="${pts}" fill="none" stroke="${colors[i % colors.length]}" stroke-width="2"/>`
  })
  let legend = ''
  results.forEach((r, i) => {
    legend += `<text x="${padL + 2}" y="${padT + 14 + i * 18}" font-size="13" fill="${colors[i % colors.length]}">${r.roi_name} — D98=${r.d98.toFixed(2)} D95=${r.d95.toFixed(2)} D50=${r.d50.toFixed(2)} D2=${r.d2.toFixed(2)} Gy</text>`
  })
  let yTicks = ''
  for (let f = 0; f <= 1.0001; f += 0.2) {
    yTicks += `<line x1="${padL}" y1="${y(f)}" x2="${W - padR}" y2="${y(f)}" stroke="#30363d"/><text x="${padL - 6}" y="${y(f) + 4}" text-anchor="end" font-size="11" fill="#8b949e">${Math.round(f * 100)}%</text>`
  }
  let xTicks = ''
  for (let d = 0; d <= maxDose + 1e-9; d += maxDose / 5) {
    xTicks += `<text x="${x(d)}" y="${H - padB + 18}" text-anchor="middle" font-size="11" fill="#8b949e">${d.toFixed(1)}</text>`
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${W} ${H}" style="width:100%;background:#0d1117;border-radius:6px">
    <text x="${padL}" y="${padT - 2}" font-size="11" fill="#8b949e">体积百分比</text>
    <text x="${(W - padL - padR) / 2 + padL}" y="${H - 6}" text-anchor="middle" font-size="11" fill="#8b949e">剂量 (Gy)</text>
    ${yTicks}${xTicks}${polylines}${legend}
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
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${size} ${size}" style="width:100%;max-width:${size}px;background:#0d1117;border-radius:6px">
    ${cross}${leaves}${jaws}
    <text x="${cx + 6}" y="${cy - 6}" font-size="12" fill="#8b949e">X1=${a.jaw_x1.toFixed(1)} / X2=${a.jaw_x2.toFixed(1)} / Y1=${a.jaw_y1.toFixed(1)} / Y2=${a.jaw_y2.toFixed(1)} mm</text>
  </svg>`
})

let pollTimer = null
onMounted(async () => {
  await refreshTasks()
  pollTimer = setInterval(() => { refreshTasks() }, 2000)
})
onBeforeUnmount(() => {
  if (pollTimer) clearInterval(pollTimer)
})
</script>

<template>
  <div class="page">
    <div class="header">
      <h1>PMS 计划资料转换</h1>
      <p class="sub">转换任务队列 — 添加数据源后自动排队转换，完成后可查看 CT / DVH / DRR / BEV。</p>
    </div>

    <a-card class="panel" :bordered="false">
      <div class="toolbar">
        <a-button type="primary" @click="openAddForm">
          <template #icon><PlusOutlined /></template>
          添加任务
        </a-button>
      </div>
      <a-table
        :columns="columns"
        :data-source="tasks"
        row-key="id"
        :pagination="false"
        size="small"
        :scroll="{ x: 720 }"
      >
        <template #bodyCell="{ column, record }">
          <template v-if="column.key === 'tps'">{{ tpsLabel(record.tps) }}</template>
          <template v-else-if="column.key === 'status'">
            <a-tag :color="statusOf(record).color">{{ statusOf(record).label }}</a-tag>
          </template>
          <template v-else-if="column.key === 'action'">
            <a-space>
              <a-tooltip title="查看 CT / DVH / DRR / BEV">
                <a-button
                  size="small"
                  type="text"
                  :disabled="record.status !== 'success'"
                  @click="openViewer(record)"
                >
                  <template #icon><PictureOutlined /></template>
                </a-button>
              </a-tooltip>
              <a-tooltip title="查看日志">
                <a-button size="small" type="text" @click="openDetail(record)">
                  <template #icon><EyeOutlined /></template>
                </a-button>
              </a-tooltip>
              <a-tooltip title="删除">
                <a-button
                  size="small"
                  type="text"
                  danger
                  :disabled="record.status === 'running'"
                  @click="removeTask(record)"
                >
                  <template #icon><DeleteOutlined /></template>
                </a-button>
              </a-tooltip>
            </a-space>
          </template>
        </template>
      </a-table>
      <a-empty v-if="!tasks.length" description="暂无任务，点击「添加任务」开始转换" />
    </a-card>

    <a-modal
      v-model:open="formVisible"
      title="添加转换任务"
      ok-text="添加"
      cancel-text="取消"
      :confirm-loading="adding"
      @ok="addTask"
    >
      <a-form layout="vertical">
        <a-form-item label="数据源（文件夹 / .tar / .zip / .rsbak）">
          <div class="input-with-browse">
            <a-input
              v-model:value="form.source"
              placeholder="例如 E:\data\Test&Verify\Pinnacle\18159.1.tar"
            />
            <a-button @click="openBrowse('source')">
              <template #icon><FolderOpenOutlined /></template>
              浏览
            </a-button>
          </div>
        </a-form-item>
        <div class="row">
          <a-form-item label="TPS 类型" style="flex: 1">
            <a-select v-model:value="form.tps" :options="tpsOptions" />
          </a-form-item>
          <a-form-item label="输出目录" style="flex: 1.6">
            <div class="input-with-browse">
              <a-input v-model:value="form.output" placeholder="例如 C:\pms-out" />
              <a-button @click="openBrowse('output')">
                <template #icon><FolderOpenOutlined /></template>
                浏览
              </a-button>
            </div>
          </a-form-item>
        </div>
        <a-form-item v-if="form.tps === 'taichi'" label="TaiChi 模型 UID（可选，单模型时自动发现）">
          <a-input v-model:value="form.planId" placeholder="留空自动选择" />
        </a-form-item>
      </a-form>
    </a-modal>

    <a-modal
      v-model:open="browse.visible"
      :title="browse.target === 'source' ? '选择数据源' : '选择输出目录'"
      ok-text="选择此文件夹"
      cancel-text="取消"
      :ok-button-props="{ disabled: !browse.path }"
      @ok="browseSelectDir"
      :width="640"
    >
      <a-spin :spinning="browse.loading">
        <div class="browse-path">{{ browse.path || '请选择驱动器 / 文件夹' }}</div>
        <a-alert v-if="browse.error" type="error" show-icon :message="browse.error" style="margin-bottom: 0.5rem" />
        <a-space style="margin-bottom: 0.5rem">
          <a-button size="small" :disabled="!browse.parent" @click="browseUp">上一级</a-button>
          <a-button size="small" @click="browseLoad('')">我的电脑</a-button>
        </a-space>
        <div class="browse-list">
          <div
            v-for="entry in browse.entries"
            :key="entry.path"
            class="browse-entry"
            :class="{ dir: entry.isDir, selected: browse.selected === entry.path }"
            @dblclick="browseEnter(entry)"
            @click="browse.selected = entry.path"
          >
            <span class="browse-icon">{{ entry.isDir ? '📁' : '📄' }}</span>
            <span class="browse-name">{{ entry.name }}</span>
            <a-button
              v-if="entry.isDir"
              size="small"
              type="link"
              @click.stop="browseLoad(entry.path)"
            >打开</a-button>
            <a-button
              v-else
              size="small"
              type="link"
              @click.stop="browseEnter(entry)"
            >选择</a-button>
          </div>
        </div>
      </a-spin>
    </a-modal>

    <a-drawer v-model:open="detailVisible" title="任务日志" placement="right" :width="520">
      <div class="detail-source">{{ detail.source }}</div>
      <pre class="log">{{ detail.log || '(无输出)' }}</pre>
      <template v-if="detail.files && detail.files.length">
        <div class="files-title">输出文件（{{ detail.files.length }}）</div>
        <ul class="files">
          <li v-for="file in detail.files" :key="file">{{ file }}</li>
        </ul>
      </template>
    </a-drawer>

    <a-drawer v-model:open="viewer.visible" title="结果查看" placement="right" :width="820">
      <div class="detail-source" v-if="viewer.task">{{ viewer.task.source }}</div>
      <a-tabs v-model:activeKey="viewer.tab" @change="onViewerTab">
        <a-tab-pane key="ct" tab="CT / 剂量 / 轮廓" />
        <a-tab-pane key="dvh" tab="DVH" />
        <a-tab-pane key="bev" tab="BEV" />
      </a-tabs>
      <a-spin :spinning="viewer.loading">
        <div class="viewer-body">
          <a-alert v-if="viewer.error" type="error" show-icon :message="viewer.error" />
          <template v-else-if="viewer.tab === 'ct'">
            <div class="drr-toolbar">
              <span>层面</span>
              <a-slider
                v-model:value="viewer.sliceIndex"
                :min="0"
                :max="Math.max(0, (viewer.inputs && viewer.inputs.ctCount ? viewer.inputs.ctCount - 1 : 0))"
                style="width: 260px"
                @change="loadViewerTab"
              />
              <span class="slice-count">{{ viewer.sliceIndex + 1 }} / {{ viewer.inputs ? viewer.inputs.ctCount : 0 }}</span>
            </div>
            <img v-if="viewer.sliceUrl" :src="viewer.sliceUrl" class="drr-img" />
            <a-empty v-else-if="!viewer.loading" description="暂无 CT 切片" />
          </template>
          <template v-else-if="viewer.tab === 'dvh'">
            <div v-html="dvhSvg" v-if="dvhSvg" />
            <a-empty v-else-if="!viewer.loading" description="暂无 DVH 数据" />
          </template>
          <template v-else>
            <div class="drr-toolbar">
              <span>射束号</span>
              <a-input-number v-model:value="viewer.beam" :min="1" style="width: 110px" />
              <a-button size="small" @click="loadViewerTab">重新生成</a-button>
            </div>
            <img v-if="viewer.bevUrl" :src="viewer.bevUrl" class="drr-img" />
            <div v-html="bevSvg" v-else-if="bevSvg" />
            <a-empty v-else-if="!viewer.loading" description="暂无 BEV 数据" />
          </template>
        </div>
      </a-spin>
    </a-drawer>
  </div>
</template>

<style>
:root { color-scheme: dark; }
body {
  margin: 0;
  background: #0f1419;
  color: #e6edf3;
  font-family: "Segoe UI", system-ui, sans-serif;
}
.page { padding: 1.5rem; }
.header h1 { font-size: 1.25rem; margin: 0 0 0.25rem; }
.header .sub { margin: 0 0 1.25rem; color: #8b949e; font-size: 0.9rem; }
.panel {
  background: #161b22 !important;
  border: 1px solid #30363d !important;
  border-radius: 8px !important;
}
.toolbar { margin-bottom: 1rem; }
.row { display: flex; gap: 1rem; }
.input-with-browse { display: flex; gap: 0.5rem; }
.input-with-browse .ant-input { flex: 1; }
.browse-path {
  background: #0d1117;
  border: 1px solid #30363d;
  border-radius: 6px;
  padding: 0.45rem 0.6rem;
  font-size: 0.82rem;
  color: #8b949e;
  word-break: break-all;
  margin-bottom: 0.5rem;
}
.browse-list {
  max-height: 320px;
  overflow: auto;
  border: 1px solid #30363d;
  border-radius: 6px;
}
.browse-entry {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  padding: 0.35rem 0.6rem;
  cursor: pointer;
  border-bottom: 1px solid #21262d;
  font-size: 0.85rem;
}
.browse-entry:last-child { border-bottom: none; }
.browse-entry:hover { background: #1c2128; }
.browse-entry.selected { background: #1f6feb33; }
.browse-entry .browse-icon { flex: none; }
.browse-entry .browse-name { flex: 1; word-break: break-all; }
.log {
  background: #0d1117;
  border: 1px solid #30363d;
  border-radius: 6px;
  padding: 0.8rem;
  white-space: pre-wrap;
  word-break: break-all;
  font-size: 0.8rem;
  max-height: 420px;
  overflow: auto;
  margin: 0.5rem 0 0;
}
.detail-source { color: #8b949e; font-size: 0.82rem; margin-bottom: 0.5rem; word-break: break-all; }
.files-title { font-weight: 600; margin: 1rem 0 0.5rem; }
.files { margin: 0; padding-left: 1.25rem; font-size: 0.8rem; }
.files li { word-break: break-all; }
.viewer-body { margin-top: 1rem; }
.drr-toolbar { display: flex; align-items: center; gap: 0.5rem; margin-bottom: 0.75rem; }
.slice-count { color: #8b949e; font-size: 0.82rem; }
.drr-img { width: 100%; max-width: 520px; border-radius: 6px; border: 1px solid #30363d; }
</style>