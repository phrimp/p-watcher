<!-- "Tap a spot" (docs/specs/web.md, "Panel"): the stories near the tapped spot, newest
     first, each with how far away it is. -->
<script lang="ts">
  import { api, type Story } from './api';
  import StoryCard from './StoryCard.svelte';
  import { t } from './i18n';

  let { lat, lng, categories }: { lat: number; lng: number; categories: string | undefined } = $props();
  const RADIUS_M = 500;
  let stories = $state<Story[]>([]);
  let status = $state<'loading' | 'ok' | 'unavailable'>('loading');

  $effect(() => {
    const controller = new AbortController();
    status = 'loading';
    api
      .near(lat, lng, RADIUS_M, categories, controller.signal)
      .then((answer) => {
        if (controller.signal.aborted) return;
        stories = answer.stories;
        status = 'ok';
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return;
        console.error('near a spot', err);
        status = 'unavailable';
      });
    return () => controller.abort();
  });
</script>

<div class="spot-results">
  <p class="radius">{$t('spot.radius', { metres: RADIUS_M })}</p>
  {#if status === 'loading'}
    <p class="note">{$t('map.loading')}</p>
  {:else if status === 'unavailable'}
    <p class="note error">{$t('map.unavailable')}</p>
  {:else}
    {#each stories as story (story.story_id)}
      <StoryCard {story} />
    {:else}
      <p class="note">{$t('spot.empty')}</p>
    {/each}
  {/if}
</div>

<style>
  .radius, .note { color: #6b7280; font-size: 0.85rem; margin: 0.3rem 0; }
  .error { color: #b91c1c; }
</style>
