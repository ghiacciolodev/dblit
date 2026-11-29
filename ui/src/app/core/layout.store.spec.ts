import { TestBed } from '@angular/core/testing';

import { DEFAULT_LAYOUT, LayoutStore, bounded } from './layout.store';

describe('LayoutStore', () => {
  beforeEach(() => localStorage.clear());

  it('keeps every panel within its bounds', () => {
    expect(bounded({ diagram: 0.01, editor: 2, assistant: 5000 })).toEqual({
      diagram: 0.2,
      editor: 0.8,
      assistant: 640,
    });
  });

  it('remembers the sizes for the next start and resets to the defaults', () => {
    const store = TestBed.inject(LayoutStore);
    store.set({ diagram: 0.4, assistant: 400 });
    TestBed.tick();

    expect(JSON.parse(localStorage.getItem('dblit.layout')!)).toEqual({
      ...DEFAULT_LAYOUT,
      diagram: 0.4,
      assistant: 400,
    });
    TestBed.resetTestingModule();
    expect(TestBed.inject(LayoutStore).layout().diagram).toBe(0.4);

    TestBed.inject(LayoutStore).reset();
    expect(TestBed.inject(LayoutStore).layout()).toEqual(DEFAULT_LAYOUT);
  });

  it('starts from the defaults when the saved entry is broken', () => {
    localStorage.setItem('dblit.layout', '{"diagram": "tall"');
    expect(TestBed.inject(LayoutStore).layout()).toEqual(DEFAULT_LAYOUT);
  });
});
