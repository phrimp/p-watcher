// Slice 4.1 (implementation plan, stage 4): the website on the Go server, on the real
// read-model snapshot (corpus/snapshots/read-20261113, loaded as at capture). Expected
// stories were read by hand from the snapshot (see the server's near_test.go): near the
// Bến Thành metro station, newest first, Thủ Thiêm's roads (248), the metro exits (223),
// Xuân Hòa's land (182). Map tiles are answered blank: no test reaches the internet.
import { expect, test, type Page } from '@playwright/test';

const STATION = { lat: 10.77034, lng: 106.69679 };
const BLANK_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);

test.beforeEach(async ({ page }) => {
  await page.route('https://tile.openstreetmap.org/**', (route) =>
    route.fulfill({ status: 200, contentType: 'image/png', body: BLANK_PNG }),
  );
});

const storyIds = (page: Page) => page.locator('aside article.story').evaluateAll((els) => els.map((e) => e.getAttribute('data-story-id')));

/** The map's data for the view is in (tiles aside: they are blank here). */
async function mapReady(page: Page) {
  await expect(page.locator('.map[data-status="ok"]')).toBeVisible();
}

test('a link to a spot near the Bến Thành metro station lists its stories, newest first', async ({ page }) => {
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await expect(page.getByRole('heading', { name: 'Quanh đây' })).toBeVisible();
  await expect(page.locator('aside article.story')).toHaveCount(3);
  expect(await storyIds(page)).toEqual(['248', '223', '182']);
  const panel = page.locator('aside');
  await expect(panel).toContainText('Bốn tuyến đường huyết mạch ở Thủ Thiêm');
  await expect(panel).toContainText('Các lối ra ga Bến Thành');
  await expect(panel).toContainText('ngay đây'); // the metro exits: at the station itself
});

test('tapping the map beside the station asks what is near that spot', async ({ page }) => {
  await page.goto('/');
  await mapReady(page);
  // A tap 40 px west of the station at zoom 16 (about 95 m): the same three stories reach it.
  const point = await page.evaluate(({ lat, lng }) => {
    const map = (window as unknown as { observeMap: { jumpTo(o: object): void; project(l: [number, number]): { x: number; y: number } } }).observeMap;
    map.jumpTo({ center: [lng, lat], zoom: 16 });
    return map.project([lng, lat]);
  }, STATION);
  // The station's own pin, once the new view's data is in.
  await expect(page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true })).toBeVisible();
  await mapReady(page);
  const box = (await page.locator('.maplibregl-canvas').boundingBox())!;
  await page.mouse.click(box.x + point.x - 40, box.y + point.y);
  await expect(page.getByRole('heading', { name: 'Quanh đây' })).toBeVisible();
  await expect(page.locator('aside article.story')).toHaveCount(3);
  expect(await storyIds(page)).toEqual(['248', '223', '182']);
  expect(page.url()).toContain('at=');
});

test("the station's pin opens its story with its sources", async ({ page }) => {
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  const pin = page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true });
  await expect(pin).toBeVisible();
  await pin.click();
  const popup = page.locator('.maplibregl-popup');
  await expect(popup).toContainText('Các lối ra ga Bến Thành');
  const link = popup.locator('ul.links a').first();
  await expect(link).toHaveAttribute('href', /^https:\/\//);
  await expect(link).toHaveAttribute('target', '_blank');
  await expect(link).toHaveAttribute('rel', /noopener/);
});

test('the city view shows clusters, and the feed lists the citywide stories', async ({ page }) => {
  await page.goto('/');
  await mapReady(page);
  const clusters = page.locator('button.cluster');
  await expect(clusters.first()).toBeVisible();
  const counts = await clusters.allTextContents();
  const total = counts.reduce((sum, c) => sum + Number(c), 0);
  expect(total).toBeGreaterThan(0);
  expect(total).toBeLessThanOrEqual(31); // the snapshot's live places
  // The feed: 44 citywide stories, one page, newest first (250: the 13-11 morning bulletin).
  await expect(page.getByRole('heading', { name: 'Toàn thành phố' })).toBeVisible();
  await expect(page.locator('aside article.story')).toHaveCount(44);
  expect((await storyIds(page))[0]).toBe('250');
  // Notices only: 6.
  await page.getByRole('button', { name: 'Thông báo' }).click();
  await expect(page.locator('aside article.story')).toHaveCount(6);
  for (const label of await page.locator('aside article.story .category').allTextContents()) expect(label).toBe('Thông báo');
});

test('the interface switches to English and stays so; stories stay in Vietnamese', async ({ page }) => {
  await page.goto('/');
  await page.getByLabel('Ngôn ngữ').selectOption('en');
  await expect(page.getByRole('heading', { name: 'Citywide' })).toBeVisible();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(page.getByRole('button', { name: 'Notice', exact: true })).toBeVisible();
  await expect(page.locator('aside')).toContainText('Bản tin tổng hợp sáng 13-11');
  await page.reload();
  await expect(page.getByRole('heading', { name: 'Citywide' })).toBeVisible();
  // A link's language wins over the saved one.
  await page.goto('/?lang=vi');
  await expect(page.getByRole('heading', { name: 'Toàn thành phố' })).toBeVisible();
});

