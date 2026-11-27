import { TestBed } from '@angular/core/testing';

import { AssistantStore } from '../../core/assistant.store';
import { COMMANDS } from '../../core/ipc/commands';
import { Note } from '../../core/ipc/types';
import { SessionStore } from '../../core/session.store';
import { fakeCommands, opened, settle } from '../../testing/fixtures';
import { NotesEditor } from './notes-editor';

describe('NotesEditor', () => {
  it('saves a column note on change and skips unchanged text', async () => {
    const saved: Note[] = [];
    let stored: Note[] = [{ table_id: 'customers', column: 'name', text: 'full name' }];
    TestBed.configureTestingModule({
      imports: [NotesEditor],
      providers: [
        {
          provide: COMMANDS,
          useValue: fakeCommands({
            listNotes: async () => stored,
            saveNote: async (note) => {
              const full = { ...note, column: note.column ?? null };
              saved.push(full);
              stored = [...stored, full];
              return stored;
            },
          }),
        },
      ],
    });
    const session = TestBed.inject(SessionStore);
    session.database.set(opened);
    session.schema.set(opened.schema);
    await TestBed.inject(AssistantStore).loadNotes();
    const fixture = TestBed.createComponent(NotesEditor);
    fixture.detectChanges();
    const el = fixture.nativeElement as HTMLElement;

    const inputs = [...el.querySelectorAll('input')];
    // customers is the first table: id, name.
    expect(inputs.map((i) => i.value)).toEqual(['', 'full name']);

    inputs[1].dispatchEvent(new Event('change'));
    await settle();
    expect(saved).toEqual([]);

    inputs[0].value = 'never shown to customers';
    inputs[0].dispatchEvent(new Event('change'));
    await settle();
    expect(saved).toEqual([
      { table_id: 'customers', column: 'id', text: 'never shown to customers' },
    ]);
  });
});
