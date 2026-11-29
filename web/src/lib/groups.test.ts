import { get } from 'svelte/store';
import { describe, expect, it, vi } from 'vitest';
import { ApiError, api } from './api';
import { categoryList, filterParams, labelIn, loadCategories, savedGroups } from './groups';

const list = [
  { id: 'news/traffic', group: 'news', label_vi: 'Giao thông', label_en: 'Traffic', colour: '#dc2626', shown_by_default: true },
  { id: 'news/notice', group: 'news', label_vi: 'Thông báo', label_en: 'Notice', colour: '#7c3aed', shown_by_default: true },
  { id: 'classified/rental', group: 'classified', label_vi: 'Cho thuê', label_en: 'For rent', colour: '#0891b2', shown_by_default: false },
  { id: 'classified/job', group: 'classified', label_vi: 'Việc làm', label_en: 'Jobs', colour: '#0d9488', shown_by_default: false },
] as const;

describe('groups and categories (docs/specs/categories.md, "Website")', () => {
  it('asks for the groups that are on while every chip is shown', () => {
    expect(filterParams(new Set(['news']), list, null)).toEqual({ groups: 'news' });
    expect(filterParams(new Set(['classified', 'news']), list, null)).toEqual({ groups: 'news,classified' });
    expect(filterParams(new Set(['news']), list, new Set(['news/traffic', 'news/notice']))).toEqual({ groups: 'news' });
  });

  it('asks for the chosen categories once chips narrow it (a category implies its group)', () => {
    expect(filterParams(new Set(['news', 'classified']), list, new Set(['classified/rental']))).toEqual({
      categories: 'classified/rental',
    });
    // A chip of a group switched off since isn't asked for.
    expect(filterParams(new Set(['news']), list, new Set(['news/notice', 'classified/rental']))).toEqual({
      categories: 'news/notice',
    });
  });

  it('keeps the saved groups, and starts with news', () => {
    expect(savedGroups(null)).toEqual(['news']);
    expect(savedGroups('["classified","news"]')).toEqual(['news', 'classified']);
    expect(savedGroups('["flagged","gossip"]')).toEqual(['news']);
    expect(savedGroups('[]')).toEqual(['news']);
    expect(savedGroups('not json')).toEqual(['news']);
    expect(savedGroups('{"news":true}')).toEqual(['news']);
  });

  it("labels a category in the language, else by its id", () => {
    expect(labelIn(list, 'classified/rental', 'vi')).toBe('Cho thuê');
    expect(labelIn(list, 'classified/rental', 'en')).toBe('For rent');
    expect(labelIn(list, 'classified/room_share', 'vi')).toBe('classified/room_share');
  });

  it('tries the list again, waiting longer each time, until it loads', async () => {
    const answer = { categories: [...list] };
    const calls = vi.spyOn(api, 'categories')
      .mockRejectedValueOnce(new ApiError(503, 'unavailable', 'down'))
      .mockRejectedValueOnce(new ApiError(503, 'unavailable', 'down'))
      .mockResolvedValueOnce(answer);
    const quiet = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const waits: number[] = [];
    await loadCategories(async (ms) => void waits.push(ms));
    expect(calls).toHaveBeenCalledTimes(3);
    expect(waits).toEqual([1_000, 2_000]);
    expect(get(categoryList)).toEqual(answer.categories);
    calls.mockRestore();
    quiet.mockRestore();
  });
});
