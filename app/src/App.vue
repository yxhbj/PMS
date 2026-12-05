<script setup>
import { computed, onMounted, reactive, ref } from 'vue'
import { message } from 'ant-design-vue'
import { FolderOpenOutlined, FileOutlined, PlusOutlined, EyeOutlined, DeleteOutlined, PictureOutlined } from '@ant-design/icons-vue'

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

const inElectron = computed(() => typeof window !== 'undefined' && !!window.pms)

const tasks = ref([])
const formVisible = ref(false)
const form = reactive({ source: '', output: '', tps: 'pinnacle', planId: '' })
const adding = ref(false)

const detailVisible = ref(false)
const detail = reactive({ id: '', source: '', log: '', files: [] })

const viewer = reactive({
  visible: false,
  tab: 'ct',
  task: null,
  inputs: null,
  dvh: null,
  bev: null,
  drrUrl: null,
  sliceUrl: null,
  sliceIndex: 0,
  loading: false,
  error: '',
  gantry: 0,
  beam: 1
})

const columns = [
  { title: '数据源', dataIndex: 'source', key: 'source', ellipsis: true },
  { title: 'TPS', dataIndex: 'tps', key: 'tps', width: 110 },
  { title: '状态', key: 'status', width: 100 },
  { title: '操作', key: 'action', width: 160 }
]

function tpsLabel (value) {
  const option = tpsOptions.find((item) => item.value === value)
  return option ? option.label : value
}

function statusOf (task) {
  return statusMeta[task.status] || { label: task.status, color: 'default' }
}

function patchTask (patch) {
  const task = tasks.value.find((item) => item.id === patch.taskId)
  if (!task) return
  Object.assign(task, patch)
  if (detail.id === patch.taskId && patch.log !== undefined) detail.log = task.log
}

async function refreshTasks () {
  if (!inElectron.value) return
  tasks.value = await window.pms.listTasks()
}

function openAddForm () {
  form.source = ''
  form.output = ''
  form.tps = 'pinnacle'
  form.planId = ''
  formVisible.value = true
}

async function browseSource () {
  if (!inElectron.value) return
  const path = await window.pms.pickFile()
  if (path) form.source = path
}

async function browseOutput () {
  if (!inElectron.value) return
  const dir = await window.pms.pickDir()
  if (dir) form.output = dir
}

