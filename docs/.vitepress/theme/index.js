import DefaultTheme from 'vitepress/theme'
import { h } from 'vue'
import Trail from './Trail.vue'
import './style.css'

export default {
  extends: DefaultTheme,
  Layout: () => h(DefaultTheme.Layout, null, { 'doc-before': () => h(Trail) })
}
