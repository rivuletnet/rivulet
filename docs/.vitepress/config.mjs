import { notices } from '../../tools/licenses/web.mjs'
import { defineConfig } from 'vitepress'
import { readFileSync } from 'node:fs'

function page(path) {
  const source = readFileSync('docs' + path + '.md', 'utf8')
  const text = source.match(/^# (.+)$/m)[1].replaceAll('`', '')
  return { text, link: path.replace(/\/index$/, '/') }
}
// The whole manual as one tree. The sidebar shows its groups and their first
// level only, the same on every page; the rest is reached from the pages above
// it, and the theme shows the way back. A group's name is not a page.
const tree = (path, below = []) => ({ ...page(path), ...(below.length ? { items: below } : {}) })
const under = (base, ...names) => names.map(name => tree(base + name))
const config = (path, ...names) => tree('/reference/config/' + path, under('/reference/config/', ...names))
const manual = {
  '入门': [
    tree('/index', under('/start/', 'install', 'build')),
    tree('/guide/how-it-works', under('/', 'glossary')),
    tree('/start/cli', under('/reference/', 'cli', 'control'))
  ],
  '配置': [
    { ...tree('/reference/config/index', [...under('/reference/config/', 'managed'), ...under('/', 'guide/import', 'examples/index')]), text: '配置文件' },
    config('rules/index', 'rules/conditions', 'rule-sets'),
    config('nodes/index', 'subscriptions', ...['common', 'transport', 'shadowsocks', 'snell', 'anytls', 'naive', 'trojan', 'vless', 'vmess',
      'hysteria2', 'tuic', 'tsubasa', 'trusttunnel', 'masque', 'http', 'socks'].map(name => 'nodes/' + name)),
    config('groups', 'latency-test'),
    config('endpoints/index', 'endpoints/tailscale', 'endpoints/wireguard'),
    config('dns/index', 'dns/rules', 'dns/servers'),
    tree('/reference/device', under('/reference/', 'listeners'))
  ],
  '功能': [
    tree('/guide/capture'),
    tree('/guide/connections'),
    tree('/guide/insight', under('/guide/', 'runtime-adaptation')),
    ...under('/guide/', 'changes', 'devices', 'agent', 'panel', 'running')
  ],
  '其他': under('/', 'guide/platforms', 'guide/faq', 'design')
}

// VitePress serializes the tokenizer for the browser. Keep it self-contained.
function tokenize(text) {
  const segmenter = new Intl.Segmenter('zh-CN', { granularity: 'word' })
  return Array.from(segmenter.segment(text), part => part.isWordLike ? part.segment : '').filter(Boolean)
}

// The published site lives below the repository's name; local builds at the root.
const base = process.env.DOCS_BASE ?? '/'

export default defineConfig({
  base,
  cleanUrls: true,
  sitemap: { hostname: 'https://rivuletnet.github.io/rivulet/' },
  vite: { plugins: [notices()] },
  lang: 'zh-CN',
  title: 'Rivulet',
  description: 'Rivulet 使用手册：安装、配置和命令参考',
  srcDir: '.',
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: base + 'icon.svg', media: '(prefers-color-scheme: light)' }],
    ['link', { rel: 'icon', type: 'image/svg+xml', href: base + 'icon-dark.svg', media: '(prefers-color-scheme: dark)' }]
  ],
  themeConfig: {
    logo: { light: '/icon.svg', dark: '/icon-dark.svg', alt: '' },
    sidebar: Object.entries(manual).map(([text, items]) => ({ text, items })),
    outline: { label: '本页目录', level: [2, 3] },
    docFooter: { prev: false, next: false },
    socialLinks: [{ icon: 'github', link: 'https://github.com/rivuletnet/rivulet', ariaLabel: 'GitHub' }],
    notFound: { title: '没有这一页', quote: '地址可能已经变动，可以试试搜索。', linkLabel: '回到手册首页', linkText: '回到手册首页' },
    sidebarMenuLabel: '目录', returnToTopLabel: '回到顶部',
    search: {
      provider: 'local',
      options: {
        miniSearch: { options: { tokenize } },
        translations: {
          button: { buttonText: '搜索文档', buttonAriaLabel: '搜索文档' },
          modal: { noResultsText: '没有找到结果', resetButtonTitle: '清空搜索', displayDetails: '显示详细列表',
            footer: { selectText: '选择', navigateText: '切换', closeText: '关闭' } }
        }
      }
    }
  }
})
