// Draws docs/video/film.html frame by frame with headless Chrome. The whole video, from the
// repository root (WORK is any empty folder; needs Chrome and Blender, no packages):
//   npm --prefix app run build                         the app in the film comes from app/ui/dist
//   node docs/video/render.mjs screens WORK            what the screens in the film show
//   blender -b --factory-startup -P docs/video/room.py -- WORK        the 3D room, WORK/room
//   node docs/video/render.mjs film WORK               texts and glow over it, WORK/film
//   node docs/video/sound.mjs WORK/sound.wav
//   blender -b --factory-startup -P docs/video/encode.py -- WORK/film WORK/sound.wav OUT.mp4
// Seconds after WORK draw only those frames, in all three: ... screens WORK 3 7.5
import { spawn } from 'node:child_process'
import { createServer } from 'node:http'
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { extname, join, resolve } from 'node:path'

const FPS = 30
const WORKERS = 6
const CHROME = process.env.CHROME ?? 'C:/Program Files/Google/Chrome/Application/chrome.exe'
const root = resolve(import.meta.dirname, '../..')
const dist = join(root, 'app/ui/dist')
const [pass, work, ...only] = process.argv.slice(2)
if (!work || !['screens', 'film'].includes(pass)) throw new Error('usage: node render.mjs screens|film WORK [seconds...]')
const screens = pass === 'screens'
const out = join(work, pass)
mkdirSync(out, { recursive: true })

// The film's clock replaces the browser's: timers fire when run() says so.
const clock = `<script>
  window.clock = { now: -5000, real: window.setTimeout.bind(window), list: new Map(), id: 1,
    run(to) {
      for (;;) {
        const next = [...this.list].filter(([, x]) => x.at <= to).sort((a, b) => a[1].at - b[1].at)[0]
        if (!next) break
        const [id, x] = next
        this.now = Math.max(this.now, x.at)
        x.every ? (x.at += x.every) : this.list.delete(id)
        x.f(this.now)
      }
      this.now = to
    } }
</script>`
const timers = `<script>
  {
    const c = parent.clock
    const add = (f, ms, every, args) => (c.list.set(++c.id, { f: () => f(...args), at: c.now + (ms || 0), every }), c.id)
    window.setTimeout = (f, ms, ...a) => add(f, ms, 0, a)
    window.setInterval = (f, ms, ...a) => add(f, ms, ms, a)
    window.clearTimeout = window.clearInterval = (id) => c.list.delete(id)
  }
</script>`
const door = `<script>window.__TAURI_INTERNALS__ = { invoke: (c, a) => parent.film.invoke(c, a, frameElement.dataset.page), transformCallback: () => 0, metadata: {} }</script>`

const asset = (start) => join(dist, 'assets', readdirSync(join(dist, 'assets')).find((f) => f.startsWith(start)))
const types = { '.js': 'text/javascript', '.css': 'text/css', '.woff2': 'font/woff2', '.png': 'image/png', '.html': 'text/html' }
const server = createServer((req, res) => {
  const path = new URL(req.url, 'http://x').pathname
  const send = (type, body) => (res.writeHead(200, { 'content-type': type }), res.end(body))
  try {
    if (path === '/film.html') return send('text/html', readFileSync(join(import.meta.dirname, 'film.html'), 'utf8').replace('<meta charset="utf-8">', (m) => m + clock + timers))
    if (path === '/app.html') return send('text/html', readFileSync(join(dist, 'index.html'), 'utf8').replace('<head>', (m) => m + timers + door))
    if (path === '/mock.js') return send('text/javascript', readFileSync(asset('mock-'), 'utf8').replaceAll('"./', '"/assets/'))
    if (path === '/inter.woff2') return send('font/woff2', readFileSync(asset('inter-latin-wght')))
    if (path === '/times.json') return send('application/json', readFileSync(join(import.meta.dirname, 'times.json')))
    if (/^\/bg\/f\d+\.jpg$/.test(path)) return send('image/jpeg', readFileSync(join(work, 'room', path.slice(4))))
    if (path === '/icon.png') return send('image/png', readFileSync(join(root, 'app/src-tauri/app-icon.png')))
    if (/^\/assets\/[\w.-]+$/.test(path)) return send(types[extname(path)] ?? 'application/octet-stream', readFileSync(join(dist, path)))
  } catch (e) {
    console.error(path, e.message)
  }
  res.writeHead(404).end()
})
await new Promise((done) => server.listen(0, '127.0.0.1', done))
const url = `http://127.0.0.1:${server.address().port}/film.html${screens ? '?screens' : ''}`

