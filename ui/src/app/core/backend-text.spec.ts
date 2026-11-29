import { describe, expect, it } from 'vitest';

import { BACKEND_TEMPLATES, backendText, knownBackendText } from './backend-text';
import { errorMessage } from './ipc/types';

describe('backend messages', () => {
  it('matches every template with sample values in place of the placeholders', () => {
    for (const template of BACKEND_TEMPLATES) {
      const sample = template.replace(/\{[^}]*\}/g, 'x1');
      expect(knownBackendText(sample), template).not.toBeNull();
    }
  });

  it('keeps the values and renders the fixed text through $localize', () => {
    expect(
      backendText(
        'the function pg_read_file can reach files, the network or the database engine itself',
      ),
    ).toBe('the function pg_read_file can reach files, the network or the database engine itself');
    expect(backendText('the query took longer than 30s and was stopped')).toBe(
      'the query took longer than 30s and was stopped',
    );
  });

  it('translates a message nested in another one', () => {
    expect(knownBackendText('the SSH server bastion refused the login: no password is saved')).toBe(
      'the SSH server bastion refused the login: no password is saved',
    );
  });

  it('leaves text from a database server as it came', () => {
    const server = 'relation "clients" does not exist';
    expect(knownBackendText(server)).toBeNull();
    expect(errorMessage({ code: 'query_failed', message: server })).toBe(server);
  });

  it('is applied to command errors', () => {
    expect(errorMessage({ code: 'no_database', message: 'no database is open' })).toBe(
      'no database is open',
    );
  });
});
