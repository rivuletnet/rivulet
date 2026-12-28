import type { GroupAxis } from '../../insight/pool';
import * as text from '../../text.gen';

export const AXES: { value: GroupAxis; label: string }[] = [
  { value: 'source', label: text.objectKind.app ?? 'app' },
  { value: 'site', label: text.objectKind.site ?? 'site' },
  { value: 'exit', label: '出口' },
];
export const axisName = (axis: GroupAxis): string => AXES.find((a) => a.value === axis)?.label ?? axis;
