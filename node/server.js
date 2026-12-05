// Minimal Node.js service that loads the PMS N-API addon.
// This proves the "Rust as a Node addon, no .exe" architecture:
// run with `node server.js` — the entry point is node.exe (signed),
// and the Rust kernels are loaded as pms_napi.node (a DLL, not launched).
const http = require('http')

let addon
try {
  addon = require('./node_addon.node')
} catch (error) {
  console.error('failed to load pms_napi.node:', error)
  process.exit(1)
}

const server = http.createServer((req, res) => {
  if (req.method === 'GET' && req.url === '/health') {
    res.setHeader('Content-Type', 'application/json')
    res.end(JSON.stringify({ ok: true, node: process.version, hasAddon: typeof addon.computeDvh === 'function' }))
    return
  }

  if (req.method === 'POST' && req.url === '/dvh') {
    let body = ''
    req.on('data', (chunk) => { body += chunk })
    req.on('end', () => {
      try {
        const result = addon.computeDvh(body)
        res.setHeader('Content-Type', 'application/json')
        res.end(result)
      } catch (error) {
        res.statusCode = 500
        res.end(JSON.stringify({ error: String(error) }))
      }
    })
    return
  }

  res.statusCode = 404
  res.end('not found')
})

const port = Number(process.env.PORT || 8080)
server.listen(port, '127.0.0.1', () => {
  console.log(`PMS Node service: http://127.0.0.1:${port}`)
})
