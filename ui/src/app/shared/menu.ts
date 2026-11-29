import {
  ChangeDetectionStrategy,
  Component,
  ElementRef,
  afterNextRender,
  computed,
  inject,
  input,
  output,
  signal,
  viewChildren,
} from '@angular/core';

import { Icon, IconName } from './icon';

export interface MenuAction {
  kind: 'action';
  label: string;
  /** Shown on the right, the way desktop menus teach their shortcuts. */
  shortcut?: string;
  disabled?: boolean;
  /** For a choice among several (radio) or an on/off item (checkbox). */
  checked?: boolean;
  role?: 'radio' | 'checkbox';
  run: () => unknown;
}

export interface MenuSeparator {
  kind: 'separator';
}

/** A group title inside a menu, not selectable. */
export interface MenuHeading {
  kind: 'heading';
  label: string;
}

export type MenuEntry = MenuAction | MenuSeparator | MenuHeading;

export interface MenuModel {
  label: string;
  entries: MenuEntry[];
}

/** Why a menu closed: its owner decides where focus goes next. */
export type MenuClose = 'select' | 'escape' | 'tab' | 'left' | 'right';

let nextId = 0;

const MENU_STYLES = `
  .menu {
    position: absolute;
    top: calc(100% + 4px);
    left: 0;
    z-index: 50;
    min-width: 13rem;
    padding: 0.3rem;
    border: 1px solid var(--border);
    border-radius: 0.6rem;
    background: var(--surface);
    box-shadow: var(--shadow-pop);
  }
  .menu:focus {
    outline: none;
  }
  .menu.end {
    left: auto;
    right: 0;
  }
  .item {
    display: grid;
    grid-template-columns: 1rem 1fr auto;
    align-items: center;
    gap: 0.4rem;
    width: 100%;
    padding: 0.3rem 0.6rem 0.3rem 0.35rem;
    border: 0;
    border-radius: 0.35rem;
    background: transparent;
    color: var(--text);
    font: inherit;
    text-align: left;
    white-space: nowrap;
    cursor: default;
  }
  .item:focus-visible,
  .item:hover:not(:disabled) {
    outline: none;
    background: var(--accent);
    color: var(--accent-text);
  }
  .item:disabled {
    opacity: 1;
    color: var(--text-muted);
  }
  .item:disabled .shortcut {
    opacity: 0.7;
  }
  .shortcut {
    padding-left: 1.5rem;
    color: inherit;
    opacity: 0.75;
    font-size: 0.92em;
  }
  .separator {
    height: 1px;
    margin: 0.3rem 0.4rem;
    background: var(--border);
  }
  .heading {
    padding: 0.35rem 0.6rem 0.15rem 1.75rem;
    color: var(--text-muted);
    font-size: 0.85em;
    font-weight: 600;
  }
`;

/**
 * The open list of a menu: arrow keys, Home and End move, Enter and Space choose, Escape and Tab
 * close, left and right go to the neighbouring menu of a menu bar. Disabled items stay in the
 * list (so what exists is visible) but are skipped by the keyboard.
 */
