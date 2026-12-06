// Shared building blocks. Text from sites (titles, uploaders, messages) only
// ever enters the page through textContent, never as HTML.

const tauri = window.__TAURI__;

export const invoke = (command, args) => tauri.core.invoke(command, args);
export const listen = (event, handler) => tauri.event.listen(event, ({ payload }) => handler(payload));

/** h('div.item', {onclick}, child, 'text') → element. */
export function h(spec, props, ...children) {
  const [tag, ...classes] = spec.split('.');
  const node = document.createElement(tag || 'div');
  if (classes.length) node.className = classes.join(' ');
  for (const [key, value] of Object.entries(props ?? {})) {
    if (value === undefined || value === null || value === false) continue;
    if (key.startsWith('on')) node.addEventListener(key.slice(2), value);
    else if (key === 'style') Object.entries(value).forEach(([name, v]) => node.style.setProperty(name, v));
    else if (key in node && typeof value !== 'string') node[key] = value;
    else node.setAttribute(key, value === true ? '' : value);
  }
  node.append(...children.flat().filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}

const SVG = 'http://www.w3.org/2000/svg';
export function icon(name, extra = {}) {
  const svg = document.createElementNS(SVG, 'svg');
  svg.setAttribute('aria-hidden', 'true');
  Object.entries(extra).forEach(([key, value]) => svg.setAttribute(key, value));
  const use = document.createElementNS(SVG, 'use');
  use.setAttribute('href', `#i-${name}`);
  svg.append(use);
  return svg;
}

/** Decimal units, as Finder shows them: 412 MB, 2.1 GB. */
export function size(bytes) {
  if (bytes == null) return 'unknown';
  const units = ['B', 'KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = 0;
  while (value >= 1000 && unit < units.length - 1) { value /= 1000; unit += 1; }
  return `${decimal(value, unit === 0)} ${units[unit]}`;
}

/** One decimal under 100, without a trailing `.0`: `80 MB`, `14.2 MB` (mocks). */
function decimal(value, whole = false) {
  return whole || value >= 100 ? value.toFixed(0) : String(Number(value.toFixed(1)));
}

/** 263 / 412 MB: both numbers in the larger one's unit. */
export function sizePair(done, total) {
  const [, unit] = size(total).split(' ');
  const scale = { B: 1, KB: 1e3, MB: 1e6, GB: 1e9, TB: 1e12 }[unit];
  const show = (bytes) => decimal(bytes / scale, scale === 1);
  return `${show(done)} / ${show(total)} ${unit}`;
}

export const speed = (bytesPerSecond) => `${size(bytesPerSecond)}/s`;

/** M:SS or H:MM:SS. */
export function clock(seconds) {
  if (seconds == null) return '';
  const total = Math.max(0, Math.round(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor(total / 60) % 60;
  const secs = String(total % 60).padStart(2, '0');
  return hours ? `${hours}:${String(minutes).padStart(2, '0')}:${secs}` : `${minutes}:${secs}`;
}

const CHIP_CLASS = { YouTube: 'yt', TikTok: 'tt', Instagram: 'ig', Vimeo: 'vm', X: 'x', SoundCloud: 'sc' };

export function chip(platform, label = platform) {
  return h(`span.chip.${CHIP_CLASS[platform] ?? 'other'}`, {}, h('span.dot'), label);
}

// The mocks' placeholder gradients, picked by a stable hash of the item.
const GRADIENTS = [
  'linear-gradient(135deg,#2E3A59,#8C4B6E 55%,#F0A35E)',
  'linear-gradient(160deg,#1B1B2F,#E43F6F 60%,#FFC857)',
  'linear-gradient(120deg,#0B3D3A,#18C5C5 55%,#E8F7A0)',
  'linear-gradient(140deg,#3A1C71,#D76D77 50%,#FFAF7B)',
  'linear-gradient(140deg,#13293D,#1AB7EA 60%,#E8F1F2)',
  'linear-gradient(135deg,#3E2723,#A1887F 55%,#F5E6CA)',
  'linear-gradient(140deg,#111,#444 55%,#BBB)',
  'linear-gradient(135deg,#0F2027,#2C5364 60%,#8DE0C4)',
];

function hash(text) {
  let value = 0;
  for (const char of String(text)) value = (value * 31 + char.codePointAt(0)) >>> 0;
  return value;
}

/** Thumbnail box: the site image when there is one, over a gradient. */
export function thumb(key, url, extra = '') {
  const box = h(`div.thumb${extra}`, { style: { '--g': GRADIENTS[hash(key) % GRADIENTS.length] } });
  if (url) {
    const image = h('img', { src: url, alt: '', loading: 'lazy', referrerpolicy: 'no-referrer' });
    image.addEventListener('error', () => { image.remove(); box.classList.remove('has-img'); });
    box.classList.add('has-img');
    box.append(image);
  }
  return box;
}

/** Audio tiles: bars from a stable hash, as in the mock. */
export function wave(key) {
  let seed = hash(key);
  return h('div.wave', {}, Array.from({ length: 14 }, () => {
    seed = (seed * 1103515245 + 12345) >>> 0;
    return h('i', { style: { height: `${30 + (seed % 61)}%` } });
  }));
}

/** role="switch" button with the mock's .sw track. */
export function toggle(label, checked, onchange, className = 'tg') {
  const button = h(`button.${className}`, { role: 'switch', 'aria-checked': String(checked) }, label, h('span.sw'));
  button.addEventListener('click', () => {
    const next = button.getAttribute('aria-checked') !== 'true';
    button.setAttribute('aria-checked', String(next));
    onchange(next);
  });
  return button;
}

/** Single-choice group (seg, pills, segsm) with radio semantics. */
export function choice(className, label, options, selected, onchange) {
  const group = h(`div.${className}`, { role: 'radiogroup', 'aria-label': label });
  for (const option of options) {
    const button = h('button', {
      role: 'radio',
      'aria-checked': String(option.value === selected),
      class: option.dim ? 'dim' : undefined,
      title: option.title,
    }, option.content ?? option.value);
    button.addEventListener('click', () => {
      group.querySelectorAll('[role=radio]').forEach((other) => other.setAttribute('aria-checked', 'false'));
      button.setAttribute('aria-checked', 'true');
      onchange(option.value);
    });
    group.append(button);
  }
  return group;
}

let toastTimer;
/** Bottom-right toast; `action` is {label, run}. */
export function toast(text, { ok = true, action } = {}) {
  const box = document.getElementById('toast');
  box.replaceChildren(
    h('span.ok' + (ok ? '' : '.bad'), {}, icon(ok ? 'check' : 'x')),
    h('span.text', {}, text),
    action ? h('button', { onclick: () => { action.run(); box.hidden = true; } }, action.label) : null,
  );
  box.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { box.hidden = true; }, 5000);
}

export function errorText(error) {
  return typeof error === 'string' ? error : (error?.message ?? String(error));
}
