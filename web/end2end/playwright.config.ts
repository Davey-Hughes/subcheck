import { defineConfig, devices } from "@playwright/test";

// The site as `trunk build` left it in dist/, on a server of plain files.
const port = Number(process.env.PORT ?? 4173);

export default defineConfig({
  testDir: "./tests",
  timeout: 60 * 1000,
  expect: { timeout: 10_000 },
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  workers: process.env.CI ? 2 : 4,
  reporter: "list",
  use: {
    baseURL: `http://localhost:${port}`,
    trace: "retain-on-failure",
  },
  projects: [
    { name: "chromium", use: { ...devices["Desktop Chrome"] } },
    { name: "firefox", use: { ...devices["Desktop Firefox"] } },
  ],
  webServer: {
    command: `node serve.mjs ${port}`,
    port,
    reuseExistingServer: false,
  },
});
