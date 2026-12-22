// The never-loaded Settings retry waits between rounds and, like the other pollers, not while the tab is hidden.
const RETRY_MS = 3000;
export async function pause() {
  await new Promise((r) => setTimeout(r, RETRY_MS));
  while (document.hidden) await new Promise((r) => document.addEventListener('visibilitychange', r, { once: true }));
}
