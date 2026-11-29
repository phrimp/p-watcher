// i18n (docs/specs/web.md, "Languages"): every language has every message with the same
// placeholders, messages fill in their parameters and plurals, the language is picked as
// specified, and times read as people in Ho Chi Minh City read them.
import { describe, expect, it } from 'vitest';
import { GROUPS } from '../groups';
import { STATES, formatRelative, formatTime, locales, messages, pickLocale, translate } from './index';
import { pluralFor } from './index';
import type { Message } from './vi';

const placeholders = (text: string) => [...text.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();

describe('messages', () => {
  it('every language has every message, with the same placeholders and plural forms', () => {
    const reference = messages.vi;
    for (const locale of locales) {
      const other = messages[locale];
      expect(Object.keys(other).sort(), locale).toEqual(Object.keys(reference).sort());
      for (const [key, value] of Object.entries(reference)) {
        const theirs = other[key as keyof typeof reference];
        expect(typeof theirs, `${locale} ${key}`).toBe(typeof value);
        const variants = (v: Message) => (typeof v === 'string' ? [v] : [v.other, v.one ?? v.other]);
        for (const [mine, translated] of variants(value).map((v, i) => [v, variants(theirs)[i]!] as const)) {
          expect(placeholders(translated), `${locale} ${key}`).toEqual(placeholders(mine));
        }
      }
    }
  });

  it('labels every state the read model has, and every group', () => {
    for (const locale of locales) {
      for (const g of GROUPS) expect(translate(locale, `group.${g}`), `${locale} ${g}`).not.toContain('group.');
      for (const s of STATES) expect(translate(locale, `state.${s}`), `${locale} ${s}`).not.toContain('state.');
    }
  });

  it('fills in parameters and plurals', () => {
    expect(translate('en', 'feed.more', { count: 1 })).toBe('1 more story');
    expect(translate('en', 'feed.more', { count: 12 })).toBe('12 more stories');
    expect(translate('vi', 'feed.more', { count: 12 })).toBe('Thêm 12 tin');
    expect(translate('en', 'story.updated', { when: '5 min ago' })).toBe('Updated 5 min ago');
    // A language with more plural forms (Russian here, through the same rules): each form.
    expect(pluralFor('ru-RU', { one: '{count} файл', few: '{count} файла', many: '{count} файлов', other: '{count} файла' }, [1, 3, 5]))
      .toEqual(['1 файл', '3 файла', '5 файлов']);
    // A parameter left out stays visible, never silently empty.
    expect(translate('en', 'story.updated')).toBe('Updated {when}');
  });
});

describe('picking the language', () => {
  it('takes the link first, then the saved choice, then the browser, then Vietnamese', () => {
    expect(pickLocale('en', 'vi', ['vi-VN'])).toBe('en');
    expect(pickLocale(null, 'en', ['vi-VN'])).toBe('en');
    expect(pickLocale(null, null, ['en-US', 'vi'])).toBe('en');
    expect(pickLocale(null, null, ['fr-FR', 'vi-VN'])).toBe('vi');
    expect(pickLocale(null, null, ['fr-FR'])).toBe('vi');
    // Unknown values are ignored, never trusted.
    expect(pickLocale('xx', 'zz', ['de'])).toBe('vi');
  });
});

describe('times', () => {
  const now = new Date('2026-11-13T02:24:48Z');
  it('reads relative times in each language', () => {
    const fiveMinutesAgo = new Date(now.getTime() - 5 * 60_000);
    expect(formatRelative(fiveMinutesAgo, now, 'en')).toBe('5 minutes ago');
    expect(formatRelative(fiveMinutesAgo, now, 'vi')).toBe('5 phút trước');
    expect(formatRelative(new Date(now.getTime() - 3 * 3_600_000), now, 'en')).toBe('3 hours ago');
    expect(formatRelative(new Date(now.getTime() - 2 * 86_400_000), now, 'vi')).toBe('2 ngày trước');
  });

  it('shows clock times in Ho Chi Minh City (UTC+7), whatever the browser zone', () => {
    // 02:24 UTC is 09:24 in the city.
    expect(formatTime(now, 'en')).toContain('09:24');
    expect(formatTime(now, 'vi')).toContain('09:24');
  });
});
