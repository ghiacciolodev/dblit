import { TestBed } from '@angular/core/testing';
import axe from 'axe-core';

import { App } from './app';
import { CHANNELS, MessageChannel } from './core/assistant.store';
import { COMMANDS } from './core/ipc/commands';
import { SessionStore } from './core/session.store';
import { AssistantPanel } from './features/assistant/assistant-panel';
import { ConnectionForm } from './features/connections/connection-form';
import { ImportForm } from './features/connections/import-form';
import { ResultsTable } from './features/results/results-table';
import { LAYOUT_ENGINE } from './features/schema-diagram/layout-engine';
import {
  assistantReady,
  fakeCommands,
  fakeLayout,
  importPreview,
  opened,
  result,
  settle,
} from './testing/fixtures';

class TestChannel<T> implements MessageChannel<T> {
  onmessage: (message: T) => void = () => undefined;
}

/**
 * WCAG A and AA rules that jsdom can evaluate. Colour contrast needs a real renderer, so it is
 * left to the colour tokens' own check.
 */
async function violations(root: Element): Promise<string[]> {
  const report = await axe.run(root, {
    runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'] },
    rules: { 'color-contrast': { enabled: false } },
  });
  return report.violations.map(
    (v) => `${v.id}: ${v.help} (${v.nodes.map((n) => n.target.join(' ')).join(', ')})`,
  );
}

function configure() {
  TestBed.configureTestingModule({
    providers: [
      {
        provide: COMMANDS,
        useValue: fakeCommands({ assistantStatus: async () => assistantReady }),
      },
      { provide: CHANNELS, useValue: () => new TestChannel() },
      { provide: LAYOUT_ENGINE, useValue: fakeLayout },
    ],
  });
}

describe('accessibility', () => {
  it('the check itself finds a violation when there is one', async () => {
    const probe = document.createElement('div');
    probe.innerHTML = '<img src="x.png"><button></button>';
    document.body.append(probe);
    const found = await violations(probe);
    probe.remove();
    expect(found.some((v) => v.startsWith('image-alt'))).toBe(true);
    expect(found.some((v) => v.startsWith('button-name'))).toBe(true);
  });

  it('the start screen has no violations', async () => {
    configure();
    const fixture = TestBed.createComponent(App);
    fixture.detectChanges();
    await settle();
    fixture.detectChanges();
    expect(await violations(fixture.nativeElement)).toEqual([]);
  });

  it('the open database, with diagram, editor and results, has no violations', async () => {
    configure();
    const session = TestBed.inject(SessionStore);
    const fixture = TestBed.createComponent(App);
    fixture.detectChanges();
    session.database.set(opened);
    session.schema.set(opened.schema);
    session.result.set(result);
    await settle();
    fixture.detectChanges();
    await settle();
    fixture.detectChanges();
    expect(await violations(fixture.nativeElement)).toEqual([]);
  });

  it('the assistant panel, with its model settings open, has no violations', async () => {
    configure();
    TestBed.inject(SessionStore).database.set(opened);
    const fixture = TestBed.createComponent(AssistantPanel);
    fixture.detectChanges();
    await settle();
    fixture.detectChanges();
    const details = fixture.nativeElement.querySelectorAll(
      'details',
    ) as NodeListOf<HTMLDetailsElement>;
    details.forEach((d) => (d.open = true));
    (fixture.nativeElement.querySelector('input[value=api]') as HTMLInputElement | null)?.click();
    fixture.detectChanges();
    await settle();
    fixture.detectChanges();
    expect(await violations(fixture.nativeElement)).toEqual([]);
  });

  it('the connection form, with the SSH tunnel on, has no violations', async () => {
    configure();
    const fixture = TestBed.createComponent(ConnectionForm);
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;
    el.querySelectorAll('details').forEach((d) => ((d as HTMLDetailsElement).open = true));
    (el.querySelector('details.advanced input[type=checkbox]') as HTMLInputElement).click();
    fixture.detectChanges();
    expect(await violations(el)).toEqual([]);
  });

  it('the import preview and the results table have no violations', async () => {
    configure();
    const form = TestBed.createComponent(ImportForm);
    form.componentRef.setInput('preview', importPreview);
    form.detectChanges();
    expect(await violations(form.nativeElement)).toEqual([]);

    TestBed.inject(SessionStore).result.set(result);
    const table = TestBed.createComponent(ResultsTable);
    table.detectChanges();
    expect(await violations(table.nativeElement)).toEqual([]);
  });
});
