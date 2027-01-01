import { tr } from '../../locale';
import type { GroupAxis } from '../../insight/pool';
import * as text from '../../text';

export const AXES: { value: GroupAxis; label: string }[] = [
  { value: 'source', label: tr(text.objectKind.app ?? 'app', 'Apps', 'Приложения') },
  { value: 'site', label: tr(text.objectKind.site ?? 'site', 'Sites', 'Сайты') },
  { value: 'exit', label: tr('出口', 'Outbounds', 'Выходы') },
];
export const axisName = (axis: GroupAxis): string => AXES.find((a) => a.value === axis)?.label ?? axis;
