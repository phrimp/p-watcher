import { readable } from 'svelte/store';

/** The time, refreshed every minute: relative times ("5 phút trước") stay true. */
export const now = readable(new Date(), (set) => {
  const timer = setInterval(() => set(new Date()), 60_000);
  return () => clearInterval(timer);
});
