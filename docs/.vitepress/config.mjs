import { notices } from '../../tools/licenses/web.mjs'
import { defineConfig } from 'vitepress'
import { readFileSync } from 'node:fs'

function manual(prefix, labels) {
  function page(path) {
    const source = readFileSync('docs' + prefix + path + '.md', 'utf8')
    const text = source.match(/^# (.+)$/m)[1].replaceAll('`', '')
    return { text, link: prefix + path.replace(/\/index$/, '/') }
  }
  // The whole manual as one tree. The sidebar shows its groups and their first
  // level only, the same on every page; the rest is reached from the pages above
  // it, and the theme shows the way back. A group's name is not a page.
  const tree = (path, below = []) => ({ ...page(path), ...(below.length ? { items: below } : {}) })
  const under = (base, ...names) => names.map(name => tree(base + name))
  const config = (path, ...names) => tree('/reference/config/' + path, under('/reference/config/', ...names))
  return {
    [labels.start]: [
      tree('/index', under('/start/', 'install', 'build')),
      tree('/guide/how-it-works', under('/', 'glossary')),
      tree('/start/cli', under('/reference/', 'cli', 'control'))
    ],
    [labels.configure]: [
      { ...tree('/reference/config/index', [...under('/reference/config/', 'managed'), ...under('/', 'guide/import', 'examples/index')]), text: labels.file },
      config('rules/index', 'rules/conditions', 'rule-sets'),
      config('nodes/index', 'subscriptions', ...['common', 'transport', 'shadowsocks', 'snell', 'anytls', 'naive', 'trojan', 'vless', 'vmess',
        'hysteria2', 'tuic', 'tsubasa', 'trusttunnel', 'masque', 'http', 'socks'].map(name => 'nodes/' + name)),
      config('groups', 'latency-test'),
      config('endpoints/index', 'endpoints/tailscale', 'endpoints/wireguard'),
      config('dns/index', 'dns/rules', 'dns/servers'),
      tree('/reference/device', under('/reference/', 'listeners'))
    ],
    [labels.features]: [
      tree('/guide/capture'),
      tree('/guide/connections'),
      tree('/guide/insight', under('/guide/', 'runtime-adaptation')),
      ...under('/guide/', 'changes', 'devices', 'agent', 'panel', 'running')
    ],
    [labels.more]: under('/', 'guide/platforms', 'guide/faq', 'design')
  }
}

// VitePress serializes the tokenizer for the browser. Keep it self-contained.
function tokenize(text) {
  const segmenter = new Intl.Segmenter('zh-CN', { granularity: 'word' })
  return Array.from(segmenter.segment(text), part => part.isWordLike ? part.segment : '').filter(Boolean)
}

// The published site lives below the repository's name; local builds at the root.
const base = process.env.DOCS_BASE ?? '/'

function locale(key, label, lang, description, labels, theme) {
  const prefix = key === 'root' ? '' : '/' + key
  return {
    label, lang, description,
    themeConfig: {
      sidebar: Object.entries(manual(prefix, labels)).map(([text, items]) => ({ text, items })),
      outline: { label: labels.outline, level: [2, 3] },
      ...theme
    }
  }
}

function search(buttonText, noResultsText, resetButtonTitle, displayDetails, selectText, navigateText, closeText) {
  return {
    translations: {
      button: { buttonText, buttonAriaLabel: buttonText },
      modal: { noResultsText, resetButtonTitle, displayDetails, footer: { selectText, navigateText, closeText } }
    }
  }
}

export default defineConfig({
  base,
  cleanUrls: true,
  sitemap: { hostname: 'https://rivuletnet.github.io/rivulet/' },
  vite: { plugins: [notices()] },
  lang: 'zh-CN',
  title: 'Rivulet',
  locales: {
    root: locale('root', '简体中文', 'zh-CN', 'Rivulet 使用手册：安装、配置和命令参考', {
      start: '入门', configure: '配置', features: '功能', more: '其他', file: '配置文件', outline: '本页目录'
    }, {
      notFound: { title: '没有这一页', quote: '地址可能已经变动，可以试试搜索。', linkLabel: '回到手册首页', linkText: '回到手册首页' },
      sidebarMenuLabel: '目录', returnToTopLabel: '回到顶部', langMenuLabel: '切换语言',
      skipToContentLabel: '跳至正文', darkModeSwitchLabel: '外观',
      lightModeSwitchTitle: '切换到浅色模式', darkModeSwitchTitle: '切换到深色模式'
    }),
    en: locale('en', 'English', 'en', 'Install and configure Rivulet, and look up commands.', {
      start: 'Getting started', configure: 'Configuration', features: 'Features', more: 'More',
      file: 'Configuration file', outline: 'On this page'
    }, {
      notFound: { title: 'Page not found', quote: 'This page may have moved. Try searching the manual.',
        linkLabel: 'Back to the manual', linkText: 'Back to the manual' }
    }),
    ru: locale('ru', 'Русский', 'ru', 'Руководство Rivulet по установке, настройке и работе с командной строкой.', {
      start: 'Начало работы', configure: 'Настройка', features: 'Возможности', more: 'Дополнительно',
      file: 'Файл конфигурации', outline: 'На этой странице'
    }, {
      notFound: { title: 'Страница не найдена', quote: 'Возможно, адрес изменился. Попробуйте поиск по руководству.',
        linkLabel: 'К началу руководства', linkText: 'К началу руководства' },
      sidebarMenuLabel: 'Содержание', returnToTopLabel: 'Наверх', langMenuLabel: 'Выбрать язык',
      skipToContentLabel: 'К содержимому', darkModeSwitchLabel: 'Тема',
      lightModeSwitchTitle: 'Включить светлую тему', darkModeSwitchTitle: 'Включить тёмную тему'
    })
  },
  srcDir: '.',
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: base + 'icon.svg', media: '(prefers-color-scheme: light)' }],
    ['link', { rel: 'icon', type: 'image/svg+xml', href: base + 'icon-dark.svg', media: '(prefers-color-scheme: dark)' }]
  ],
  themeConfig: {
    logo: { light: '/icon.svg', dark: '/icon-dark.svg', alt: '' },
    docFooter: { prev: false, next: false },
    socialLinks: [{ icon: 'github', link: 'https://github.com/rivuletnet/rivulet', ariaLabel: 'GitHub' }],
    search: {
      provider: 'local',
      options: {
        miniSearch: { options: { tokenize } },
        locales: {
          root: search('搜索文档', '没有找到结果', '清空搜索', '显示详细列表', '选择', '切换', '关闭'),
          ru: search('Поиск', 'Ничего не найдено', 'Очистить поиск', 'Показать подробности', 'Выбрать', 'Перейти', 'Закрыть')
        }
      }
    }
  }
})
