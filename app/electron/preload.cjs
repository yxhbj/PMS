'use strict'

const { contextBridge, ipcRenderer } = require('electron')

contextBridge.exposeInMainWorld('pms', {
  addTask: (request) => ipcRenderer.invoke('pms:add-task', request),
  listTasks: () => ipcRenderer.invoke('pms:list-tasks'),
  removeTask: (taskId) => ipcRenderer.invoke('pms:remove-task', taskId),
  onTaskUpdate: (callback) => ipcRenderer.on('pms:task-update', (_event, data) => callback(data)),
  onTaskLog: (callback) => ipcRenderer.on('pms:task-log', (_event, data) => callback(data)),
  pickDir: () => ipcRenderer.invoke('pms:pick-dir'),
  pickFile: () => ipcRenderer.invoke('pms:pick-file'),
  viewerInputs: (output) => ipcRenderer.invoke('pms:viewer-inputs', output),
  viewerBev: (req) => ipcRenderer.invoke('pms:viewer-bev', req),
  viewerDvh: (req) => ipcRenderer.invoke('pms:viewer-dvh', req),
  viewerDrr: (req) => ipcRenderer.invoke('pms:viewer-drr', req),
  viewerSlice: (req) => ipcRenderer.invoke('pms:viewer-slice', req)
})