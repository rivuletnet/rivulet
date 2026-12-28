// Only modules retained in the browser bundle. The server-side renderer and
// build tools never reach the browser.
import { readFileSync, existsSync, readdirSync } from 'node:fs'
import { dirname, join } from 'node:path'

export function notices() {
  const read = file => readFileSync(new URL(file, import.meta.url), 'utf8')
  const allowed = JSON.parse(read('./policy.json')).web
  return {
    name: 'third-party-notices',
    apply: 'build',
    generateBundle(_, bundle) {
      if (this.environment?.name === 'ssr') return
      const packages = new Map()
      for (const chunk of Object.values(bundle)) {
        for (const [id, mod] of Object.entries(chunk.modules ?? {})) {
          if (!mod.renderedLength || !id.includes('/node_modules/')) continue
          let dir = dirname(id.replace(/^\0/, '').split('?')[0])
          while (dir.includes('/node_modules/')) {
            const file = join(dir, 'package.json')
            if (existsSync(file)) {
              const { name, version, license } = JSON.parse(readFileSync(file))
              if (name && version) {
                const files = readdirSync(dir).filter(f => /^(licen[sc]e|notice)(\..*)?$/i.test(f))
                const text = files.map(f => readFileSync(join(dir, f), 'utf8').trim()).join('\n')
                if (!text || !allowed.includes(license)) this.error('Review license: ' + name + ' ' + license)
                packages.set(name + ' ' + version + ' · ' + license, text)
                break
              }
            }
            dir = dirname(dir)
          }
        }
      }
      if (!packages.size) this.error('No browser licenses found')
      if ([...packages.keys()].some(k => k.startsWith('vitepress '))) {
        packages.set('Inter · OFL-1.1', read('./texts/Inter'))
        packages.set('Simple Icons 16.39.0 · CC0-1.0', read('../../third_party/blake3-reference/LICENSE_CC0'))
      }
      // The native clients open a license only when its row is selected.
      // Keep the index beside the build, outside the embedded HTTP assets.
      if (Array.from(packages.keys()).some(key => key.startsWith('svelte '))) {
        const entries = []
        const refs = new Map()
        for (const [key, text] of packages) {
          const [name, version, , license] = key.split(' ')
          const group = name.startsWith('@codemirror/') ? 'CodeMirror' : name.startsWith('@lezer/') ? 'Lezer' : name
          if (!refs.has(text)) {
            const file = 'panel-' + refs.size + '.txt'
            refs.set(text, file)
            this.emitFile({ type: 'asset', fileName: '.notices/' + file, source: text })
          }
          entries.push({ name, group, version, license, copyright: '', body: refs.get(text),
            source: 'https://www.npmjs.com/package/' + name + '/v/' + version })
        }
        this.emitFile({ type: 'asset', fileName: '.notices/panel.json', source: JSON.stringify(entries) })
      }
      const project = JSON.parse(read('./generated/common/common.json')).filter(row => row.group === 'Rivulet')
      const copying = project.map(row => [row.name, row.version, row.license, row.copyright, row.source,
        read('./generated/common/' + row.body)].filter(Boolean).join('\n')).join('\n')
      this.emitFile({ type: 'asset', fileName: 'COPYING.txt', source: copying })
      const groups = new Map()
      for (const [name, text] of [...packages].sort()) {
        groups.set(text, [...(groups.get(text) ?? []), name])
      }
      const source = [...groups].map(([text, names]) => names.join('\n') + '\n\n' + text).join('\n\n')
      this.emitFile({ type: 'asset', fileName: 'licenses.txt', source })
    },
  }
}
