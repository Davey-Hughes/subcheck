import { defineConfig, devices } from "@playwright/test";

// The site as `trunk build` left it in dist/, on a server of plain files.
const port = Number(process.env.PORT ?? 4173);

export default defineConfig({
  testDir: "./tests",
  // CI's machine stalls for seconds at a time under its other jobs. Waiting longer costs a run that
  // passes nothing, and a retry would hide a page that hangs now and then.
  timeout: (process.env.CI ? 180 : 60) * 1000,
  expect: { timeout: process.env.CI ? 45_000 : 10_000 },
  // So that a page that is broken throughout is told of before the job's time is up.
  maxFailures: process.env.CI ? 10 : 0,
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
