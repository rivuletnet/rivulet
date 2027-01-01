<script setup>
import { computed } from 'vue'
import { useData, withBase } from 'vitepress'

const { theme, page, localeIndex } = useData()
const labels = { root: '上级页面', en: 'Breadcrumbs', ru: 'Путь к странице' }
const here = link => link.slice(1).replace(/\/$/, '/index') || 'index'

function above(items, target) {
  for (const item of items) {
    if (here(item.link) === target) return []
    const rest = above(item.items ?? [], target)
    if (rest) return [item, ...rest]
  }
}
const trail = computed(() =>
  above(theme.value.sidebar.flatMap(part => part.items), page.value.relativePath.replace(/\.md$/, '')) ?? [])
</script>

<template>
  <nav v-if="trail.length" class="trail" :aria-label="labels[localeIndex]">
    <template v-for="item in trail" :key="item.link">
      <a :href="withBase(item.link)">{{ item.text }}</a><span aria-hidden="true">›</span>
    </template>
  </nav>
</template>

<style scoped>
.trail { margin-bottom: 12px; font-size: 14px; line-height: 24px; color: var(--vp-c-text-3); }
.trail a { color: var(--vp-c-text-2); }
.trail a:hover { color: var(--vp-c-brand-1); }
.trail span { margin: 0 6px; }
</style>
