// Groups and categories (docs/specs/categories.md, "Website"): three group toggles (news on,
// what's-on and classifieds off, kept in local storage), and the categories, with their
// labels and colours, from the server's /v1/categories: the site holds no category list.
import { derived, writable } from 'svelte/store';
import { api, type CategoryInfo, type Filter } from './api';
import { locale, type Locale } from './i18n';

/** The groups the server publishes (a closed set: `flagged` never is). */
export const GROUPS = ['news', 'whats_on', 'classified'] as const;
export type Group = (typeof GROUPS)[number];
/** On at the first visit: news only. */
export const DEFAULT_GROUPS: readonly Group[] = ['news'];

const storageKey = 'observe.groups';

function isGroup(value: unknown): value is Group {
  return typeof value === 'string' && (GROUPS as readonly string[]).includes(value);
}

/** The groups saved (`raw`, as stored), in the toggles' order; none valid: news. */
export function savedGroups(raw: string | null): Group[] {
  let parsed: unknown = null;
  try {
    parsed = raw === null ? null : JSON.parse(raw);
  } catch {
    parsed = null; // not ours, or damaged: the default
  }
  const on = Array.isArray(parsed) ? GROUPS.filter((g) => parsed.some((p: unknown) => isGroup(p) && p === g)) : [];
  return on.length > 0 ? on : [...DEFAULT_GROUPS];
}

/** The saved groups; storage can be missing or refused (private windows): then news. */
export function loadGroups(): Group[] {
  try {
    return savedGroups(globalThis.localStorage?.getItem(storageKey) ?? null);
  } catch {
    return [...DEFAULT_GROUPS]; // storage refused: not remembered
  }
}

export function saveGroups(on: ReadonlySet<Group>): void {
  try {
    globalThis.localStorage?.setItem(storageKey, JSON.stringify(GROUPS.filter((g) => on.has(g))));
  } catch {
    // Storage refused (a private window): the toggles hold for this visit only.
  }
}

/** What to ask the server for. Every chip of the groups that are on shown (`selected`
 * null, or all of them): those groups. Else the chosen categories of those groups (a
 * category implies its group on the server). */
export function filterParams(
  on: ReadonlySet<string>,
  list: readonly Pick<CategoryInfo, 'id' | 'group'>[],
  selected: ReadonlySet<string> | null,
): Filter {
  const chips = list.filter((c) => on.has(c.group)).map((c) => c.id);
  const chosen = selected === null ? chips : chips.filter((id) => selected.has(id));
  if (chosen.length === chips.length) return { groups: GROUPS.filter((g) => on.has(g)).join(',') };
  return { categories: chosen.join(',') };
}

/** A category's label in the language (Vietnamese or, for any other, English), or its id
 * when the list doesn't have it. */
export function labelIn(list: readonly CategoryInfo[], id: string, l: Locale): string {
  const c = list.find((k) => k.id === id);
  if (!c) return id;
  return l === 'vi' ? c.label_vi : c.label_en;
}

/** The pin colour of a category not in the list. */
const fallbackColour = '#2563eb';

/** The published categories, once loaded (empty until then, or if the server can't say). */
export const categoryList = writable<CategoryInfo[]>([]);

/** Loads the list. A failure is logged and tried again after 1 s, then twice as long each
 * time up to a minute, until it loads; meanwhile there are no chips and ids are labels.
 * `wait` is the pause (tests pass their own). */
export async function loadCategories(wait: (ms: number) => Promise<void> = (ms) => new Promise((r) => setTimeout(r, ms))): Promise<void> {
  for (let delay = 1_000; ; delay = Math.min(delay * 2, 60_000)) {
    try {
      categoryList.set((await api.categories()).categories);
      return;
    } catch (err) {
      console.error('categories', err);
    }
    await wait(delay);
  }
}

/** `$categoryLabel(id)` in components. */
export const categoryLabel = derived([categoryList, locale], ([list, l]) => (id: string) => labelIn(list, id, l));
/** `$categoryColour(id)` in components. */
export const categoryColour = derived(categoryList, (list) => (id: string | undefined) =>
  list.find((k) => k.id === id)?.colour ?? fallbackColour);

/** A story's group: the server says it; an id says it too (`group/name`). */
export function groupOf(story: { category: string; group?: string }): string {
  return story.group ?? story.category.split('/')[0] ?? story.category;
}
