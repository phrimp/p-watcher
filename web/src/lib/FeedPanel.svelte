<!-- The city feed (docs/specs/web.md, "Panel"): citywide stories of the groups and
     categories asked for, newest first, a page at a time. -->
<script lang="ts">
  import { api, type Filter, type Story } from './api';
  import StoryCard from './StoryCard.svelte';
  import { t } from './i18n';

  let { filter }: { filter: Filter } = $props();
  let stories = $state<Story[]>([]);
  let cursor = $state<string | null>(null);
  let status = $state<'loading' | 'ok' | 'unavailable'>('loading');
  // The filters' own requests: a page asked under other filters is dropped.
  let current: AbortController | undefined;

  async function page(after: string | null, signal: AbortSignal) {
    status = 'loading';
    try {
      const answer = await api.feed(filter, after ?? undefined, signal);
      if (signal.aborted) return;
      if (after) {
        // A story updated meanwhile can come again on a later page: kept once.
        const seen = new Set(stories.map((s) => s.story_id));
        stories = [...stories, ...answer.stories.filter((s) => !seen.has(s.story_id))];
      } else {
        stories = answer.stories;
      }
      cursor = answer.next_cursor;
      status = 'ok';
    } catch (err) {
      if (signal.aborted) return;
      console.error('feed', err);
      status = 'unavailable';
    }
  }

  // The first page again whenever the filters change.
  $effect(() => {
    void filter;
    const controller = new AbortController();
    current = controller;
    void page(null, controller.signal);
    return () => controller.abort();
  });
</script>

<div class="feed">
  {#each stories as story (story.story_id)}
    <StoryCard {story} />
  {:else}
    {#if status === 'ok'}<p class="empty">{$t('feed.empty')}</p>{/if}
  {/each}
  {#if status === 'loading'}<p class="note">{$t('map.loading')}</p>{/if}
  {#if status === 'unavailable'}<p class="note error">{$t('map.unavailable')}</p>{/if}
  {#if cursor && status === 'ok'}
    <button type="button" class="more" onclick={() => current && void page(cursor, current.signal)}>{$t('feed.loadMore')}</button>
  {/if}
</div>

<style>
  .empty, .note { color: #6b7280; font-size: 0.9rem; }
  .error { color: #b91c1c; }
  .more { margin: 0.75rem 0; padding: 0.4rem 0.8rem; }
</style>
