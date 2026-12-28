<script lang="ts" module>
  // Line icons on a 24-unit grid, drawn with round caps and joins.
  const PATHS = {
    logo: 'M3 8c3 0 3-3 6-3s3 3 6 3 3-3 6-3M3 13c3 0 3-3 6-3s3 3 6 3 3-3 6-3M3 18c3 0 3-3 6-3s3 3 6 3 3-3 6-3',
    search: 'M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM20 20l-3.5-3.5',
    overview:
      'M5 3.5h4a1.5 1.5 0 0 1 1.5 1.5v5A1.5 1.5 0 0 1 9 11.5H5A1.5 1.5 0 0 1 3.5 10V5A1.5 1.5 0 0 1 5 3.5zM15 3.5h4A1.5 1.5 0 0 1 20.5 5v2A1.5 1.5 0 0 1 19 8.5h-4A1.5 1.5 0 0 1 13.5 7V5A1.5 1.5 0 0 1 15 3.5zM15 11.5h4a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5h-4a1.5 1.5 0 0 1-1.5-1.5v-6a1.5 1.5 0 0 1 1.5-1.5zM5 14.5h4a1.5 1.5 0 0 1 1.5 1.5v3A1.5 1.5 0 0 1 9 20.5H5A1.5 1.5 0 0 1 3.5 19v-3A1.5 1.5 0 0 1 5 14.5z',
    nodes:
      'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM3.5 12h17M12 3.5c2.8 3.2 2.8 13.8 0 17M12 3.5c-2.8 3.2-2.8 13.8 0 17',
    connections: 'M4.5 7h15M4.5 12h15M4.5 17h9',
    config: 'M14 3.5H7.5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V8zM14 3.5V8h4.5M9 13h6M9 16.5h4',
    logs: 'M5 6.5h14M5 10.5h14M5 14.5h9M5 18.5h6',
    tailnet:
      'M6 4.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zM18 4.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zM12 15a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5zM8.5 7h7M7.2 9.3l3.6 6M16.8 9.3l-3.6 6',
    copy: 'M9 9h10.5v10.5H9zM15 9V4.5H4.5V15H9',
    external: 'M13.5 4.5h6v6M19.5 4.5L11 13M17 14v5.5H4.5V7H10',
    check: 'M5 12.5l4.5 4.5L19 7.5',
    minus: 'M7 12h10',
    'chevron-right': 'M9 6l6 6-6 6',
    'chevron-left': 'M15 5l-7 7 7 7',
    'chevron-down': 'M6 9l6 6 6-6',
    'chevron-up-down': 'M8 10l4-4 4 4M8 14l4 4 4-4',
    'chevron-up': 'M6 15l6-6 6 6',
    wifi: 'M4 9.5a11.5 11.5 0 0 1 16 0M7 12.8a7 7 0 0 1 10 0M10 16a2.6 2.6 0 0 1 4 0M12 19h.01',
    cellular: 'M5 19.5v-4M9.7 19.5V12M14.3 19.5V8M19 19.5v-15',
    wired: 'M9 4.5h6v5H9zM4.5 14.5h5v5h-5zM14.5 14.5h5v5h-5zM12 9.5V12M7 14.5V12h10v2.5',
    clock: 'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM12 7.5V12l3 2',
    close: 'M6 6l12 12M18 6L6 18',
    plus: 'M12 5v14M5 12h14',
    edit: 'M4.5 19.5l1-4L15.5 5.5a2.1 2.1 0 0 1 3 3L8.5 18.5zM13.5 7.5l3 3',
    undo: 'M9 14L4.5 9.5 9 5M4.5 9.5H15a4.5 4.5 0 0 1 0 9h-3',
    refresh: 'M19.5 12a7.5 7.5 0 1 1-2.2-5.3M19.5 4.5v4h-4',
    logout: 'M14.5 4.5h3a2 2 0 0 1 2 2v11a2 2 0 0 1-2 2h-3M10 16.5L5.5 12 10 7.5M5.5 12h9',
    warning: 'M12 4l9 15.5H3zM12 10v4M12 17h.01',
    bolt: 'M13 3.5L5.5 13.5H12l-1 7 7.5-10H12z',
    route:
      'M6 18.5a2 2 0 1 0 0-4 2 2 0 0 0 0 4zM18 9.5a2 2 0 1 0 0-4 2 2 0 0 0 0 4zM6 14.5V12a3 3 0 0 1 3-3h6.5',
    dns: 'M4.5 6.5h15v4h-15zM4.5 13.5h15v4h-15zM8 8.5h.01M8 15.5h.01',
    pause: 'M8.5 5.5v13M15.5 5.5v13',
    play: 'M7.5 5.5l11 6.5-11 6.5z',
    'arrow-down': 'M12 5v14M6 13l6 6 6-6',
    lock: 'M7 10.5V8a5 5 0 0 1 10 0v2.5M5.5 10.5h13v10h-13z',
    rules: 'M5 6.5h14M5 12h14M5 17.5h7M15 16.5l2 2 3.5-4',
    grip: 'M9 6h.01M15 6h.01M9 12h.01M15 12h.01M9 18h.01M15 18h.01',
    star: 'M12 3.8l2.5 5.2 5.7.8-4.1 4 1 5.6L12 16.7l-5.1 2.7 1-5.6-4.1-4 5.7-.8z',
    trash: 'M5 7h14M10 7V4.5h4V7M7 7l1 12.5h8L17 7',
    paste:
      'M8.5 5H7a1.5 1.5 0 0 0-1.5 1.5V19A1.5 1.5 0 0 0 7 20.5h10a1.5 1.5 0 0 0 1.5-1.5V6.5A1.5 1.5 0 0 0 17 5h-1.5M9 3.5h6V7H9z',
    code: 'M8.5 7.5L4 12l4.5 4.5M15.5 7.5L20 12l-4.5 4.5',
    pulse: 'M2.5 12h4l3-7 5 14 3-7h4',
    globe:
      'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM3.5 12h17M12 3.5c2.8 3.2 2.8 13.8 0 17M12 3.5c-2.8 3.2-2.8 13.8 0 17',
    sort: 'M8 19V5M4.5 8.5L8 5l3.5 3.5M16 5v14M12.5 15.5L16 19l3.5-3.5',
    swap: 'M4.5 8.5h15M16 5l3.5 3.5L16 12M19.5 15.5h-15M8 12l-3.5 3.5L8 19',
    ban: 'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM6 6l12 12',
    'check-circle': 'M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17zM8.5 12.3l2.5 2.5 4.5-5',
    'to-top': 'M6 4.5h12M12 20V9M7 13.5l5-5 5 5',
    'arrow-out': 'M7 17L17 7M9 7h8v8',
    compare: 'M4.5 5.5h15v13h-15zM12 5.5v13',
    more: 'M6 12h.01M12 12h.01M18 12h.01',
    device: 'M5.5 5.5h13a1 1 0 0 1 1 1v9h-15v-9a1 1 0 0 1 1-1zM2.5 18.5h19',
  } as const;
  export type IconName = keyof typeof PATHS;
</script>

<script lang="ts">
  interface Props {
    name: IconName;
    size?: number;
    label?: string;
    class?: string;
    /** Filled rather than outlined, for a chosen star. */
    filled?: boolean;
  }
  let { name, size = 16, label, class: className, filled = false }: Props = $props();
</script>

<svg
  class={className}
  width={size}
  height={size}
  viewBox="0 0 24 24"
  fill={filled ? 'currentColor' : 'none'}
  stroke="currentColor"
  stroke-width={name === 'grip' || name === 'more' ? 2.6 : 1.75}
  stroke-linecap="round"
  stroke-linejoin="round"
  role={label ? 'img' : undefined}
  aria-label={label}
  aria-hidden={label ? undefined : 'true'}
>
  <path d={PATHS[name]} />
</svg>

<style>
  svg {
    flex: none;
    display: block;
  }
</style>
