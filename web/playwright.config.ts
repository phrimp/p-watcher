import { defineConfig, devices } from '@playwright/test';

// Browser tests (docs/specs/web.md, "Testing"): against the end-to-end stack's nginx (the
// built site, /v1 forwarded to the Go server on the read-model snapshot).
export default defineConfig({
  testDir: 'e2e',
  timeout: 30_000,
  expect: { timeout: 10_000 },
  retries: 0,
  reporter: [['list']],
  use: {
    baseURL: process.env.OBSERVE_WEB_URL ?? 'http://e2e-web:8080',
    viewport: { width: 1280, height: 800 },
    locale: 'vi-VN',
    timezoneId: 'Asia/Ho_Chi_Minh',
    trace: 'off',
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'], launchOptions: { args: ['--use-angle=swiftshader', '--enable-unsafe-swiftshader'] } },
    },
  ],
});
