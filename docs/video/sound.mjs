// The video's sound, made from sine waves: node docs/video/sound.mjs OUT.wav
import { readFileSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'

const T = JSON.parse(readFileSync(join(import.meta.dirname, 'times.json'), 'utf8'))
const RATE = 48000, LENGTH = T.end
const n = RATE * LENGTH
const left = new Float32Array(n), right = new Float32Array(n)
const hz = (note) => 440 * 2 ** ((note - 69) / 12)
let seed = 1
const noise = () => ((seed = (seed * 16807) % 2147483647) / 1073741823.5 - 1)

/** Adds a voice: f(seconds since start) is its sample. */
function add(start, seconds, pan, f) {
  const from = Math.max(0, Math.round(start * RATE)), to = Math.min(n, Math.round((start + seconds) * RATE))
  const l = Math.cos(((pan + 1) * Math.PI) / 4), r = Math.sin(((pan + 1) * Math.PI) / 4)
  for (let i = from; i < to; i++) {
    const v = f((i - from) / RATE)
    left[i] += v * l
    right[i] += v * r
  }
}
const sin = (f, t) => Math.sin(2 * Math.PI * f * t)

function pad(start, seconds, notes, loud) {
  notes.forEach((note, i) => {
    for (const side of [-1, 1]) {
      const f = hz(note) * (1 + side * 0.0025)
      add(start, seconds + 1.6, side * 0.7, (t) => {
        const env = Math.min(1, t / 1.2) * Math.min(1, (seconds + 1.6 - t) / 1.6)
        const breathe = 0.85 + 0.15 * sin(0.21 + i * 0.05, t)
        return loud * env * breathe * (sin(f, t) + 0.35 * sin(2 * f, t) + 0.12 * sin(3 * f, t))
      })
    }
  })
}
function bell(start, note, loud, pan = 0) {
  const f = hz(note)
  add(start, 3.5, pan, (t) => loud * Math.min(1, t / 0.004) * (Math.exp(-t * 1.7) * sin(f, t) + 0.4 * Math.exp(-t * 3.2) * sin(2.756 * f, t) + 0.18 * Math.exp(-t * 6) * sin(5.4 * f, t)))
}
const boom = (start, loud) => add(start, 2.2, 0, (t) => loud * Math.exp(-t * 2.2) * Math.min(1, t / 0.006) * Math.sin(2 * Math.PI * (42 * t + 9 * (1 - Math.exp(-t * 9)))))
function rush(start, seconds, loud) {
  // Noise through a filter that opens as it comes closer.
  for (const pan of [-0.8, 0.8]) {
    let low = 0
    add(start, seconds + 0.5, pan, (t) => {
      const x = Math.min(1, t / seconds)
      low += (0.004 + 0.12 * x ** 3) * (noise() - low)
      return loud * x ** 2.2 * low * (t > seconds ? Math.max(0, 1 - (t - seconds) / 0.5) : 1) * 4
    })
  }
}
const tick = (start, loud) => add(start, 0.05, 0.25, (t) => loud * Math.exp(-t * 120) * (sin(2100, t) + 0.5 * noise()))

// The question nobody saw: a low hum, and a clock that runs faster and faster.
pad(0, T.icon - 0.6, [33, 40], 0.05)
for (let i = 0; i < 28; i++) tick(0.3 + i * 0.039 + (i % 3) * 0.006, 0.03)
bell(T.asked, 76, 0.09)
for (let t = T.asked + 0.6, gap = 0.45; t < T.icon - 0.5; t += gap, gap = Math.max(0.045, gap * 0.89)) tick(t, 0.07)
// The icon, then the flight: frames rush by faster and faster.
boom(T.icon, 0.24)
bell(T.icon, 69, 0.13, -0.3)
bell(T.icon + 0.15, 76, 0.1, 0.3)
pad(T.icon, T.inside - T.icon, [45, 57, 60, 64], 0.034)
rush(T.fly + 0.2, T.inside - T.fly - 0.6, 0.5)
// Each frame is heard as it passes: the camera's way in room.py (tunnel_path).
for (let i = 0, t = T.fly; i < 7; i++) {
  const y = (x) => -5.2 + 25.5 * x * x * (3 - 2 * x)
  while (y((t - T.fly) / (T.inside - T.fly)) < i * 3) t += 0.01
  rush(t - 0.12, 0.12, 0.2)
}
boom(T.inside - 0.3, 0.42)
// Blue, red, green.
pad(T.inside - 0.4, T.red - T.inside, [41, 53, 57, 60, 64], 0.036)
rush(T.pull - 0.2, 1.1, 0.14)
pad(T.red - 0.1, T.green - T.red - 0.4, [38, 50, 53, 57], 0.042)
boom(T.red, 0.36)
bell(T.red + 0.15, 77, 0.13, -0.4)
bell(T.red + 0.45, 74, 0.12, 0.4)
pad(T.green - 0.1, T.panes - T.green - 0.4, [36, 48, 55, 60, 64], 0.036)
boom(T.green, 0.26)
bell(T.green + 0.15, 72, 0.11, -0.4)
bell(T.green + 0.3, 76, 0.11, 0)
bell(T.green + 0.45, 79, 0.12, 0.4)
// Into the screen, and past the app's windows.
rush(T.dive, T.panes - T.dive, 0.45)
boom(T.panes, 0.36)
pad(T.panes - 0.1, 2 * T.pane, [41, 53, 57, 60, 67], 0.034)
pad(T.panes + 2 * T.pane - 0.1, 2 * T.pane, [43, 55, 59, 62, 67], 0.034)
for (const [i, note] of [69, 72, 74, 76].entries()) {
  if (i) rush(T.panes + i * T.pane - 0.6, 0.6, 0.18)
  bell(T.panes + i * T.pane + 0.35, note, 0.07, i % 2 ? 0.5 : -0.5)
}
rush(T.wide - 0.4, 0.9, 0.2)
pad(T.wide, T.edge - T.wide - 0.3, [45, 57, 60, 64, 69], 0.034)
bell(T.wide + 0.5, 81, 0.07)
// The screen's edge, answered; then the light closes into the icon.
pad(T.edge - 0.1, T.shrink - T.edge, [38, 50, 53, 57], 0.038)
bell(T.edge + 0.4, 77, 0.1, -0.4)
bell(T.edge + 0.65, 74, 0.09, 0.4)
bell(T.answer, 79, 0.1)
rush(T.shrink - 0.1, 1.2, 0.32)
boom(T.shrink + 1.15, 0.4)
pad(T.shrink + 0.9, T.end - T.shrink - 2.4, [36, 48, 55, 60, 64, 71], 0.036)
bell(T.shrink + 1.2, 72, 0.12, -0.3)
bell(T.shrink + 1.35, 79, 0.1, 0.3)
bell(T.shrink + 1.5, 84, 0.07)

// A room around it: a few echoes that feed back.
for (const side of [left, right]) {
  const wet = new Float32Array(n)
  for (const [ms, back] of [[61, 0.74], [83, 0.71], [107, 0.68], [131, 0.65]]) {
    const d = Math.round(((ms + (side === right ? 5 : 0)) * RATE) / 1000), line = new Float32Array(n)
    let soft = 0
    for (let i = 0; i < n; i++) {
      const old = i >= d ? line[i - d] : 0
      soft += 0.35 * (old - soft)
      line[i] = side[i] + back * soft
      wet[i] += line[i] - side[i]
    }
  }
  for (let i = 0; i < n; i++) side[i] += wet[i] * 0.2
}

let peak = 0
for (let i = 0; i < n; i++) peak = Math.max(peak, Math.abs(left[i]), Math.abs(right[i]))
const wav = Buffer.alloc(44 + n * 4)
wav.write('RIFF', 0); wav.writeUInt32LE(36 + n * 4, 4); wav.write('WAVEfmt ', 8); wav.writeUInt32LE(16, 16)
wav.writeUInt16LE(1, 20); wav.writeUInt16LE(2, 22); wav.writeUInt32LE(RATE, 24); wav.writeUInt32LE(RATE * 4, 28)
wav.writeUInt16LE(4, 32); wav.writeUInt16LE(16, 34); wav.write('data', 36); wav.writeUInt32LE(n * 4, 40)
const levels = []
for (let i = 0; i < n; i++) {
  const fade = Math.min(1, i / (RATE * 0.05), (n - i) / (RATE * 1.2))
  const [l, r] = [left, right].map((s) => (s[i] / peak) * 0.8 * fade)
  wav.writeInt16LE(Math.round(l * 32767), 44 + i * 4)
  wav.writeInt16LE(Math.round(r * 32767), 46 + i * 4)
  levels[Math.floor(i / RATE)] = (levels[Math.floor(i / RATE)] ?? 0) + (l * l) / RATE
}
writeFileSync(process.argv[2], wav)
console.log('loudness per second (dB):', levels.map((x) => Math.round(10 * Math.log10(x + 1e-9))).join(' '))
