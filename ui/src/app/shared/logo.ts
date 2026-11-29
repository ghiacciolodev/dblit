import { ChangeDetectionStrategy, Component } from '@angular/core';

/**
 * The dblit logotype: the i is a small database whose lid is lit. Drawn with the theme's
 * colours, so it follows light and dark; the same shapes as docs/assets/logo.svg.
 */
@Component({
  selector: 'app-logo',
  template: `<svg viewBox="0 0 190 100" role="img" aria-label="dblit">
    <g class="ink">
      <rect x="41" y="16" width="9" height="70" rx="4.5" />
      <rect x="62" y="16" width="9" height="70" rx="4.5" />
      <rect x="114" y="16" width="9" height="70" rx="4.5" />
      <rect x="160" y="22" width="9" height="64" rx="4.5" />
      <rect x="152" y="46" width="25" height="9" rx="4.5" />
      <path d="M130.5 52v31a9 4 0 0 0 18 0V52z" />
    </g>
    <g class="bowls">
      <rect x="14.5" y="54.5" width="31" height="27" rx="8" />
      <rect x="66.5" y="54.5" width="31" height="27" rx="8" />
    </g>
    <ellipse class="top" cx="139.5" cy="52" rx="9" ry="4" />
    <path class="cut" d="M130.5 67a9 4 0 0 0 18 0" />
    <ellipse class="lit glow" cx="139.5" cy="33" rx="15" ry="8" />
    <ellipse class="lit" cx="139.5" cy="33" rx="9" ry="4" />
  </svg>`,
  styles: `
    :host {
      display: inline-flex;
      height: 1.6em;
    }
    svg {
      height: 100%;
      width: auto;
    }
    .ink {
      fill: var(--text);
    }
    .bowls {
      fill: none;
      stroke: var(--text);
      stroke-width: 9;
    }
    .top {
      fill: var(--text-muted);
    }
    .cut {
      fill: none;
      stroke: var(--logo-ground, var(--bg));
      stroke-width: 2.2;
    }
    .lit {
      fill: var(--accent);
    }
    .glow {
      opacity: 0.2;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class Logo {}
