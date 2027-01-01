// Resolve once per page load. Module-level labels and generated terms use the same language.
export type Language = 'zh' | 'en' | 'ru';
export type Preference = 'system' | Language;

const KEY = 'rivulet.language';

export function readLocal(key: string): string | null {
  try {
    return typeof window === 'undefined' ? null : localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function writeLocal(key: string, value: string): boolean {
  try {
    localStorage.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

function preferenceOf(value: unknown): Preference {
  return value === 'zh' || value === 'en' || value === 'ru' ? value : 'system';
}

export function resolveLanguage(choice: Preference, languages: readonly string[]): Language {
  if (choice !== 'system') return choice;
  for (const tag of languages) {
    const base = tag.toLowerCase().split('-')[0];
    if (base === 'zh' || base === 'en' || base === 'ru') return base;
  }
  return 'en';
}

// If storage is blocked, carry the choice through the reload in this tab's history entry.
export const preference = preferenceOf(
  (typeof history !== 'undefined' && history.state?.panelLanguage) || readLocal(KEY),
);
export const language = resolveLanguage(
  preference,
  typeof navigator === 'undefined' ? [] : navigator.languages,
);
export const locale = language === 'zh' ? 'zh-CN' : language === 'ru' ? 'ru-RU' : 'en-US';
export const manual = 'https://rivuletnet.github.io/rivulet/' + (language === 'zh' ? '' : language + '/');

export function chooseLanguage(value: string): void {
  const choice = preferenceOf(value);
  if (choice === preference) return;
  const saved = writeLocal(KEY, choice);
  history.replaceState({ ...history.state, panelLanguage: saved ? undefined : choice }, '');
  location.reload();
}

// Only interpolate the selected message. Inserted values (including user input) are opaque.
export function tr(zh: string, en: string, ru: string, ...values: unknown[]): string {
  const template = language === 'zh' ? zh : language === 'ru' ? ru : en;
  return values.length
    ? template.replace(/\$(\d+)/g, (_, index) => String(values[Number(index) - 1]))
    : template;
}

const rules = new Intl.PluralRules(locale);
export function plural(n: number, zh: string, en: [string, string], ru: [string, string, string]): string {
  const category = rules.select(n);
  const word = tr(
    zh,
    en[category === 'one' ? 0 : 1],
    ru[category === 'one' ? 0 : category === 'few' ? 1 : 2],
  );
  return n.toLocaleString(locale) + ' ' + word;
}
