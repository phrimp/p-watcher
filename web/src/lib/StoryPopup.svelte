<!-- A segment's popup: its story at once from the map's answer, then in full (with sources)
     from the story detail. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, type Story, type StoryBrief } from './api';
  import StoryCard from './StoryCard.svelte';

  let { story }: { story: StoryBrief } = $props();
  let full = $state<Story | null>(null);

  onMount(() => {
    const controller = new AbortController();
    api
      .story(story.story_id, controller.signal)
      .then((answer) => (full = answer.story))
      .catch((err: unknown) => {
        // The short story stays: the popup is still useful without the sources.
        if (!controller.signal.aborted) console.error('story detail', err);
      });
    return () => controller.abort();
  });
</script>

<StoryCard story={full ?? story} />
