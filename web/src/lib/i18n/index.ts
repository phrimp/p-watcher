// i18n (docs/specs/web.md, "Languages"): the languages, their messages, the language in
// use (a store components read through `t`), and times as people in the city read them.
// Adding a language: a file like en.ts typed `Messages`, and an entry in `messages` and
// `localeTags`; the type checker and the unit tests catch anything missing.
import { derived, writable } from 'svelte/store';
import { en } from './en';
import { vi, type Message, type MessageKey, type Messages, type PluralForms } from './vi';

export const messages = { vi, en } satisfies Record<string, Messages>;
export type Locale = keyof typeof messages;
export const locales = Object.keys(messages) as Locale[];
export const defaultLocale: Locale = 'vi';
/** The BCP 47 tags Intl formats with. */
const localeTags: Record<Locale, string> = { vi: 'vi-VN', en: 'en-GB' };
/** The read model's categories and states (server-go.md, "story object"). */
export const CATEGORIES = ['incident', 'traffic', 'utilities', 'notice', 'weather', 'infrastructure', 'community', 'other'] as const;
export type Category = (typeof CATEGORIES)[number];
export const STATES = ['emerging', 'confirmed', 'updating', 'resolving', 'resolved'] as const;
export const CITY_ZONE = 'Asia/Ho_Chi_Minh';

type Params = Record<string, string | number>;

function isLocale(value: string | null | undefined): value is Locale {
  return value != null && (locales as string[]).includes(value);
}

/** A message in `locale`, its {placeholders} filled from `params` (left as they are when
 * missing, so a gap shows), its plural form chosen by `params.count`. */
export function translate(locale: Locale, key: MessageKey | `category.${string}` | `state.${string}`, params: Params = {}): string {
  const table = messages[locale] as Record<string, Message>;
  const message = table[key];
  if (message === undefined) return key; // an unknown category or state from the server: shown as sent
  const text = typeof message === 'string' ? message : pick(localeTags[locale], message, Number(params.count ?? 0));
  return fill(text, params);
}

function fill(text: string, params: Params): string {
  return text.replace(/\{(\w+)\}/g, (whole, name: string) => (name in params ? String(params[name]) : whole));
}

/** The plural form `tag`'s rules choose for `count`; a form not spelled out: `other`. */
function pick(tag: string, forms: PluralForms, count: number): string {
  return forms[new Intl.PluralRules(tag).select(count)] ?? forms.other;
}

/** Plural forms filled for each count, under any language's rules (for tests of a
 * language's plural messages). */
export function pluralFor(tag: string, forms: PluralForms, counts: number[]): string[] {
  return counts.map((count) => fill(pick(tag, forms, count), { count }));
}

/** The language to use: the link's (`?lang=`), else the saved choice, else the browser's
 * first we have, else Vietnamese. */
export function pickLocale(fromLink: string | null, saved: string | null, browser: readonly string[]): Locale {
  if (isLocale(fromLink)) return fromLink;
  if (isLocale(saved)) return saved;
  for (const tag of browser) {
    const base = tag.toLowerCase().split('-')[0];
    if (isLocale(base)) return base;
  }
  return defaultLocale;
}

/** How long ago, in the language ("5 phút trước", "3 hours ago"). */
export function formatRelative(at: Date, now: Date, locale: Locale): string {
  const seconds = Math.round((at.getTime() - now.getTime()) / 1000);
  const format = new Intl.RelativeTimeFormat(localeTags[locale], { numeric: 'always' });
  const steps: [Intl.RelativeTimeFormatUnit, number][] = [['day', 86_400], ['hour', 3_600], ['minute', 60]];
  for (const [unit, size] of steps) {
    if (Math.abs(seconds) >= size) return format.format(Math.trunc(seconds / size), unit);
  }
  return format.format(seconds, 'second');
}

/** The date and clock time in the city's zone. */
export function formatTime(at: Date, locale: Locale): string {
  return new Intl.DateTimeFormat(localeTags[locale], {
    timeZone: CITY_ZONE, day: '2-digit', month: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false,
  }).format(at);
}

const storageKey = 'observe.locale';

/** The saved choice; storage can be missing or refused (private windows): then none. */
function saved(): string | null {
  try {
    return globalThis.localStorage?.getItem(storageKey) ?? null;
  } catch {
    return null; // storage refused: the choice just isn't remembered
  }
}

/** The language in use. */
export const locale = writable<Locale>(
  typeof window === 'undefined'
    ? defaultLocale
    : pickLocale(new URLSearchParams(window.location.search).get('lang'), saved(), navigator.languages ?? []),
);

/** Changes the language, remembers it, and tells the page (`<html lang>`). */
export function setLocale(next: Locale): void {
  locale.set(next);
  try {
    globalThis.localStorage?.setItem(storageKey, next);
  } catch {
    // Storage refused (a private window): the language holds for this visit only.
  }
}

if (typeof document !== 'undefined') {
  locale.subscribe((l) => document.documentElement.setAttribute('lang', l));
}

/** `$t('key', params)` in components: the message in the language in use. */
export const t = derived(locale, (l) => (key: Parameters<typeof translate>[1], params?: Params) => translate(l, key, params));

export type { MessageKey, PluralForms };
