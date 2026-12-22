// The rules page redraws its lists by innerHTML (loads, retries, Save, language switch): the focused control is found again by what it IS.
// A rule row has no identity but its place, so the place is carried only through an explicit remap(kind, oldIndex) -> new index, or null when the row is gone or cannot be told.
const GONE = '#norm-status'; // where the focus goes then (tabindex -1): never into another rule
const where = (a, remap) => {
  if (a.id) return `#${CSS.escape(a.id)}`;
  const li = a.closest('li[data-i]'), sec = a.closest('[data-kind]');
  if (!sec) return null;
  const mine = a.dataset.add !== undefined ? '[data-add]' : a.dataset.rule ? `[data-rule="${a.dataset.rule}"]` : a.dataset.f ? `[data-f="${a.dataset.f}"]` : null;
  const i = li && mine ? remap(sec.dataset.kind, +li.dataset.i) : undefined;
  return mine && (i === null ? GONE : `[data-kind="${sec.dataset.kind}"] ${li ? `li[data-i="${i}"] ` : ''}${mine}`);
};
export function keepFocus(root, redraw, remap = (kind, i) => i) {
  const a = document.activeElement, sel = a !== document.body ? where(a, remap) : null, [from, to] = [a.selectionStart, a.selectionEnd];
  redraw();
  const back = sel && root.querySelector(sel);
  if (back && back !== document.activeElement) { back.focus(); if (from != null && back.setSelectionRange) back.setSelectionRange(from, to); }
}
// Save drops the rows with an empty "from": a row's new index is its old one minus the dropped rows above it.
// `sent`: the lists as they were sent; `now()`: the lists the server answered with (another length: the rows cannot be told apart).
export const afterSave = (sent, now) => (kind, i) => {
  const old = sent[kind], gone = (r) => r[0] === '';
  return !old[i] || gone(old[i]) || now()[kind]?.length !== old.filter((r) => !gone(r)).length ? null : i - old.slice(0, i).filter(gone).length;
};
