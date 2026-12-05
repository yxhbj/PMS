// Node.js service layer for PMS. Loads the Rust kernels through the N-API
// addon (node_addon.node) so the app runs via `node server/server.js` with no
// exe. As the pure-JS port (src/lib) grows, addon calls are replaced here.
import http from 'http'
import { createRequire } from 'module'

const require = createRequire(import.meta.url)

let addon
try {
  addon = require('./node_addon.node')
} catch (error) {
  console.error('failed to load node_addon.node:', error)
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

const port = Number(process.env.PORT || 8090)
server.listen(port, '127.0.0.1', () => {
  console.log(`PMS Node service: http://127.0.0.1:${port}`)
})

