/** The destination a search names, when it can be one: something to test. */
export function hostIn(search: string): string | null {
  const text = search.trim().toLowerCase();
  let name = text.split('/')[0] ?? '';
  if (text.includes('://')) {
    try {
      name = new URL(text).hostname;
    } catch {
      return null;
    }
  }
  const labels = name.split('.');
  return labels.length >= 2 && labels.every((l) => /^[\p{L}\p{N}-]+$/u.test(l)) ? name : null;
}