async function worker(pick, stills) {
  const profile = mkdtempSync(join(tmpdir(), 'film-'))
  const chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--window-size=1920,1080', '--hide-scrollbars', '--force-color-profile=srgb', '--no-first-run', 'about:blank'])
  try {
    const port = await new Promise((done, fail) => {
      let text = ''
      chrome.stderr.on('data', (d) => (text += d) && /127\.0\.0\.1:(\d+)/.test(text) && done(RegExp.$1))
      chrome.on('exit', () => fail(new Error('Chrome stopped: ' + text)))
    })
    const page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((p) => p.type === 'page')
    const ws = new WebSocket(page.webSocketDebuggerUrl)
    await new Promise((done) => (ws.onopen = done))
    const waiting = new Map()
    let id = 0, broken = false
    ws.onmessage = ({ data }) => {
      const m = JSON.parse(data)
      if (m.id) waiting.get(m.id)?.(m)
      else if (m.method === 'Runtime.exceptionThrown') broken = true, console.error('page:', m.params.exceptionDetails.exception?.description ?? m.params.exceptionDetails.text)
    }
    const send = (method, params = {}) => new Promise((done, fail) => {
      waiting.set(++id, (m) => (m.error ? fail(new Error(m.error.message)) : done(m.result)))
      ws.send(JSON.stringify({ id, method, params }))
    })
    const run = async (expression) => {
      const r = await send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true })
      if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text)
      return r.result.value
    }
    await send('Runtime.enable')
    await send('Emulation.setDeviceMetricsOverride', { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false })
    await send('Page.navigate', { url })
    for (let i = 0; !(await run('window.ready === true')); i++) {
      if (broken || i > 150) throw new Error('The film did not get ready.')
      await new Promise((done) => setTimeout(done, 100))
    }
    const picture = async (name) => {
      const { data } = await send('Page.captureScreenshot', { format: 'jpeg', quality: 96, optimizeForSpeed: true })
      writeFileSync(join(out, name), Buffer.from(data, 'base64'))
    }
    const frames = Math.round((await run('window.length')) * FPS)
    // The app has a state: every worker plays it from the start and takes pictures of its part.
    for (let f = 0; f < frames; f++) {
      const name = pick(f, frames)
      if (name === null) break
      if (!name && !screens) continue // the film itself has no state to build up
      await run(`step(${f / FPS})`)
      if (!name) continue
      if (screens) await run(`screenAt(${f / FPS})`)
      await picture(name)
    }
    if (stills) {
      for (const i of [1, 2, 3, 4]) {
        await run(`screenAt(0, ${i})`)
        await picture(`pane${i}.jpg`)
      }
      const lights = await run(`Array.from({ length: ${frames} }, (_, f) => lightAt(f / ${FPS}))`)
      writeFileSync(join(out, 'lights.json'), JSON.stringify(lights))
    }
    ws.close()
  } finally {
    chrome.removeAllListeners('exit')
    const gone = new Promise((done) => chrome.on('exit', done))
    chrome.kill()
    await gone
    try { rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 }) } catch {} // Chrome may still hold a file
  }
}

const file = (f) => `f${String(f).padStart(5, '0')}.jpg`
if (only.length) {
  const wanted = new Set(only.map((s) => Math.round(s * FPS)))
  const last = Math.max(...wanted)
  await worker((f) => (f > last ? null : wanted.has(f) && file(f)), screens)
} else {
  await Promise.all(Array.from({ length: WORKERS }, (_, i) => worker((f, all) => {
    const [a, b] = [Math.floor((all * i) / WORKERS), Math.floor((all * (i + 1)) / WORKERS)]
    return f >= b ? null : f >= a && file(f)
  }, screens && i === WORKERS - 1)))
}
server.close()
