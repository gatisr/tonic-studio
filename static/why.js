import { esc, patch } from './core.js';

// A control the backend can't support stays visible; this says why, next to it, with an ⓘ.
// `short` is the visible line, `long` the tooltip (both plain text). Empty `short` removes the explanation.
// `link` = [href, text] adds a real link after the line.
export function explain(ctl, short, long = short, where = ctl.closest('.field') || ctl.parentElement, link = null) {
  const id = `${ctl.id}-why`;
  let el = document.getElementById(id);
  if (!el) {
    el = document.createElement('p');
    el.id = id;
    el.className = 'hint why';
    where.append(el);
  }
  el.hidden = !short;
  patch(el, short ? `<span class="info" data-key="why-${ctl.id}" tabindex="0" role="img" aria-label="Why?" title="${esc(long)}">ⓘ</span> <span>${esc(short)}</span>${link ? ` <a data-key="why-link-${ctl.id}" href="${esc(link[0])}">${esc(link[1])}</a>` : ''}` : ''); // patch: an unchanged ⓘ is not rewritten, so it keeps the focus
  const ids = new Set((ctl.getAttribute('aria-describedby') || '').split(' ').filter(Boolean));
  if (short) ids.add(id); else ids.delete(id);
  if (ids.size) ctl.setAttribute('aria-describedby', [...ids].join(' ')); else ctl.removeAttribute('aria-describedby');
  return el;
}
