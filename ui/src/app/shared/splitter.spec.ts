import { Component, signal } from '@angular/core';
import { TestBed } from '@angular/core/testing';

import { Splitter } from './splitter';

@Component({
  imports: [Splitter],
  template: `<app-splitter
    orientation="vertical"
    label="Resize"
    [value]="40"
    (moved)="moves.push($event)"
    (restored)="resets.set(resets() + 1)"
  />`,
})
class Host {
  readonly moves: number[] = [];
  readonly resets = signal(0);
}

function render() {
  const fixture = TestBed.createComponent(Host);
  fixture.detectChanges();
  const el = fixture.nativeElement.querySelector('app-splitter') as HTMLElement;
  return { host: fixture.componentInstance, el };
}

describe('Splitter', () => {
  it('is a focusable separator that says where it is', () => {
    const { el } = render();

    expect(el.getAttribute('role')).toBe('separator');
    expect(el.getAttribute('aria-orientation')).toBe('vertical');
    expect(el.getAttribute('aria-valuenow')).toBe('40');
    expect(el.tabIndex).toBe(0);
  });

  it('moves with the arrow keys, further with Shift, and resets with Enter', () => {
    const { host, el } = render();
    const key = (key: string, shiftKey = false) =>
      el.dispatchEvent(new KeyboardEvent('keydown', { key, shiftKey, bubbles: true }));

    key('ArrowRight');
    key('ArrowLeft', true);
    // Up and down do nothing on a divider that moves sideways.
    key('ArrowUp');
    key('Enter');

    expect(host.moves).toEqual([24, -96]);
    expect(host.resets()).toBe(1);
  });

  it('reports a drag as the distance moved and resets on double click', () => {
    const { host, el } = render();
    el.setPointerCapture = () => undefined;
    el.releasePointerCapture = () => undefined;
    const pointer = (type: string, clientX: number) =>
      el.dispatchEvent(new PointerEvent(type, { clientX, button: 0, pointerId: 1, bubbles: true }));

    pointer('pointerdown', 100);
    pointer('pointermove', 130);
    pointer('pointermove', 120);
    pointer('pointerup', 120);
    // After release, movement is not a drag.
    pointer('pointermove', 200);
    el.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));

    expect(host.moves).toEqual([30, -10]);
    expect(host.resets()).toBe(1);
  });
});
