<!-- The website (docs/specs/web.md): the map, and beside it the city feed. A link can
     centre the map on a spot (`?at=lat,lng`) and pick the language (`?lang=en`). Group
     toggles (news on at first, kept) and category chips (from the server) say what both
     show (docs/specs/categories.md, "Website"). -->
<script lang="ts">
  import { onMount } from 'svelte';
  import type { Filter } from './lib/api';
  import FeedPanel from './lib/FeedPanel.svelte';
  import MapView from './lib/MapView.svelte';
  import {
    GROUPS, type Group, categoryColour, categoryLabel, categoryList, filterParams, loadCategories, loadGroups, saveGroups,
  } from './lib/groups';
  import { locale, locales, setLocale, t, type Locale } from './lib/i18n';

  const languageNames: Record<Locale, string> = { vi: 'Tiếng Việt', en: 'English' };

  function centreFromLink(): { lat: number; lng: number } | null {
    const at = new URLSearchParams(window.location.search).get('at');
    const [lat, lng] = (at ?? '').split(',').map(Number);
    if (lat === undefined || lng === undefined || !Number.isFinite(lat) || !Number.isFinite(lng)) return null;
    if (Math.abs(lat) > 90 || Math.abs(lng) > 180) return null;
    return { lat, lng };
  }

  const centre = centreFromLink();
  let groups = $state(new Set<Group>(loadGroups()));
  /** The chips chosen; null: every chip of the groups that are on. */
  let selected = $state<Set<string> | null>(null);
  const chips = $derived($categoryList.filter((c) => groups.has(c.group as Group)).map((c) => c.id));
  // Kept by value: the list arriving, or a group toggled back, asks again only when what is
  // asked for changes (a new object each time would make the map and feed ask twice).
  const filterKey = $derived(JSON.stringify(filterParams(groups, $categoryList, selected)));
  const filter = $derived(JSON.parse(filterKey) as Filter);
  const allShown = $derived(selected === null || chips.every((c) => selected!.has(c)));

  onMount(() => void loadCategories());

  /** A group on or off (never down to none); the chips start again from all. */
  function toggleGroup(g: Group) {
    const next = new Set(groups);
    if (next.has(g)) {
      if (next.size === 1) return;
      next.delete(g);
    } else {
      next.add(g);
    }
    groups = next;
    selected = null;
    saveGroups(next);
  }

  /** All shown: a chip shows only its category. Else it toggles (never down to none). */
  function toggle(c: string) {
    if (allShown) {
      selected = new Set([c]);
      return;
    }
    const next = new Set(selected);
    if (next.has(c)) {
      if (next.size === 1) return;
      next.delete(c);
    } else {
      next.add(c);
    }
    selected = next;
  }
</script>

<div class="page">
  <header class="top">
    <div class="brand">
      <h1>{$t('app.title')}</h1>
      <p>{$t('app.tagline')}</p>
    </div>
    <label class="language">
      <span>{$t('language.label')}</span>
      <select value={$locale} onchange={(e) => setLocale(e.currentTarget.value as Locale)}>
        {#each locales as l (l)}<option value={l}>{languageNames[l]}</option>{/each}
      </select>
    </label>
  </header>

  <div class="groups" role="group" aria-label={$t('groups.label')}>
    {#each GROUPS as g (g)}
      <button type="button" class="toggle" data-group={g} aria-pressed={groups.has(g)} onclick={() => toggleGroup(g)}>
        {$t(`group.${g}`)}
      </button>
    {/each}
  </div>

  <nav class="filters" aria-label={$t('filters.label')}>
    <button type="button" class="chip" aria-pressed={allShown} onclick={() => (selected = null)}>{$t('filters.all')}</button>
    {#each chips as c (c)}
      <button type="button" class="chip" data-category={c} aria-pressed={!allShown && selected!.has(c)}
        style:--colour={$categoryColour(c)} onclick={() => toggle(c)}>{$categoryLabel(c)}</button>
    {/each}
  </nav>

  <main class="body">
    <div class="map-area">
      <MapView {filter} {centre} />
    </div>
    <aside class="panel" aria-labelledby="panel-title">
      <div class="panel-head">
        <h2 id="panel-title">{$t('panel.feed')}</h2>
      </div>
      <FeedPanel {filter} />
    </aside>
  </main>
</div>

<style>
  .page { display: flex; flex-direction: column; height: 100vh; }
  .top { display: flex; justify-content: space-between; align-items: center; padding: 0.5rem 1rem; border-bottom: 1px solid #e5e7eb; gap: 1rem; }
  .brand h1 { font-size: 1.2rem; margin: 0; }
  .brand p { margin: 0; font-size: 0.8rem; color: #6b7280; }
  .language { display: flex; gap: 0.4rem; align-items: center; font-size: 0.85rem; }
  .filters { display: flex; gap: 0.4rem; padding: 0.4rem 1rem; overflow-x: auto; border-bottom: 1px solid #e5e7eb; }
  .chip { border: 1px solid #d1d5db; border-radius: 1rem; padding: 0.2rem 0.7rem; background: white; cursor: pointer; white-space: nowrap; font-size: 0.85rem; }
  .chip[aria-pressed='true'] { background: #1d4ed8; border-color: #1d4ed8; color: white; }
  .chip[data-category] { border-left: 0.35rem solid var(--colour); }
  .groups { display: flex; gap: 0.4rem; padding: 0.4rem 1rem 0; flex-wrap: wrap; }
  .toggle { border: 1px solid #d1d5db; border-radius: 0.4rem; padding: 0.25rem 0.7rem; background: white; cursor: pointer; font-size: 0.85rem; }
  .toggle[aria-pressed='true'] { background: #111827; border-color: #111827; color: white; }
  .body { flex: 1; display: grid; grid-template-columns: 1fr 24rem; min-height: 0; }
  .map-area { min-height: 0; }
  .panel { overflow-y: auto; padding: 0 1rem 1rem; border-left: 1px solid #e5e7eb; }
  .panel-head { display: flex; align-items: center; position: sticky; top: 0; background: white; padding: 0.6rem 0; z-index: 1; }
  .panel-head h2 { margin: 0; font-size: 1.05rem; }
  @media (max-width: 760px) {
    .body { grid-template-columns: 1fr; grid-template-rows: 55vh auto; }
    .panel { border-left: none; border-top: 1px solid #e5e7eb; }
  }
</style>
