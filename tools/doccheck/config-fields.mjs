// Render marked sections from the checked-in output of rivulet config schema.
// The Rust schema snapshot test checks this same input against the running kernel.
import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { join, relative } from 'node:path'

const root = fileURLToPath(new URL('../../', import.meta.url))
const schema = JSON.parse(readFileSync(join(root, 'crates/config/schema/config.json')))
const definitions = schema.$defs
const typeNames = { array: '数组', object: '对象', boolean: '布尔值', integer: '整数', number: '数值', string: '字符串', null: '空值' }
const display = value => value === '' ? '空字符串' : '`' + (typeof value === 'string' ? value : JSON.stringify(value)) + '`'
const deref = field => field.$ref ? definitions[field.$ref.split('/').pop()] : field
const variants = field => field.oneOf ?? field.anyOf ?? [field]
const kind = branch => branch.properties?.type?.const
const unique = list => [...new Set(list)]

function typeOf(field) {
  if (field.$ref) return typeOf(deref(field))
  if (field.enum) return field.enum.map(display).join('、')
  if ('const' in field) return display(field.const)
  if (field.type === 'array') return typeOf(field.items) + '数组'
  if (Array.isArray(field.type)) return field.type.map(t => typeNames[t]).join(' 或 ')
  if (field.type) return typeNames[field.type]
  return unique(variants(field).map(item => item === field ? '值' : typeOf(item))).join(' 或 ')
}

// `A 或 A数组` reads as one value or a list of them.
function joined(type) {
  const parts = type.replace(/数组$/, '').split(' 或 ')
  const half = parts.length / 2
  const one = parts.slice(0, half).join('、')
  if (!type.endsWith('数组')) return parts.join('或')
  if (one && one === parts.slice(half).join('、')) return one + (/、/.test(one) ? '，或它们的数组' : '或其数组')
  if (parts.length > 1) return '数组，元素为' + parts.join('或')
  return type.includes('`') ? '数组，元素为 ' + parts[0] : type
}

// Fields every protocol page would repeat; they are explained once.
const shared = ['name', 'type', 'server', 'detour', 'tls', 'tls.enabled', 'tls.server_name', 'tls.certificate', 'tls.certificate_path', 'tls.insecure']
const sharedPage = 'common.md'
// Fields of a node whose value has a page of its own.
const elsewhere = { transport: '传输方式', multiplex: '多路复用', udp_over_tcp: 'udp-over-tcp' }

const necessities = { 是: '必填', 否: '可选', 条件必填: '视情况必填', 至少一项: '至少填写一项', 任选一项: '任选一项' }

// A marker names a definition, optionally some of its kinds and fields:
//   def            every field             def:kind,kind   only these kinds
//   def@a,b        these fields, in order  def@!a,b        all but these
//   def@a.b.       the fields inside a.b
function parse(spec) {
  const [source, subset = ''] = spec.split('@')
  const [def, kinds] = source.split(':')
  const inside = subset.endsWith('.') ? subset.slice(0, -1) : ''
  const excluded = subset.startsWith('!') ? subset.slice(1).split(',') : []
  const included = subset && !inside && !excluded.length ? subset.split(',') : inside ? [inside.split('.')[0]] : []
  return { def, kinds: kinds?.split(','), inside, excluded, included }
}

