import { Injectable, effect, signal } from '@angular/core';

/** How the work area is divided, as the user dragged it. */
export interface PanelLayout {
  /** Share of the height taken by the diagram, the rest going to editor and results. */
  diagram: number;
  /** Share of the lower width taken by the editor, the rest going to the results. */
  editor: number;
  /** Width of the assistant in pixels. */
  assistant: number;
}

export const DEFAULT_LAYOUT: PanelLayout = { diagram: 0.58, editor: 0.5, assistant: 340 };

/** Bounds that keep every panel usable: none can be dragged out of sight by mistake. */
export const LIMITS = {
  diagram: { min: 0.2, max: 0.82 },
  editor: { min: 0.2, max: 0.8 },
  assistant: { min: 260, max: 640 },
} as const;

const KEY = 'dblit.layout';

function clamp(value: number, { min, max }: { min: number; max: number }): number {
  return Math.min(max, Math.max(min, value));
}

/** Keeps every value inside its bounds, whatever was stored or dragged. */
export function bounded(layout: PanelLayout): PanelLayout {
  return {
    diagram: clamp(layout.diagram, LIMITS.diagram),
    editor: clamp(layout.editor, LIMITS.editor),
    assistant: Math.round(clamp(layout.assistant, LIMITS.assistant)),
  };
}

/**
 * The panel sizes, kept in the WebView's local storage: a preference of this computer, the same
 * for every database. Storage can be missing or full; the sizes then last for the session only.
 */
@Injectable({ providedIn: 'root' })
export class LayoutStore {
  readonly layout = signal<PanelLayout>(this.load());

  constructor() {
    effect(() => {
      const layout = this.layout();
      try {
        localStorage.setItem(KEY, JSON.stringify(layout));
      } catch {
        // Not saved; the layout still applies until the window closes.
      }
    });
  }

  set(change: Partial<PanelLayout>): void {
    this.layout.update((current) => bounded({ ...current, ...change }));
  }

  reset(): void {
    this.layout.set(DEFAULT_LAYOUT);
  }

  private load(): PanelLayout {
    try {
      const saved = JSON.parse(localStorage.getItem(KEY) ?? 'null') as Partial<PanelLayout> | null;
      if (saved && typeof saved === 'object') {
        const merged = { ...DEFAULT_LAYOUT, ...saved };
        if (Object.values(merged).every((v) => typeof v === 'number' && Number.isFinite(v))) {
          return bounded(merged);
        }
      }
    } catch {
      // A broken or unreadable entry: start from the defaults.
    }
    return DEFAULT_LAYOUT;
  }
}
