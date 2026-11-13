<!-- The website (docs/specs/web.md): the map, and beside it the city feed or the stories
     near a tapped spot. A link can open a spot (`?at=lat,lng`) and pick the language
     (`?lang=en`). -->
<script lang="ts">
  import { categoriesParam } from './lib/api';
  import FeedPanel from './lib/FeedPanel.svelte';
  import MapView from './lib/MapView.svelte';
  import SpotPanel from './lib/SpotPanel.svelte';
  import { CATEGORIES, type Category, locale, locales, setLocale, t, type Locale } from './lib/i18n';

  const languageNames: Record<Locale, string> = { vi: 'Tiếng Việt', en: 'English' };

  function spotFromLink(): { lat: number; lng: number } | null {
    const at = new URLSearchParams(window.location.search).get('at');
    const [lat, lng] = (at ?? '').split(',').map(Number);
    if (lat === undefined || lng === undefined || !Number.isFinite(lat) || !Number.isFinite(lng)) return null;
    if (Math.abs(lat) > 90 || Math.abs(lng) > 180) return null;
    return { lat, lng };
  }

  let spot = $state(spotFromLink());
  let selected = $state(new Set<Category>(CATEGORIES));
  const categories = $derived(categoriesParam(selected, CATEGORIES));

  /** All shown: a chip shows only its category. Else it toggles (never down to none). */
  function toggle(c: Category) {
    const next = new Set(selected);
    if (next.size === CATEGORIES.length) {
      next.clear();
      next.add(c);
    } else if (next.has(c)) {
      if (next.size === 1) return;
      next.delete(c);
    } else {
      next.add(c);
    }
    selected = next;
  }

  function showSpot(lat: number, lng: number) {
    spot = { lat, lng };
    const url = new URL(window.location.href);
    url.searchParams.set('at', `${lat.toFixed(5)},${lng.toFixed(5)}`);
    history.replaceState(null, '', url);
  }

  function closeSpot() {
    spot = null;
    const url = new URL(window.location.href);
    url.searchParams.delete('at');
    history.replaceState(null, '', url);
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

  <nav class="filters" aria-label={$t('filters.label')}>
    <button type="button" class="chip" aria-pressed={selected.size === CATEGORIES.length}
      onclick={() => (selected = new Set(CATEGORIES))}>{$t('filters.all')}</button>
    {#each CATEGORIES as c (c)}
      <button type="button" class="chip {c}" aria-pressed={selected.size < CATEGORIES.length && selected.has(c)}
        onclick={() => toggle(c)}>{$t(`category.${c}`)}</button>
    {/each}
  </nav>

  <main class="body">
    <div class="map-area">
      <MapView {categories} {spot} onSpot={showSpot} />
    </div>
    <aside class="panel" aria-labelledby="panel-title">
      {#if spot}
        <div class="panel-head">
          <h2 id="panel-title">{$t('panel.spot')}</h2>
          <button type="button" onclick={closeSpot}>{$t('panel.close')}</button>
        </div>
        {#key `${spot.lat},${spot.lng}`}
          <SpotPanel lat={spot.lat} lng={spot.lng} {categories} />
        {/key}
      {:else}
        <div class="panel-head">
          <h2 id="panel-title">{$t('panel.feed')}</h2>
        </div>
        <p class="hint">{$t('map.tapHint')}</p>
        <FeedPanel {categories} />
      {/if}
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
  .body { flex: 1; display: grid; grid-template-columns: 1fr 24rem; min-height: 0; }
  .map-area { min-height: 0; }
  .panel { overflow-y: auto; padding: 0 1rem 1rem; border-left: 1px solid #e5e7eb; }
  .panel-head { display: flex; justify-content: space-between; align-items: center; position: sticky; top: 0; background: white; padding: 0.6rem 0; z-index: 1; }
  .panel-head h2 { margin: 0; font-size: 1.05rem; }
  .hint { color: #6b7280; font-size: 0.85rem; margin: 0; }
  @media (max-width: 760px) {
    .body { grid-template-columns: 1fr; grid-template-rows: 55vh auto; }
    .panel { border-left: none; border-top: 1px solid #e5e7eb; }
  }
</style>