// Every field a marker covers: name → [{ type, value, necessity, description, scopes }].
function collectFields(spec) {
  const { def, kinds, excluded, included } = parse(spec)
  const base = def === 'root' ? schema : definitions[def]
  if (!base) throw Error('Unknown schema section ' + spec)
  const branches = variants(base).filter(branch => !kinds || kinds.includes(kind(branch)))
  const priority = included.length ? included : ['name', 'type', 'members', 'server']
  const rank = (key, required) => {
    const index = priority.indexOf(key)
    return index < 0 ? priority.length + (required ? 0 : 1) : index
  }
  const found = new Map()

  function collect(object, path, scope, parents) {
    const must = key => object.required?.includes(key)
    for (const [key, raw] of Object.entries(object.properties ?? {}).sort(([a], [b]) => rank(a, must(a)) - rank(b, must(b)))) {
      if (!path && (excluded.includes(key) || included.length && !included.includes(key))) continue
      const field = deref(raw)
      const name = path ? path + '.' + key : key
      let necessity = must(key) ? '是' :
        ([base,object].some(s => s.then?.required?.includes(key) || s.else?.required?.includes(key) || s.else?.else?.required?.includes(key))) ? '条件必填' :
        object.allOf?.some(clause => clause.anyOf?.some(alt => alt.required?.includes(key))) ? '至少一项' : '否'
      let description = raw.description ?? field.description
      if (!description) throw Error('Missing schema description: ' + spec + ' ' + name)
      let type = typeOf(raw)
      let value = 'default' in raw ? display(raw.default) : ''
      if (def === 'group' && name === 'type') {
        type = branches.map(b => display(kind(b))).join('、')
        value = display(branches.find(b => b.properties.type.default).properties.type.default)
        description = '组的类型，决定怎样选择成员'
        necessity = '否'
      } else if (name === 'type' && branches.length > 1 && branches.every(kind)) {
        type = branches.map(b => display(kind(b))).join('、')
        // Omitted, it is the one kind that does not require it.
        const implied = branches.find(b => !b.required?.includes('type'))
        if (implied) [value, necessity] = [display(kind(implied)), '否']
        else necessity = '是'
        description = '类型'
      }
      type = joined(type)
      // Shapes told apart by which one field they hold.
      if (!path && necessity === '是' && branches.length > 1 && !branches.some(kind)) necessity = '任选一项'
      const cell = { type, value, necessity, description }
      const same = (found.get(name) ?? []).find(old => ['type','value','necessity','description'].every(k => old[k] === cell[k]))
      if (same) same.scopes.add(scope)
      else found.set(name, [...(found.get(name) ?? []), { ...cell, scopes: new Set([scope]) }])
      // Named definitions have their own sections. Expand inline objects and
      // protocol-specific TLS settings here, stopping at recursive conditions.
      if (raw.$ref && !['outbound_tls','always_tls','verified_tls','vless_tls','reality'].includes(raw.$ref.split('/').pop())) continue
      const child = field.items ?? (typeof field.additionalProperties === 'object' ? field.additionalProperties : field)
      if (child.$ref || parents.has(child)) continue
      const nextPath = name + (field.items ? '[]' : child === field ? '' : '.<名称>')
      for (const alt of variants(child)) collect(alt, nextPath, scope, new Set([...parents, child]))
    }
  }
  for (const [i, branch] of branches.entries()) collect(branch, '', kind(branch) ?? branch.description ?? String(i+1), new Set([branch]))
  // A definition may combine a boolean shorthand and an object.
  if (found.size === 0) throw Error('No fields: ' + spec)
  return { found, branches }
}

const sentence = text => /[。：]$/.test(text) ? text : text + '。'

function fields(spec) {
  const { def, inside, included } = parse(spec)
  const { found, branches } = collectFields(spec)
  // Every condition may be left out and none has a default.
  const quiet = def.endsWith('_condition')
  const facts = ({ type, value, necessity }) => sentence([
    ...(quiet ? [] : [necessities[necessity]]),
    type.startsWith('`') ? '取值为 ' + type : type,
    ...(value ? ['默认 ' + value] : [])
  ].join('，'))
  const prefix = inside && [inside + '.<名称>.', inside + '[].', inside + '.'].find(p => [...found.keys()].some(name => name.startsWith(p) && name !== p))
  const terse = def === 'node' && !included.length
  const lines = []
  for (const [name, cells] of found) {
    if (inside && !name.startsWith(prefix)) continue
    // REALITY has a section of its own.
    if (terse && (shared.includes(name) || name.startsWith('tls.reality'))) continue
    // The kind is written in the declaration above the fields.
    if (name === 'type' && branches.length === 1) continue
    const depth = (inside ? name.slice(prefix.length) : name).replaceAll('.<名称>', '').split('.').length
    // The section says which object of a map these belong to.
    lines.push('#'.repeat(Math.min(2 + depth, 5)) + ' ' + display(prefix?.includes('<') ? name.slice(prefix.length) : name), '')
    const scoped = ({ scopes }) => scopes.size < branches.length && [...scopes].every(s => branches.some(b => kind(b) === s))
      ? [...scopes].map(display).join('、') : ''
    const described = new Set(cells.map(cell => cell.description)).size === 1
    if (cells.length === 1) {
      const only = scoped(cells[0])
      lines.push(facts(cells[0]) + (only && name !== 'type' ? '只用于 ' + only + '。' : ''), '')
    } else {
      for (const cell of cells) lines.push('- 用于 ' + scoped(cell) + '：' + facts(cell) + (described ? '' : sentence(cell.description)))
      lines.push('')
    }
    if (described && name !== 'type') {
      const more = terse && elsewhere[name] ? '见[' + { transport: '传输方式', multiplex: '多路复用', udp_over_tcp: 'UDP over TCP' }[name] + '](transport.md#' + elsewhere[name] + ')。' : ''
      lines.push(sentence(cells[0].description) + more, '')
    }
  }
  if (terse) {
    // What the shared page says applies here, and what of it does not.
    const has = shared.filter(name => found.has(name) && !['name', 'type', 'server', 'tls', 'tls.enabled'].includes(name))
    const tls = found.get('tls.enabled')?.[0]
    const text = ['`name`', '`server`', ...has.map(display)].join('、')
    const how = !tls ? '' : tls.type === '`true`' ? '始终使用 TLS，不需要填写 `tls.enabled`。' : '默认不使用 TLS，将 `tls.enabled` 设为 `true` 后启用。'
    const without = tls && !found.has('tls.insecure') ? '不支持 `tls.insecure`。' : ''
    const hops = found.get('detour')?.[0].description.match(/，(只能用于.+)$/)?.[1]
    lines.push('### 通用参数', '', '另有 ' + text + '，见[通用参数](' + sharedPage + ')。' + how + without +
      (!found.has('detour') ? '不支持 `detour`。' : hops ? '`detour` ' + hops + '。' : ''), '')
  }
  return lines.join('\n').trimEnd()
}