async function addTask () {
  if (!form.source.trim()) { message.warning('请选择数据源'); return }
  if (!form.output.trim()) { message.warning('请选择输出目录'); return }
  if (!inElectron.value) { message.warning('转换需在 Electron 桌面应用中运行'); return }
  adding.value = true
  try {
    await window.pms.addTask({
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

async function removeTask (task) {
  if (task.status === 'running') return
  await window.pms.removeTask(task.id)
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
  viewer.drrUrl = null
  viewer.sliceUrl = null
  viewer.sliceIndex = 0
  viewer.error = ''
  viewer.visible = true
  if (!inElectron.value) return
  viewer.inputs = await window.pms.viewerInputs(task.output)
  loadViewerTab()
}

async function loadViewerTab () {
  if (!viewer.inputs) return
  viewer.loading = true
  viewer.error = ''
  viewer.dvh = null
  viewer.bev = null
  viewer.drrUrl = null
  try {
    if (viewer.tab === 'ct') {
      if (!viewer.inputs.ctDir) { viewer.error = '输出中未找到 CT 目录'; return }
      const result = await window.pms.viewerSlice({
        ctDir: viewer.inputs.ctDir,
        index: viewer.sliceIndex,
        rtdose: viewer.inputs.rtdose,
        rtstruct: viewer.inputs.rtstruct
      })
      if (!result.ok) viewer.error = result.error
      else viewer.sliceUrl = 'data:image/png;base64,' + result.png
    } else if (viewer.tab === 'dvh') {
      if (!viewer.inputs.rtdose || !viewer.inputs.rtstruct) { viewer.error = '输出中未找到 RTDOSE / RTSTRUCT 文件'; return }
      const result = await window.pms.viewerDvh({ rtdose: viewer.inputs.rtdose, rtstruct: viewer.inputs.rtstruct })
      if (!result.ok) viewer.error = result.error
      else viewer.dvh = result.data
    } else if (viewer.tab === 'drr') {
      if (!viewer.inputs.ctDir) { viewer.error = '输出中未找到 CT 目录'; return }
      const result = await window.pms.viewerDrr({ ctDir: viewer.inputs.ctDir, gantry: viewer.gantry })
      if (!result.ok) viewer.error = result.error
      else viewer.drrUrl = renderPgm(result.pgm)
    } else if (viewer.tab === 'bev') {
      if (!viewer.inputs.rtplan) { viewer.error = '输出中未找到 RTPLAN 文件'; return }
      const result = await window.pms.viewerBev({ rtplan: viewer.inputs.rtplan, beam: viewer.beam })
      if (!result.ok) viewer.error = result.error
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

function decodePgm (base64) {
  const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0))
  let i = 0
  const nextToken = () => {
    while (i < bytes.length) {
      const b = bytes[i]
      if (b === 35) {
        while (i < bytes.length && bytes[i] !== 10) i++
      } else if (b <= 32) {
        i++
      } else {
        break
      }
    }
    const start = i
    while (i < bytes.length && bytes[i] > 32) i++
    return new TextDecoder().decode(bytes.slice(start, i))
  }
  const magic = nextToken()
  const width = parseInt(nextToken(), 10)
  const height = parseInt(nextToken(), 10)
  const maxval = parseInt(nextToken(), 10)
  if (magic !== 'P5') throw new Error('不是 P5 PGM 图像')
  i++
  const count = Math.floor((bytes.length - i) / 2)
  const pixels = new Uint16Array(count)
  for (let j = 0; j < count; j++) pixels[j] = (bytes[i + j * 2] << 8) | bytes[i + j * 2 + 1]
  return { width, height, maxval, pixels }
}

function renderPgm (base64) {
  const { width, height, pixels } = decodePgm(base64)
  let lo = Infinity
  let hi = -Infinity
  for (const v of pixels) { if (v < lo) lo = v; if (v > hi) hi = v }
  const canvas = document.createElement('canvas')
  canvas.width = width
  canvas.height = height
  const ctx = canvas.getContext('2d')
  const image = ctx.createImageData(width, height)
  const scale = hi > lo ? 255 / (hi - lo) : 0
  for (let k = 0; k < pixels.length; k++) {
    const g = Math.round((pixels[k] - lo) * scale)
    image.data[k * 4] = g
    image.data[k * 4 + 1] = g
    image.data[k * 4 + 2] = g
    image.data[k * 4 + 3] = 255
  }
  ctx.putImageData(image, 0, 0)
  return canvas.toDataURL('image/png')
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
    const pts = r.cumulative.map((p) => `${x(p.dose).toFixed(1)},${y(p.volume_fraction).toFixed(1)}`).join(' ')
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

onMounted(async () => {
  await refreshTasks()
  if (inElectron.value) {
    window.pms.onTaskUpdate((patch) => { patchTask(patch); if (patch.status) refreshTasks() })
    window.pms.onTaskLog((patch) => patchTask(patch))
  }
})
</script>

<template>
  <div class="page">
    <div class="header">
      <h1>PMS 计划资料转换</h1>
      <p class="sub">转换任务队列 — 添加数据源后自动排队转换，完成后可查看 DVH / DRR / BEV。</p>
      <a-alert
        v-if="!inElectron"
        type="info"
        show-icon
        message="预览模式"
        description="请在 Electron 桌面应用中运行以执行实际转换与查看。"
        style="margin-bottom: 1rem"
      />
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
              <a-tooltip title="查看 DVH / DRR / BEV">
                <a-button
                  size="small"
                  type="text"
                  :disabled="record.status !== 'success' || !inElectron"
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
          <a-input-group compact>
            <a-input
              v-model:value="form.source"
              style="width: calc(100% - 40px)"
              placeholder="例如 E:\data\Test&Verify\Pinnacle\18159.1.tar"
            />
            <a-button :disabled="!inElectron" @click="browseSource">
              <template #icon><FileOutlined /></template>
            </a-button>
          </a-input-group>
        </a-form-item>
        <div class="row">
          <a-form-item label="TPS 类型" style="flex: 1">
            <a-select v-model:value="form.tps" :options="tpsOptions" />
          </a-form-item>
          <a-form-item label="输出目录" style="flex: 1.6">
            <a-input-group compact>
              <a-input
                v-model:value="form.output"
                style="width: calc(100% - 40px)"
                placeholder="例如 C:\pms-out"
              />
              <a-button :disabled="!inElectron" @click="browseOutput">
                <template #icon><FolderOpenOutlined /></template>
              </a-button>
            </a-input-group>
          </a-form-item>
        </div>
        <a-form-item v-if="form.tps === 'taichi'" label="TaiChi 模型 UID（可选，单模型时自动发现）">
          <a-input v-model:value="form.planId" placeholder="留空自动选择" />
        </a-form-item>
      </a-form>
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
        <a-tab-pane key="drr" tab="DRR" />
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
          <template v-else-if="viewer.tab === 'drr'">
            <div class="drr-toolbar">
              <span>机架角</span>
              <a-input-number v-model:value="viewer.gantry" :min="-360" :max="360" style="width: 110px" />
              <a-button size="small" @click="loadViewerTab">重新生成</a-button>
            </div>
            <img v-if="viewer.drrUrl" :src="viewer.drrUrl" class="drr-img" />
            <a-empty v-else-if="!viewer.loading" description="暂无 DRR" />
          </template>
          <template v-else>
            <div class="drr-toolbar">
              <span>射束号</span>
              <a-input-number v-model:value="viewer.beam" :min="1" style="width: 110px" />
              <a-button size="small" @click="loadViewerTab">重新生成</a-button>
            </div>
            <div v-html="bevSvg" v-if="bevSvg" />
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