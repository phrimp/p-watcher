<!-- A story as people read it: category, state, summary, when, and where it came from. A
     listing or an event (not news) is its summary, time and source link: no state, no
     sources count, and the link named by its site alone (a title or label could carry a
     contact). Every text from the server goes in as text ({...}); never as markup. -->
<script lang="ts">
  import type { Story, StoryBrief } from './api';
  import { categoryColour, categoryLabel, groupOf } from './groups';
  import { formatRelative, formatTime, locale, t } from './i18n';
  import { now } from './now';

  let { story }: { story: Story | StoryBrief } = $props();
  const full = $derived('links' in story ? (story as Story) : null);
  const updated = $derived(new Date(story.last_updated));
  const group = $derived(groupOf(story));
  const news = $derived(group === 'news');
  // One link per address: the same article can come through two feeds (seen in the soak).
  const links = $derived(full ? full.links.filter((l, i, all) => all.findIndex((o) => o.url === l.url) === i) : []);

  function linkText(link: Story['links'][number], news: boolean): string {
    if (news && link.title) return link.title;
    if (news && link.label) return link.label;
    try {
      return new URL(link.url).hostname;
    } catch {
      // Not a URL the browser reads: news shows it as sent; a listing only says "source".
      return news ? link.url : $t('story.sourceLink');
    }
  }

  function safeHref(url: string): string | undefined {
    try {
      const u = new URL(url);
      return u.protocol === 'https:' || u.protocol === 'http:' ? u.href : undefined;
    } catch {
      return undefined; // no link for something that isn't a web address
    }
  }
</script>

<article class="story" data-story-id={story.story_id} data-group={group}>
  <header>
    <span class="category"><span class="swatch" style:background={$categoryColour(story.category)} aria-hidden="true"
      ></span>{$categoryLabel(story.category)}</span>
    {#if news}<span class="state">{$t(`state.${story.state}`)}</span>{/if}
  </header>
  <p class="summary">{story.summary}</p>
  <footer>
    <time datetime={story.last_updated} title={formatTime(updated, $locale)}>
      {$t('story.updated', { when: formatRelative(updated, $now, $locale) })}
    </time>
    {#if full && news}
      <span>· {$t('story.sources', { count: full.sources })}</span>
      {#if full.official}<span class="official">· {$t('story.official')}</span>{/if}
    {/if}
  </footer>
  {#if links.length > 0}
    <ul class="links">
      {#each links as link (link.url)}
        {@const href = safeHref(link.url)}
        <li>
          {#if href}
            <a {href} target="_blank" rel="noopener noreferrer">{linkText(link, news)}</a>
          {:else}
            {linkText(link, news)}
          {/if}
          <time datetime={link.time}>{formatTime(new Date(link.time), $locale)}</time>
        </li>
      {/each}
    </ul>
  {/if}
</article>

<style>
  .story { padding: 0.75rem 0; border-bottom: 1px solid #e5e7eb; }
  header { display: flex; gap: 0.5rem; align-items: baseline; font-size: 0.8rem; flex-wrap: wrap; }
  .category { font-weight: 600; text-transform: uppercase; letter-spacing: 0.02em; color: #111827; }
  .swatch { display: inline-block; width: 0.6rem; height: 0.6rem; border-radius: 50%; margin-right: 0.3rem; }
  .state { color: #6b7280; }
  .summary { margin: 0.3rem 0; line-height: 1.4; overflow-wrap: anywhere; }
  footer { font-size: 0.8rem; color: #6b7280; display: flex; gap: 0.3rem; flex-wrap: wrap; }
  .official { color: #047857; }
  .links { margin: 0.4rem 0 0; padding-left: 1rem; font-size: 0.85rem; }
  .links li { margin: 0.15rem 0; overflow-wrap: anywhere; }
  .links time { color: #9ca3af; margin-left: 0.3rem; font-size: 0.75rem; }
</style>