// A page that splits a definition into sections must still list all of it.
function checkComplete(path, specs) {
  const split = new Map()
  for (const spec of specs) {
    const { def, included } = parse(spec)
    if (included.length) split.set(def, [...(split.get(def) ?? []), ...included])
  }
  for (const [def, listed] of split) {
    if (listed.length < 6) continue
    const missing = variants(definitions[def] ?? schema).flatMap(b => Object.keys(b.properties ?? {})).filter(key => !listed.includes(key))
    if (missing.length && !(def === 'route_rule' || def === 'dns_rule')) throw Error(path + ' leaves out ' + def + ': ' + unique(missing).join(', '))
  }
}

// Field names are part of the configuration language. A translation may
// reorder the sections and translate a map key placeholder, but not lose a field.
function fieldNames(source) {
  return [...source.matchAll(/^#{3,5} `([^`\n]+)` *$/gm)]
    .map(([, name]) => name.replace(/<[^>]+>/g, '<>')).sort()
}

function checkTranslations(path, source) {
  const expected = fieldNames(source)
  for (const lang of ['en', 'ru']) {
    const page = join(root, 'docs', lang, relative(join(root, 'docs'), path))
    const actual = fieldNames(readFileSync(page, 'utf8'))
    const i = expected.findIndex((name, index) => actual[index] !== name)
    if (i !== -1 || actual.length !== expected.length) {
      const at = i === -1 ? expected.length : i
      throw Error(page + ': translated field headings differ from ' + path +
        ' (expected ' + (expected[at] ?? 'end') + ', got ' + (actual[at] ?? 'end') + ')')
    }
  }
}

function update(dir) {
  for (const item of readdirSync(dir, {withFileTypes:true})) {
    const path = join(dir,item.name)
    if (item.isDirectory()) { update(path); continue }
    if (!path.endsWith('.md')) continue
    const original = readFileSync(path,'utf8')
    const specs = []
    const revised = original.replace(/<!-- fields:([^>]+?) -->[\s\S]*?<!-- \/fields -->/g, (_, spec) => {
      specs.push(spec)
      return '<!-- fields:' + spec + ' -->\n\n' + fields(spec) + '\n\n<!-- /fields -->'
    })
    checkComplete(path, specs)
    const overview = item.name === 'index.md'
    if (path.includes('/reference/config/') && !overview || ['device.md','listeners.md'].includes(item.name)) {
      if (!specs.length) throw Error('Missing schema fields: ' + path)
    }
    if (specs.length && !process.argv.includes('--write')) checkTranslations(path, original)
    if (revised !== original) {
      if (process.argv.includes('--write')) writeFileSync(path,revised)
      else throw Error('Stale fields: ' + path + '. Run npm run docs:fields')
    }
  }
}
update(join(root,'docs/reference'))
