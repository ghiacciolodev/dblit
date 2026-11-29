import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';

/**
 * Line icons drawn on a 16-unit grid with the text colour, so they follow the theme and sit on
 * the text baseline. Purely decorative: the button or item around each one carries the words.
 */
const PATHS = {
  play: 'M5 3.5v9l7-4.5z',
  stop: 'M4.5 4.5h7v7h-7z',
  format: 'M3 4h10M3 7h6M3 10h10M3 13h6',
  clear: 'M8 14.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13zM5.75 5.75l4.5 4.5M10.25 5.75l-4.5 4.5',
  export: 'M8 10V2M5 4.75 8 1.75l3 3M4.5 7H3.5v7h9V7h-1',
  copy: 'M5.5 5.5h7v8h-7zM3.5 10.5v-8h7',
  search: 'M7 12a5 5 0 1 0 0-10 5 5 0 0 0 0 10zM10.75 10.75 14 14',
  fit: 'M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10',
  layout: 'M2.5 2.5h4.5v4.5H2.5zM9 9h4.5v4.5H9zM7 4.75h4.25V9',
  chevron: 'M4.5 6.5 8 10l3.5-3.5',
  check: 'M3.5 8.5 6.5 11.5 12.5 4.5',
  lock: 'M4.5 7.5h7v6h-7zM6 7.5V5.5a2 2 0 0 1 4 0v2',
  sidebar: 'M2.5 3.5h11v9h-11zM10 3.5v9',
  table: 'M2.5 3.5h11v9h-11zM2.5 6.5h11M2.5 9.5h11M6.5 6.5v6',
  chart: 'M2.5 13.5h11M4.5 11V8M8 11V4.5M11.5 11V6.5',
  history: 'M2.75 8a5.25 5.25 0 1 0 1.5-3.7M2.5 2.5v2.5H5M8 5v3.25l2 1.25',
  sparkle:
    'M8 2v3M8 11v3M2 8h3M11 8h3M4 4l1.75 1.75M10.25 10.25 12 12M12 4l-1.75 1.75M5.75 10.25 4 12',
  file: 'M4 1.5h5l3 3v10H4zM9 1.5v3h3',
  server: 'M2.5 3h11v4h-11zM2.5 9h11v4h-11zM5 5h.01M5 11h.01',
  close: 'M4 4l8 8M12 4l-8 8',
} as const;

export type IconName = keyof typeof PATHS;

@Component({
  selector: 'app-icon',
  template: `<svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">
    <path [attr.d]="d()" />
  </svg>`,
  styles: `
    :host {
      display: inline-flex;
      width: 1em;
      height: 1em;
      flex: none;
    }
    svg {
      width: 100%;
      height: 100%;
      fill: none;
      stroke: currentColor;
      stroke-width: 1.4;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
    :host(.solid) svg {
      fill: currentColor;
    }
  `,
  host: { '[class.solid]': "name() === 'play' || name() === 'stop'" },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class Icon {
  readonly name = input.required<IconName>();
  protected readonly d = computed(() => PATHS[this.name()]);
}
