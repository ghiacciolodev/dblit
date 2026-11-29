import { ChangeDetectionStrategy, Component, input, output, signal } from '@angular/core';

/**
 * A draggable divider between two panels. It reports movements in pixels and leaves the sizes
 * to its owner, which knows what is being divided. Keyboard users reach it with Tab and move it
 * with the arrow keys, as the ARIA separator pattern describes; a double click resets it.
 */
@Component({
  selector: 'app-splitter',
  template: `<span class="line"></span>`,
  styles: `
    :host {
      position: relative;
      display: block;
      touch-action: none;
      outline: none;
    }
    :host([aria-orientation='vertical']) {
      cursor: col-resize;
    }
    :host([aria-orientation='horizontal']) {
      cursor: row-resize;
    }
    .line {
      position: absolute;
      border-radius: 2px;
      background: transparent;
      transition: background-color 0.12s;
    }
    :host([aria-orientation='vertical']) .line {
      top: 0.75rem;
      bottom: 0.75rem;
      left: calc(50% - 1.5px);
      width: 3px;
    }
    :host([aria-orientation='horizontal']) .line {
      left: 0.75rem;
      right: 0.75rem;
      top: calc(50% - 1.5px);
      height: 3px;
    }
    :host(:hover) .line {
      background: var(--border-strong);
    }
    :host(.dragging) .line,
    :host(:focus-visible) .line {
      background: var(--accent);
    }
  `,
  host: {
    role: 'separator',
    tabindex: '0',
    '[attr.aria-orientation]': 'orientation()',
    '[attr.aria-label]': 'label()',
    '[attr.aria-valuenow]': 'value()',
    '[attr.aria-valuemin]': 'min()',
    '[attr.aria-valuemax]': 'max()',
    '[class.dragging]': 'dragging()',
    '(pointerdown)': 'onDown($event)',
    '(pointermove)': 'onMove($event)',
    '(pointerup)': 'onUp($event)',
    '(pointercancel)': 'onUp($event)',
    '(dblclick)': 'restored.emit()',
    '(keydown)': 'onKey($event)',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class Splitter {
  /** `vertical` divides side by side (drag left and right), `horizontal` one above the other. */
  readonly orientation = input.required<'vertical' | 'horizontal'>();
  readonly label = input.required<string>();
  /** For assistive technology: where the divider is, within min and max. */
  readonly value = input(50);
  readonly min = input(0);
  readonly max = input(100);
  /** Pixels per arrow key press. */
  readonly step = input(24);

  /** How far the divider moved, in pixels, along its axis: right or down is positive. */
  readonly moved = output<number>();
  readonly restored = output<void>();

  protected readonly dragging = signal(false);
  private last = 0;

  protected onDown(event: PointerEvent): void {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    this.dragging.set(true);
    this.last = this.along(event);
  }

  protected onMove(event: PointerEvent): void {
    if (!this.dragging()) {
      return;
    }
    const at = this.along(event);
    if (at !== this.last) {
      this.moved.emit(at - this.last);
      this.last = at;
    }
  }

  protected onUp(event: PointerEvent): void {
    if (this.dragging()) {
      (event.currentTarget as HTMLElement).releasePointerCapture?.(event.pointerId);
      this.dragging.set(false);
    }
  }

  protected onKey(event: KeyboardEvent): void {
    const vertical = this.orientation() === 'vertical';
    const keys: Record<string, number> = vertical
      ? { ArrowLeft: -1, ArrowRight: 1 }
      : { ArrowUp: -1, ArrowDown: 1 };
    const direction = keys[event.key];
    if (direction !== undefined) {
      event.preventDefault();
      this.moved.emit(direction * this.step() * (event.shiftKey ? 4 : 1));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      this.restored.emit();
    }
  }

  private along(event: PointerEvent): number {
    return this.orientation() === 'vertical' ? event.clientX : event.clientY;
  }
}