test('text from the server is shown as text, never run as markup', async ({ page }) => {
  // The one answer here not from the snapshot: a summary that is markup, to prove it stays text.
  const markup = '<img src=x onerror="window.__pwned=1"><b>đậm</b>';
  await page.route('**/v1/feed**', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({
        next_cursor: null,
        stories: [{
          story_id: 1, category: 'notice', state: 'emerging', summary: markup, first_seen: new Date().toISOString(),
          last_updated: new Date().toISOString(), expires_at: new Date(Date.now() + 3_600_000).toISOString(),
          sources: 1, official: false, spread: 0, places: [], segment: null,
          links: [{ title: '<script>window.__pwned=2</script>', url: 'javascript:window.__pwned=3', label: null, time: new Date().toISOString() }],
        }],
      }),
    }),
  );
  await page.goto('/');
  const story = page.locator('aside article.story');
  await expect(story.locator('.summary')).toHaveText(markup);
  await expect(story.locator('img, b, script')).toHaveCount(0);
  await expect(story.locator('a')).toHaveCount(0); // not a web address: no link
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
});

test("a segment's popup gives its story with sources; areas are drawn as circles", async ({ page }) => {
  // Halfway along the river bank (story 123, Bến Bạch Đằng → Bến Nhà Rồng): no pin there,
  // only the line; Thủ Thiêm's and Xuân Hòa's areas reach this view.
  const middle = { lat: 10.77119, lng: 106.706745 };
  await page.goto(`/?at=${middle.lat},${middle.lng}`);
  await mapReady(page);
  // The circles drawn for the view's areas (the source's data, as the map was given it).
  const areas = await page.evaluate(() => {
    const map = (window as unknown as { observeMap: { getSource(id: string): { serialize(): { data: { features: unknown[] } } } } }).observeMap;
    return map.getSource('areas').serialize().data.features.length;
  });
  expect(areas).toBeGreaterThan(0);
  const point = await page.evaluate(({ lat, lng }) => {
    const map = (window as unknown as { observeMap: { project(l: [number, number]): { x: number; y: number } } }).observeMap;
    return map.project([lng, lat]);
  }, middle);
  // The line drawn (data is rendered a frame or more after it arrives).
  await expect
    .poll(() => page.evaluate(() =>
      (window as unknown as { observeMap: { queryRenderedFeatures(o: object): unknown[] } }).observeMap
        .queryRenderedFeatures({ layers: ['segments'] }).length))
    .toBeGreaterThan(0);
  // 15 px down the line (it runs north–south here): the link's spot marker sits on the middle.
  const box = (await page.locator('.maplibregl-canvas').boundingBox())!;
  await page.mouse.click(box.x + point.x, box.y + point.y + 15);
  const popup = page.locator('.maplibregl-popup');
  await expect(popup.locator('article.story')).toHaveAttribute('data-story-id', '123');
  await expect(popup.locator('ul.links a').first()).toHaveAttribute('href', /^https:\/\//);
});

test("the map's credit and pins follow the language", async ({ page }) => {
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await mapReady(page);
  await expect(page.locator('.maplibregl-ctrl-attrib')).toContainText('Những người đóng góp OpenStreetMap');
  await page.getByLabel('Ngôn ngữ').selectOption('en');
  await expect(page.locator('.maplibregl-ctrl-attrib')).toContainText('OpenStreetMap contributors');
  await expect(page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true })).toHaveAttribute('title', /1 story/);
});

test("a pin's popup shows a place's text as text too", async ({ page }) => {
  // Substituted answers (not the snapshot): a place whose name and story are markup.
  const markup = '<img src=x onerror="window.__pwned=1">';
  const now = new Date().toISOString();
  const story = { story_id: 7, category: 'traffic', state: 'emerging', summary: markup, last_updated: now,
    expires_at: new Date(Date.now() + 3_600_000).toISOString() };
  await page.route('**/v1/map**', (route) =>
    route.fulfill({ contentType: 'application/json', body: JSON.stringify({
      type: 'FeatureCollection', mode: 'places', truncated: false, query_bbox: [0, 0, 0, 0],
      features: [{ type: 'Feature', geometry: { type: 'Point', coordinates: [STATION.lng, STATION.lat] },
        properties: { type: 'place', place_id: 'p', kind: 'point', radius_m: null, name: markup, address: markup,
          story_count: 1, stories: [story] } }],
    }) }),
  );
  await page.route('**/v1/places/**', (route) => route.fulfill({ status: 404, contentType: 'application/json',
    body: JSON.stringify({ error: { code: 'not_found', message: 'no' } }) }));
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await page.getByRole('button', { name: markup, exact: true }).click();
  const popup = page.locator('.maplibregl-popup');
  await expect(popup.locator('h2')).toHaveText(markup);
  await expect(popup.locator('.summary')).toHaveText(markup);
  await expect(popup.locator('img')).toHaveCount(0);
  expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
});

test('the page loads with no errors (the CSP lets the map and its worker run)', async ({ page }) => {
  const errors: string[] = [];
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text());
  });
  page.on('pageerror', (e) => errors.push(e.message));
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await mapReady(page);
  // GL data drawn: only possible once MapLibre's worker runs.
  await expect
    .poll(() => page.evaluate(() =>
      (window as unknown as { observeMap: { queryRenderedFeatures(o: object): unknown[] } }).observeMap
        .queryRenderedFeatures({ layers: ['areas'] }).length))
    .toBeGreaterThan(0);
  expect(errors).toEqual([]);
});
