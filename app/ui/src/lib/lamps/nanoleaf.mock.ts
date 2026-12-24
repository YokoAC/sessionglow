// Sample data for the Nanoleaf card in a plain browser. Never used inside the app.
// ?nanoleaf=none (or ?none) starts with no device connected.
const wait = (ms: number) => new Promise((done) => setTimeout(done, ms))

let devices = location.search.includes('none')
  ? []
  : [
      { id: 'S20221A0042', name: 'Shapes 1A2B', model: 'NL42', address: '192.168.1.30:16021', enabled: true, on: true, problem: null },
      { id: 'S21050B0007', name: 'Lines 7C3D', model: 'NL59', address: '192.168.1.31:16021', enabled: false, on: false, problem: null },
    ]

export async function invoke(cmd: string, args: Record<string, any>): Promise<unknown> {
  switch (cmd) {
    case 'nanoleaf_devices':
      return structuredClone(devices)
    case 'nanoleaf_discover':
      await wait(900)
      return [{ name: 'Canvas 9E4F', address: '192.168.1.32:16021', model: 'NL29' }]
    case 'nanoleaf_pair':
      await wait(3000)
      devices.push({ id: 'S19300C0011', name: 'Canvas 9E4F', model: 'NL29', address: args.address, enabled: true, on: true, problem: null })
      return
    case 'nanoleaf_select':
      devices.forEach((d) => d.id === args.id && (d.enabled = args.enabled))
      return
    case 'nanoleaf_forget':
      devices = devices.filter((d) => d.id !== args.id)
      return
    default:
      await wait(150)
  }
}
