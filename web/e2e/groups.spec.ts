// Slice K.8 (implementation plan, "Categories"): group toggles, category chips from the
// server, and listings and events in popups and the feed. On the real snapshot with the
// groups fixture on top (corpus/snapshots/read-20261113-groups), standing in for the
// backfill's snapshot (K.5) until it is captured: 9001 classified/rental at Chợ Bà Chiểu,
// 9002 classified/job city-wide, 9003 whats_on/event at Bảo tàng Mỹ thuật, 9004
// classified/for_sale at Ga Metro Bến Thành (with news story 223). Map tiles are blank.
import { expect, test, type Locator, type Page } from '@playwright/test';

const BA_CHIEU = { lat: 10.8016, lng: 106.7008 };
const STATION = { lat: 10.77034, lng: 106.69679 };
const BLANK_PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=',
  'base64',
);
/** A Vietnamese phone number as posts write it (0 or +84, then 8–10 more digits, maybe
 * spaced): none may ever be shown. */
const PHONE = /(?:\+?84|\b0)(?:[ .-]?\d){8,10}\b/;

test.beforeEach(async ({ page }) => {
  await page.route('https://tile.openstreetmap.org/**', (route) =>
    route.fulfill({ status: 200, contentType: 'image/png', body: BLANK_PNG }),
  );
});

/** The groups saved before the page loads, as a returning visitor's. */
async function withGroups(page: Page, groups: string[]) {
  await page.addInitScript((saved) => localStorage.setItem('observe.groups', saved), JSON.stringify(groups));
}

const toggle = (page: Page, name: string) =>
  page.getByRole('group', { name: 'Hiển thị' }).getByRole('button', { name, exact: true });
const chip = (page: Page, name: string) =>
  page.getByRole('navigation', { name: 'Loại tin' }).getByRole('button', { name, exact: true });
const feedIds = (page: Page) =>
  page.locator('aside article.story').evaluateAll((els) => els.map((e) => e.getAttribute('data-story-id')));

async function mapReady(page: Page) {
  await expect(page.locator('.map[data-status="ok"]')).toBeVisible();
}

test('the phone pattern finds the numbers posts write, and not prices or dates', () => {
  for (const phone of ['0909 123 456', '0909123456', '+84 909 123 456', '84909123456', '028 3829 1234']) {
    expect(phone).toMatch(PHONE);
  }
  for (const text of ['25.000 đồng/giờ', 'giá 4 triệu đồng/tháng', 'đến hết ngày 16/11', 'đời 2022', '[số điện thoại]']) {
    expect(text).not.toMatch(PHONE);
  }
});

async function expectNoPhone(where: Locator) {
  const text = await where.innerText();
  expect(text, 'a phone number shown').not.toMatch(PHONE);
}

test('listings are hidden at first, shown with their toggle, and the toggle is kept', async ({ page }) => {
  await page.goto(`/?at=${BA_CHIEU.lat},${BA_CHIEU.lng}`);
  await mapReady(page);
  await expect(toggle(page, 'Tin tức')).toHaveAttribute('aria-pressed', 'true');
  await expect(toggle(page, 'Sự kiện, hoạt động')).toHaveAttribute('aria-pressed', 'false');
  await expect(toggle(page, 'Rao vặt')).toHaveAttribute('aria-pressed', 'false');
  await expect(page.getByRole('button', { name: 'Chợ Bà Chiểu', exact: true })).toHaveCount(0);
  await expect(page.locator('aside article.story')).toHaveCount(44);
  expect(await feedIds(page)).not.toContain('9002');

  await toggle(page, 'Rao vặt').click();
  await expect(page.getByRole('button', { name: 'Chợ Bà Chiểu', exact: true })).toBeVisible();
  await expect(page.locator('aside article.story')).toHaveCount(45);
  await expect(page.locator('aside article.story[data-story-id="9002"]')).toHaveAttribute('data-group', 'classified');

  await page.reload();
  await expect(toggle(page, 'Rao vặt')).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('button', { name: 'Chợ Bà Chiểu', exact: true })).toBeVisible();
});

test("a listing's popup and feed row give its summary, time and source link, and no phone number", async ({ page }) => {
  await withGroups(page, ['news', 'classified']);
  await page.goto(`/?at=${BA_CHIEU.lat},${BA_CHIEU.lng}`);
  await page.getByRole('button', { name: 'Chợ Bà Chiểu', exact: true }).click();
  const popup = page.locator('.maplibregl-popup');
  const rental = popup.locator('article.story[data-story-id="9001"]');
  await expect(rental).toContainText('Cho thuê phòng trọ 20 m²');
  await expect(rental.locator('.category')).toHaveText('Cho thuê');
  await expect(rental.locator('footer time')).toBeVisible();
  await expect(rental.locator('.state')).toHaveCount(0);
  // The number the post gave, masked by the publisher: shown as the placeholder, never a number.
  await expect(rental.locator('.summary')).toContainText('[số điện thoại]');
  const link = rental.locator('ul.links a');
  await expect(link).toHaveAttribute('href', 'https://www.threads.com/@k7.fixture/post/K7Rental0001');
  await expect(link).toHaveText('www.threads.com'); // a listing's link: its site alone
  await expect(link).toHaveAttribute('target', '_blank');
  await expect(link).toHaveAttribute('rel', /noopener/);
  await expectNoPhone(popup);

  const job = page.locator('aside article.story[data-story-id="9002"]');
  await expect(job.locator('.category')).toHaveText('Việc làm');
  await expect(job.locator('ul.links a')).toHaveAttribute('href', 'https://www.threads.com/@k7.fixture/post/K7Job0002');
  await expectNoPhone(page.locator('aside'));
});

