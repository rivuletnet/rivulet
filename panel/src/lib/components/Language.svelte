<script lang="ts">
  import { chooseLanguage, manual, preference, tr } from '../locale';
</script>

<div class="language">
  <label>
    {tr('语言', 'Language', 'Язык')}
    <select value={preference} onchange={(e) => chooseLanguage(e.currentTarget.value)}>
      <option value="system">{tr('跟随系统', 'System', 'Системный')}</option>
      <option value="zh" lang="zh-CN">简体中文</option>
      <option value="en" lang="en">English</option>
      <option value="ru" lang="ru">Русский</option>
    </select>
  </label>
  <a href={manual} target="_blank" rel="noreferrer">{tr('手册', 'Manual', 'Руководство')}</a>
</div>

<style>
  .language,
  label {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .language {
    justify-content: space-between;
    font-size: var(--fs-12);
    color: var(--t3);
  }
  select {
    background: var(--panel-raised);
    border: 1px solid var(--panel-border);
    border-radius: var(--r-control);
    min-height: var(--h-small);
    color: var(--t2);
    padding: 0 6px;
    font: inherit;
  }
  @media (max-width: 760px) {
    select {
      min-height: 40px;
    }
  }
</style>
