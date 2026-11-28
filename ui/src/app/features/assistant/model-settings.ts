import {
  ChangeDetectionStrategy,
  Component,
  OnInit,
  computed,
  inject,
  signal,
} from '@angular/core';

import { AssistantStore } from '../../core/assistant.store';
import { COMMANDS } from '../../core/ipc/commands';
import { ApiPreset, ApiService, ProviderKind, errorMessage } from '../../core/ipc/types';

/**
 * Which model writes the SQL: Ollama on this computer, or a model API reached with a key. The
 * choice is saved in config.toml and the key in the system keychain; the key is sent to the
 * backend once and never comes back to the page.
 */
@Component({
  selector: 'app-model-settings',
  template: `
    @if (assistant.status(); as status) {
      <form (submit)="$event.preventDefault(); save()">
        <fieldset>
          <legend class="sr-only" i18n="@@model.provider">Model</legend>
          <label class="choice">
            <input
              type="radio"
              name="provider"
              value="local"
              [checked]="provider() === 'local'"
              (change)="picked.set('local')"
            />
            <span i18n="@@model.local">Local model (Ollama)</span>
          </label>
          <label class="choice">
            <input
              type="radio"
              name="provider"
              value="api"
              [checked]="provider() === 'api'"
              (change)="picked.set('api')"
            />
            <span i18n="@@model.api">Model API with a key</span>
          </label>
        </fieldset>

        @if (provider() === 'api') {
          <label class="field">
            <span i18n="@@model.service">Service</span>
            <select [value]="service()" (change)="pickService($any($event.target).value)">
              @for (preset of presets(); track preset.service) {
                <option [value]="preset.service">{{ preset.label }}</option>
              }
            </select>
          </label>
          <label class="field">
            <span i18n="@@model.url">API address</span>
            <input
              type="url"
              [value]="url()"
              (input)="urlDraft.set($any($event.target).value)"
              [placeholder]="preset()?.url ?? ''"
            />
          </label>
          <label class="field">
            <span i18n="@@model.name">Model</span>
            <input
              type="text"
              [value]="model()"
              (input)="modelDraft.set($any($event.target).value)"
              [placeholder]="preset()?.model ?? ''"
              list="api-models"
            />
            <datalist id="api-models">
              @for (id of models(); track id) {
                <option [value]="id"></option>
              }
            </datalist>
          </label>
          <label class="field">
            <span i18n="@@model.key">API key</span>
            <input
              type="password"
              autocomplete="off"
              [value]="key()"
              (input)="key.set($any($event.target).value)"
              [placeholder]="hasKey() ? savedPlaceholder : ''"
            />
          </label>
          <div class="actions">
            <button type="button" (click)="check()" [disabled]="checking()" i18n="@@model.check">
              Check
            </button>
            @if (checkResult(); as result) {
              <span class="muted" role="status" [class.bad]="!result.ok">{{ result.text }}</span>
            }
          </div>
          @if (service() === 'azure') {
            <p class="muted" i18n="@@model.azureHelp">
              Use your resource's address and the name of your deployment as the model.
            </p>
          }
          <p class="muted" i18n="@@model.privacy">
            The API receives the schema, your notes and your questions. Values read from the
            database are never sent to it.
          </p>
        }

        <div class="actions">
          <button type="submit" class="primary" [disabled]="saving()" i18n="@@model.save">
            Save
          </button>
          @if (provider() === 'api' && hasKey()) {
            <button type="button" (click)="forget()" [disabled]="saving()" i18n="@@model.forget">
              Remove key
            </button>
          }
        </div>
        @if (saved()) {
          <p class="muted" role="status" i18n="@@model.saved">Saved.</p>
        }
      </form>
    }
  `,
  styles: `
    form {
      display: grid;
      gap: 0.5rem;
      font-size: 0.8125rem;
    }
    fieldset {
      display: grid;
      gap: 0.25rem;
      margin: 0;
      padding: 0;
      border: 0;
    }
    .choice {
      display: flex;
      gap: 0.375rem;
      align-items: center;
    }
    .field {
      display: grid;
      gap: 0.125rem;
    }
    .actions {
      display: flex;
      gap: 0.5rem;
    }
    .muted {
      margin: 0;
      color: var(--text-muted);
    }
    .actions .muted {
      align-self: center;
    }
    .bad {
      color: var(--warning);
    }
    input {
      font: inherit;
    }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ModelSettings implements OnInit {
  protected readonly assistant = inject(AssistantStore);
  private readonly commands = inject(COMMANDS);

  protected readonly presets = signal<ApiPreset[]>([]);

  protected readonly savedPlaceholder = $localize`:@@model.keySaved:saved; type a new one to replace it`;

  protected readonly picked = signal<ProviderKind | null>(null);
  protected readonly serviceDraft = signal<ApiService | null>(null);
  protected readonly urlDraft = signal<string | null>(null);
  protected readonly modelDraft = signal<string | null>(null);
  protected readonly key = signal('');
  protected readonly saving = signal(false);
  protected readonly checking = signal(false);
  /** Models the service listed on the last check, offered as suggestions in the model field. */
  protected readonly models = signal<string[]>([]);
  protected readonly checkResult = signal<{ ok: boolean; text: string } | null>(null);
  protected readonly saved = signal(false);

  protected readonly provider = computed(
    () => this.picked() ?? this.assistant.status()?.provider ?? 'local',
  );
  protected readonly service = computed(
    () => this.serviceDraft() ?? this.assistant.status()?.api_service ?? 'groq',
  );
  protected readonly preset = computed(() =>
    this.presets().find((p) => p.service === this.service()),
  );
  /** Whether the service shown has a saved key, which may differ from the one in use. */
  protected readonly hasKey = computed(
    () => this.assistant.status()?.keys_saved.includes(this.service()) ?? false,
  );
  protected readonly url = computed(
    () => this.urlDraft() ?? this.assistant.status()?.api_url ?? '',
  );
  protected readonly model = computed(
    () => this.modelDraft() ?? this.assistant.status()?.api_model ?? '',
  );

  async ngOnInit(): Promise<void> {
    try {
      this.presets.set(await this.commands.apiPresets());
    } catch {
      // Without the list the fields still work: the user types address and model.
      this.presets.set([]);
    }
  }

  /** Lists the service's models with the key typed, or the saved one: no tokens spent. */
  protected async check(): Promise<void> {
    this.checking.set(true);
    this.checkResult.set(null);
    const key = this.key().trim();
    try {
      const models = await this.commands.checkApi(this.choice(), key === '' ? null : key);
      this.models.set(models);
      const wanted = this.model().trim();
      // Some services list only part of what they serve, so a missing name is a warning only.
      const missing = wanted !== '' && models.length > 0 && !models.includes(wanted);
      const text = missing
        ? $localize`:@@model.checkNoModel:The key works, but ${wanted}:model: is not among the ${models.length}:count: models of this service.`
        : $localize`:@@model.checkOk:The key works: ${models.length}:count: models available.`;
      this.checkResult.set({ ok: !missing, text });
    } catch (error) {
      this.models.set([]);
      this.checkResult.set({ ok: false, text: errorMessage(error) });
    } finally {
      this.checking.set(false);
    }
  }

  private choice() {
    return {
      provider: this.provider(),
      api_service: this.service(),
      api_url: this.url(),
      api_model: this.model(),
    };
  }

  /** Another service starts from its own address and model. */
  protected pickService(service: ApiService): void {
    this.models.set([]);
    this.checkResult.set(null);
    this.serviceDraft.set(service);
    const preset = this.presets().find((p) => p.service === service);
    this.urlDraft.set(preset?.url ?? '');
    this.modelDraft.set(preset?.model ?? '');
    this.key.set('');
  }

  protected async save(): Promise<void> {
    this.saving.set(true);
    this.saved.set(false);
    const key = this.key().trim();
    const ok = await this.assistant.saveModel(this.choice(), key === '' ? null : key);
    this.saving.set(false);
    if (ok) {
      // The key is in the keychain now; the page keeps no copy.
      this.key.set('');
      this.picked.set(null);
      this.serviceDraft.set(null);
      this.urlDraft.set(null);
      this.modelDraft.set(null);
      this.saved.set(true);
    }
  }

  protected async forget(): Promise<void> {
    this.saving.set(true);
    await this.assistant.forgetKey(this.service());
    this.saving.set(false);
  }
}