test('no popup shows a phone number, with every group on', async ({ page }) => {
  await withGroups(page, ['news', 'whats_on', 'classified']);
  for (const spot of [STATION, BA_CHIEU]) {
    await page.goto(`/?at=${spot.lat},${spot.lng}`);
    await mapReady(page);
    // The pins in view (an area's pin can sit outside it, its radius reaching in).
    const canvas = (await page.locator('.maplibregl-canvas').boundingBox())!;
    const pins = page.locator('button.pin');
    let opened = 0;
    for (let i = 0; i < (await pins.count()); i++) {
      const box = await pins.nth(i).boundingBox();
      if (!box || box.x < canvas.x || box.y < canvas.y || box.x + box.width > canvas.x + canvas.width ||
        box.y + box.height > canvas.y + canvas.height) continue;
      await page.locator('.maplibregl-popup-close-button').click({ timeout: 1000 }).catch(() => undefined);
      await pins.nth(i).click();
      const popup = page.locator('.maplibregl-popup');
      // In full, from the place detail: the sources' links are there.
      await expect(popup.locator('ul.links a').first()).toBeVisible();
      await expectNoPhone(popup);
      opened++;
    }
    expect(opened).toBeGreaterThan(0);
  }
  await expectNoPhone(page.locator('aside'));
});

test('chips come from the server for the groups that are on, and narrow what is shown', async ({ page }) => {
  await withGroups(page, ['news', 'classified']);
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await mapReady(page);
  // News' 8 and classifieds' 5, after "all"; no what's-on chip.
  await expect(page.locator('nav.filters button[data-category]')).toHaveCount(13);
  await expect(page.locator('nav.filters button[data-category^="whats_on/"]')).toHaveCount(0);
  // The station: its news story and the motorbike for sale.
  await expect(page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true })).toHaveAttribute('title', /2 tin/);

  await chip(page, 'Việc làm').click();
  await expect(page.locator('aside article.story')).toHaveCount(1);
  expect(await feedIds(page)).toEqual(['9002']);
  await expect(page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true })).toHaveCount(0);

  // Notices and things for sale, across two groups: the station's popup asks its detail for
  // news and classifieds, and keeps those two categories only: the motorbike, not the
  // metro exits (223, infrastructure).
  await page.getByRole('navigation', { name: 'Loại tin' }).getByRole('button', { name: 'Tất cả', exact: true }).click();
  await chip(page, 'Thông báo').click();
  await chip(page, 'Mua bán').click();
  const station = page.getByRole('button', { name: 'Ga Metro Bến Thành', exact: true });
  await expect(station).toHaveAttribute('title', /1 tin/);
  const details = page.waitForResponse((r) => r.url().includes('/v1/places/') && r.url().includes('groups=news%2Cclassified'));
  await station.click();
  await details;
  const popup = page.locator('.maplibregl-popup');
  await expect(popup.locator('article.story[data-story-id="9004"] ul.links a')).toBeVisible(); // in full, from the detail
  await expect(popup.locator('article.story[data-story-id="9004"]')).toContainText('Bán xe máy');
  await expect(popup.locator('article.story[data-story-id="223"]')).toHaveCount(0);

  // The labels follow the language: the server's English ones.
  await page.getByLabel('Ngôn ngữ').selectOption('en');
  await expect(page.getByRole('navigation', { name: 'Categories' }).getByRole('button', { name: 'Jobs', exact: true }))
    .toBeVisible();
  await expect(page.getByRole('group', { name: 'Show' }).getByRole('button', { name: 'Classifieds', exact: true }))
    .toHaveAttribute('aria-pressed', 'true');
});

test("what's on shows the museum's exhibition", async ({ page }) => {
  await page.goto(`/?at=${STATION.lat},${STATION.lng}`);
  await mapReady(page);
  const museum = page.getByRole('button', { name: 'Bảo tàng Mỹ thuật TP.HCM', exact: true });
  await expect(museum).toHaveCount(0);
  await toggle(page, 'Sự kiện, hoạt động').click();
  await expect(museum).toBeVisible();
  await museum.click();
  const event = page.locator('.maplibregl-popup article.story[data-story-id="9003"]');
  await expect(event).toContainText('Triển lãm tranh sơn mài');
  await expect(event.locator('.category')).toHaveText('Sự kiện');
  // News off, what's on left: never down to no group.
  await toggle(page, 'Tin tức').click();
  await expect(toggle(page, 'Tin tức')).toHaveAttribute('aria-pressed', 'false');
  await toggle(page, 'Sự kiện, hoạt động').click();
  await expect(toggle(page, 'Sự kiện, hoạt động')).toHaveAttribute('aria-pressed', 'true');
});
