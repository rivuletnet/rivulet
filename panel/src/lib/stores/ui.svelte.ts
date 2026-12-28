// View state shared across components.
const PHONE = '(max-width: 760px)';

function phoneQuery(): MediaQueryList | null {
  return typeof window !== 'undefined' && typeof window.matchMedia === 'function'
    ? window.matchMedia(PHONE)
    : null;
}

class Ui {
  palette = $state(false);
  /** Text to start the command palette with. */
  paletteQuery = $state('');
  /** Phone layout: bottom tab bar, large titles, lists instead of tables. */
  phone = $state(phoneQuery()?.matches ?? false);

  constructor() {
    phoneQuery()?.addEventListener('change', (e) => (this.phone = e.matches));
  }

  openPalette(query = ''): void {
    this.paletteQuery = query;
    this.palette = true;
  }
}

export const ui = new Ui();