@Component({
  selector: 'app-menu-list',
  imports: [Icon],
  template: `
    <div
      class="menu"
      [class.end]="align() === 'end'"
      role="menu"
      tabindex="-1"
      [attr.aria-labelledby]="labelledBy()"
      (keydown)="onKeydown($event)"
    >
      @for (entry of entries(); track $index) {
        @switch (entry.kind) {
          @case ('separator') {
            <div class="separator" role="separator"></div>
          }
          @case ('heading') {
            <div class="heading" role="presentation">{{ entry.label }}</div>
          }
          @case ('action') {
            @if (entry.kind === 'action') {
              <button
                #item
                type="button"
                class="item"
                tabindex="-1"
                [attr.role]="entry.role ? 'menuitem' + entry.role : 'menuitem'"
                [attr.aria-checked]="entry.role ? !!entry.checked : null"
                [attr.aria-keyshortcuts]="entry.shortcut ?? null"
                [disabled]="entry.disabled"
                (click)="choose(entry)"
                (pointerenter)="$any($event.currentTarget).focus()"
              >
                <span class="mark">
                  @if (entry.checked) {
                    <app-icon name="check" />
                  }
                </span>
                <span class="label">{{ entry.label }}</span>
                <span class="shortcut">{{ entry.shortcut }}</span>
              </button>
            }
          }
        }
      }
    </div>
  `,
  styles: MENU_STYLES,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MenuList {
  readonly entries = input.required<MenuEntry[]>();
  readonly labelledBy = input<string | null>(null);
  readonly align = input<'start' | 'end'>('start');
  readonly closed = output<MenuClose>();

  private readonly items = viewChildren<ElementRef<HTMLButtonElement>>('item');

  constructor() {
    afterNextRender(() => this.move(0));
  }

  protected choose(entry: MenuAction): void {
    if (entry.disabled) {
      return;
    }
    this.closed.emit('select');
    entry.run();
  }

  protected onKeydown(event: KeyboardEvent): void {
    const enabled = this.enabled();
    const current = enabled.indexOf(event.target as HTMLButtonElement);
    switch (event.key) {
      case 'ArrowDown':
        this.move(current + 1);
        break;
      case 'ArrowUp':
        this.move(current < 0 ? enabled.length - 1 : current - 1);
        break;
      case 'Home':
        this.move(0);
        break;
      case 'End':
        this.move(enabled.length - 1);
        break;
      case 'Escape':
        this.closed.emit('escape');
        break;
      case 'Tab':
        this.closed.emit('tab');
        return;
      case 'ArrowLeft':
        this.closed.emit('left');
        break;
      case 'ArrowRight':
        this.closed.emit('right');
        break;
      default:
        return;
    }
    event.preventDefault();
    event.stopPropagation();
  }

  private enabled(): HTMLButtonElement[] {
    return this.items()
      .map((item) => item.nativeElement)
      .filter((item) => !item.disabled);
  }

  /** Focuses the enabled item at `index`, wrapping around at both ends. */
  private move(index: number): void {
    const enabled = this.enabled();
    if (enabled.length === 0) {
      return;
    }
    enabled[((index % enabled.length) + enabled.length) % enabled.length]?.focus();
  }
}

/** A button that opens a menu, such as Export in a panel's toolbar. */
@Component({
  selector: 'app-menu-button',
  imports: [Icon, MenuList],
  template: `
    <button
      #trigger
      type="button"
      class="trigger"
      [class.ghost]="ghost()"
      [id]="id"
      aria-haspopup="menu"
      [attr.aria-expanded]="open()"
      [title]="title() ?? ''"
      (click)="open.set(!open())"
      (keydown)="onTriggerKey($event)"
    >
      @if (icon(); as name) {
        <app-icon [name]="name" />
      }
      <span>{{ label() }}</span>
      <app-icon class="chevron" name="chevron" />
    </button>
    @if (open()) {
      <app-menu-list
        [entries]="entries()"
        [labelledBy]="id"
        [align]="align()"
        (closed)="onClosed($event)"
      />
    }
  `,
  styles: `
    :host {
      position: relative;
      display: inline-flex;
    }
    .trigger {
      display: inline-flex;
      align-items: center;
      gap: 0.35rem;
    }
    .chevron {
      font-size: 0.8em;
      opacity: 0.7;
    }
  `,
  host: { '(document:pointerdown)': 'onOutside($event)' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MenuButton {
  readonly label = input.required<string>();
  readonly entries = input.required<MenuEntry[]>();
  readonly icon = input<IconName | null>(null);
  readonly title = input<string | null>(null);
  readonly align = input<'start' | 'end'>('start');
  readonly ghost = input(false);

  protected readonly id = `menu-button-${nextId++}`;
  protected readonly open = signal(false);
  private readonly host = inject(ElementRef<HTMLElement>);

  protected onTriggerKey(event: KeyboardEvent): void {
    if (event.key === 'ArrowDown') {
      event.preventDefault();
      this.open.set(true);
    }
  }

  protected onClosed(reason: MenuClose): void {
    if (reason === 'left' || reason === 'right') {
      return;
    }
    this.open.set(false);
    if (reason !== 'tab') {
      this.trigger()?.focus();
    }
  }

  protected onOutside(event: PointerEvent): void {
    if (this.open() && !this.host.nativeElement.contains(event.target as Node)) {
      this.open.set(false);
    }
  }

  private trigger(): HTMLButtonElement | null {
    return this.host.nativeElement.querySelector('.trigger');
  }
}

/**
 * The application's menu bar, as on the desktop: one top item per menu, arrows move between them
 * (and between open menus), F10 reaches it from anywhere (see App). Only one top item is in the
 * Tab order at a time, so Tab passes the whole bar in one step.
 */
@Component({
  selector: 'app-menu-bar',
  imports: [MenuList],
  template: `
    <div class="bar" role="menubar" [attr.aria-label]="label()">
      @for (menu of menus(); track menu.label; let i = $index) {
        <div class="top">
          <button
            #top
            type="button"
            class="top-item"
            role="menuitem"
            aria-haspopup="menu"
            [id]="id + '-' + i"
            [attr.aria-expanded]="openIndex() === i"
            [tabindex]="focusIndex() === i ? 0 : -1"
            (click)="toggle(i)"
            (pointerenter)="openIndex() !== null && openIndex() !== i && openAt(i)"
            (keydown)="onTopKey($event, i)"
            (focus)="focusIndex.set(i)"
          >
            {{ menu.label }}
          </button>
          @if (openIndex() === i) {
            <app-menu-list
              [entries]="menu.entries"
              [labelledBy]="id + '-' + i"
              (closed)="onClosed($event, i)"
            />
          }
        </div>
      }
    </div>
  `,
  styles: `
    .bar {
      display: flex;
      align-items: center;
      gap: 0.1rem;
    }
    .top {
      position: relative;
    }
    .top-item {
      padding: 0.2rem 0.6rem;
      border: 0;
      border-radius: 0.35rem;
      background: transparent;
      color: var(--text);
      font-size: inherit;
      box-shadow: none;
    }
    .top-item:hover,
    .top-item[aria-expanded='true'] {
      background: var(--hover);
    }
  `,
  host: { '(document:pointerdown)': 'onOutside($event)' },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class MenuBar {
  readonly menus = input.required<MenuModel[]>();
  readonly label = input('Menu');

  protected readonly id = `menubar-${nextId++}`;
  protected readonly openIndex = signal<number | null>(null);
  protected readonly focusIndex = signal(0);
  protected readonly count = computed(() => this.menus().length);
  private readonly tops = viewChildren<ElementRef<HTMLButtonElement>>('top');
  private readonly host = inject(ElementRef<HTMLElement>);

  /** Puts the keyboard on the first menu, for F10. */
  focusFirst(): void {
    this.focusIndex.set(0);
    this.tops()[0]?.nativeElement.focus();
  }

  protected toggle(index: number): void {
    this.openIndex.set(this.openIndex() === index ? null : index);
  }

  protected openAt(index: number): void {
    this.focusIndex.set(index);
    this.openIndex.set(index);
  }

  protected onTopKey(event: KeyboardEvent, index: number): void {
    const n = this.count();
    switch (event.key) {
      case 'ArrowRight':
        this.focusTop((index + 1) % n);
        break;
      case 'ArrowLeft':
        this.focusTop((index - 1 + n) % n);
        break;
      case 'ArrowDown':
      case 'Enter':
      case ' ':
        this.openAt(index);
        break;
      case 'Escape':
        this.openIndex.set(null);
        break;
      default:
        return;
    }
    event.preventDefault();
  }

  protected onClosed(reason: MenuClose, index: number): void {
    const n = this.count();
    switch (reason) {
      case 'left':
        this.openAt((index - 1 + n) % n);
        break;
      case 'right':
        this.openAt((index + 1) % n);
        break;
      case 'escape':
        this.openIndex.set(null);
        this.focusTop(index);
        break;
      default:
        this.openIndex.set(null);
    }
  }

  protected onOutside(event: PointerEvent): void {
    if (this.openIndex() !== null && !this.host.nativeElement.contains(event.target as Node)) {
      this.openIndex.set(null);
    }
  }

  private focusTop(index: number): void {
    this.focusIndex.set(index);
    this.tops()[index]?.nativeElement.focus();
  }
}
