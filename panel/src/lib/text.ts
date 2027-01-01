// All panel consumers import this module, so the generated tables are selected before
// any component, formatter or module-level option list reads its first phrase.
import { language } from './locale';
import { setLanguage } from './text.gen';

setLanguage(language);
export * from './text.gen';
