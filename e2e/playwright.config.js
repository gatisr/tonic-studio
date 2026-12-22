// Browser e2e tests for the Studio UI, against the mock backend (no model needed).
// Run:  cd e2e && npm install && npx playwright install chromium && npm test
// Two servers start by themselves (cargo run --example mock_server): three engines (--both) on 17890, one Supertonic mock (--styles) on 17891, a fresh one (--both --fresh) on 17892, one for file removal on 17893.
const { defineConfig } = require('@playwright/test');

const server = (kind, port) => ({
  command: `cargo run --example mock_server -- --${kind} --port ${port}`, // kind may carry extra flags: 'both --fresh'
  cwd: '..',
  url: `http://127.0.0.1:${port}/api/engines`,
  reuseExistingServer: false,
  timeout: 240_000,
});

module.exports = defineConfig({
  testDir: '.',
  testMatch: '*.spec.js',
  workers: 1, // each server's state (voices, settings) is shared by its tests, which run in order
  reporter: 'list',
  outputDir: 'test-results',
  webServer: [server('both', 17890), server('styles', 17891), server('both --fresh', 17892), server('both', 17893)],
  projects: [
    { name: 'both', testMatch: 'both-*.spec.js', use: { baseURL: 'http://127.0.0.1:17890' } },
    { name: 'fresh', testMatch: 'fresh-*.spec.js', use: { baseURL: 'http://127.0.0.1:17892' } }, // engines start off, nothing downloaded
    { name: 'remove', testMatch: 'remove-*.spec.js', use: { baseURL: 'http://127.0.0.1:17893' } }, // its own server: removing files cannot be undone
    { name: 'static', testMatch: 'static-*.spec.js' },
    { name: 'styles', testMatch: 'styles*.spec.js', use: { baseURL: 'http://127.0.0.1:17891' } },
  ],
  use: {
    browserName: 'chromium',
    permissions: ['microphone'],
    launchOptions: { args: ['--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream'] },
  },
});
