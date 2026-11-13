<!-- A place's popup: its name, then its stories, first as the map gave them, then in full
     (with sources) once the place detail answers. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type PlaceProperties, type Story } from './api';
  import StoryCard from './StoryCard.svelte';
  import { t } from './i18n';

  let { place }: { place: PlaceProperties } = $props();
  let full = $state<Story[] | null>(null);

  onMount(() => {
    const controller = new AbortController();
    api
      .place(place.place_id, controller.signal)
      .then((answer) => (full = answer.stories))
      .catch((err: unknown) => {
        // The short list stays: the popup is still useful without the sources.
        if (!controller.signal.aborted) console.error('place detail', err);
      });
    return () => controller.abort();
  });
</script>

<section class="place" aria-label={place.name}>
  <h2>{place.name}</h2>
  {#if place.address}<p class="address">{place.address}</p>{/if}
  <p class="count">{$t('place.stories', { count: place.story_count })}</p>
  {#each full ?? place.stories as story (story.story_id)}
    <StoryCard {story} />
  {/each}
</section>

<style>
  h2 { font-size: 1rem; margin: 0 0 0.2rem; }
  .address, .count { margin: 0; font-size: 0.8rem; color: #6b7280; }
</style>
