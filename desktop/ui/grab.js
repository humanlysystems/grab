// Grab screen (mocks 01, 04, 05): paste or drop a link, preview it, pick
// MP4 or MP3, grab.

import { h, icon, invoke, chip, thumb, clock, size, toggle, choice, toast, errorText } from './ui.js';

const QUALITIES = [
  { value: '2160', content: ['2160p', h('em', {}, '4K')] },
  { value: '1440', content: '1440p' },
  { value: '1080', content: '1080p' },
  { value: '720', content: '720p' },
  { value: '480', content: '480p' },
  { value: '360', content: '360p' },
];
const BITRATES = ['320', '256', '192', '128'];
const PASTE_KEY = navigator.platform.startsWith('Mac') ? '⌘V' : 'Ctrl V';

const state = {
  input: '',
  status: 'empty', // empty | loading | error | ready
  error: '',
  preview: null,
  selected: new Set(),
  options: {},
  settings: {},
  info: {},
  estimate: null,
  estimateError: '',
  lastClipboard: null,
};

let root;
let app;

export function initGrab(element, context) {
  root = element;
  app = context;
  document.addEventListener('dragover', onDragOver);
  document.addEventListener('dragleave', onDragLeave);
  document.addEventListener('drop', onDrop);
  document.addEventListener('paste', onPaste);
  window.addEventListener('focus', checkClipboard);
  render();
}

/** Settings and app info changed: new defaults for the next preview. */
export function setDefaults(settings, info) {
  state.settings = settings;
  state.info = info;
  if (state.status !== 'ready') render();
}

function defaultOptions(single) {
  const values = state.settings;
  return {
    format: values.format ?? 'mp4',
    quality: String(values.quality ?? '1080'),
    bitrate: String(values.bitrate ?? '320'),
    embed: values.thumbnail !== false && values.tags !== false,
    thumbnail: values.thumbnail !== false,
    tags: values.tags !== false,
    normalize: values.normalize === true,
    subsOn: (values.subs ?? []).length > 0,
    subs: (values.subs ?? []).length ? values.subs : ['en'],
    skipExisting: values.skip_existing !== false,
    trimOn: false,
    trimStart: 0,
    trimEnd: single?.duration_s ?? 0,
    downloadTo: null,
  };
}

/** The panel's choices as the backend's GrabOptions. */
function grabOptions() {
  const o = state.options;
  const mp4 = o.format === 'mp4';
  return {
    format: o.format,
    quality: mp4 ? o.quality : null,
    bitrate: mp4 ? null : o.bitrate,
    thumbnail: mp4 ? o.embed : o.thumbnail,
    tags: mp4 ? o.embed : o.tags,
    normalize: mp4 ? null : o.normalize,
    subs: mp4 ? (o.subsOn ? o.subs : []) : null,
    skip_existing: o.skipExisting,
    trim: o.trimOn && isSingle() ? `${clock(o.trimStart)}-${clock(o.trimEnd)}` : null,
    download_to: o.downloadTo,
  };
}

const isSingle = () => state.preview && !state.preview.collection && state.preview.items.length === 1;

// ---------- input ----------

async function lookUp(text) {
  const input = text.trim();
  if (!input) return;
  state.input = input;
  if (app.prefs().one_click) {
    await grabNow(input);
    return;
  }
  state.status = 'loading';
  state.preview = null;
  render();
  try {
    const preview = await invoke('resolve_link', { input });
    if (input !== state.input) return; // a newer link replaced this one
    state.preview = preview;
    state.status = 'ready';
    const ready = preview.items.filter((item) => item.ready);
    state.selected = new Set(ready.filter((item) => item.note !== 'in library').map((item) => item.index));
    state.options = defaultOptions(ready[0]);
    render();
    refreshEstimate();
  } catch (error) {
    if (input !== state.input) return;
    state.status = 'error';
    state.error = errorText(error);
    render();
  }
}

async function grabNow(input) {
  try {
    const ids = await invoke('grab_now', { input, options: {} });
    toast(`${ids.length === 1 ? '1 item' : `${ids.length} items`} added to the queue`, { action: { label: 'Show', run: () => app.show('queue') } });
    clear();
  } catch (error) {
    toast(errorText(error), { ok: false });
  }
}

function clear() {
  state.input = '';
  state.status = 'empty';
  state.preview = null;
  render();
}

function onPaste(event) {
  if (app.current() !== 'grab' || event.target.closest?.('input:not(#grab-url)')) return;
  const text = event.clipboardData?.getData('text/plain');
  if (!text) return;
  event.preventDefault();
  lookUp(text);
}

async function checkClipboard() {
  if (app.current() !== 'grab' || state.status === 'loading' || !app.prefs().watch_clipboard) return;
  const link = await invoke('clipboard_link').catch(() => null);
  if (!link || link === state.lastClipboard || link === state.input) return;
  state.lastClipboard = link;
  if (state.status === 'empty' || state.status === 'error') lookUp(link);
}

function onDragOver(event) {
  event.preventDefault();
  if (app.current() !== 'grab') app.show('grab');
  root.querySelector('.drop')?.classList.add('over');
}

function onDragLeave(event) {
  if (event.relatedTarget === null) root.querySelector('.drop')?.classList.remove('over');
}

/** A link from a browser, or a .txt file of links. */
async function onDrop(event) {
  event.preventDefault();
  root.querySelector('.drop')?.classList.remove('over');
  const file = event.dataTransfer.files?.[0];
  if (file) {
    if (file.size > 4_000_000) return toast('That file is too big for a list of links', { ok: false });
    return lookUp(await file.text());
  }
  const text = event.dataTransfer.getData('text/uri-list') || event.dataTransfer.getData('text/plain');
  lookUp(text.split('\n').filter((line) => !line.startsWith('#')).join('\n'));
}

// ---------- estimate ----------

let estimateTimer;
function refreshEstimate() {
  clearTimeout(estimateTimer);
  estimateTimer = setTimeout(async () => {
    const indexes = [...state.selected];
    if (!indexes.length) { state.estimate = null; return renderEstimate(); }
    const asked = JSON.stringify(grabOptions()) + indexes.join();
    try {
      const estimate = await invoke('estimate', { indexes, options: grabOptions() });
      if (asked !== JSON.stringify(grabOptions()) + [...state.selected].join()) return;
      state.estimate = estimate;
      state.estimateError = '';
    } catch (error) {
      state.estimate = null;
      state.estimateError = errorText(error);
    }
    renderEstimate();
  }, 250);
}

function renderEstimate() {
  const line = root.querySelector('.est');
  if (!line) return;
  const estimate = state.estimate;
  line.classList.toggle('err', Boolean(state.estimateError || estimate?.problem));
  if (state.estimateError) return (line.textContent = state.estimateError);
  if (!estimate) return (line.textContent = '');
  if (estimate.problem && isSingle()) return (line.textContent = estimate.problem);
  const known = estimate.est_bytes > 0 ? `≈ ${size(estimate.est_bytes)}` : 'size unknown';
  const where = isSingle() ? (estimate.codecs ?? estimate.quality) : folderOf(estimate.path);
  line.textContent = [known, where].filter(Boolean).join(' · ');
  line.title = estimate.path ?? '';
  const dest = root.querySelector('.dest .path');
  if (dest && isSingle() && estimate.path) dest.textContent = folderOf(estimate.path);
}

const folderOf = (path) => (path ? path.replace(/[/\\][^/\\]*$/, '') : '');

// ---------- render ----------

function render() {
  if (!root) return;
  const previewing = state.status === 'ready' && state.preview;
  if (previewing) {
    root.replaceChildren(...(isSingle() ? single() : collection()));
    renderEstimate();
  } else {
    root.replaceChildren(urlBar(true), dropArea());
  }
  // The sidebar folder follows the format being picked (mocks 01 and 04).
  app.footFormat(previewing ? state.options.format : null);
}

function urlBar(top) {
  const input = h('input', {
    id: 'grab-url',
    value: state.input,
    placeholder: 'Paste a link — or drop it anywhere',
    'aria-label': 'Link to grab',
    spellcheck: false,
    autocomplete: 'off',
    onkeydown: (event) => { if (event.key === 'Enter') lookUp(input.value); },
    onpaste: (event) => {
      const text = event.clipboardData?.getData('text/plain');
      if (!text) return;
      event.preventDefault();
      event.stopPropagation();
      lookUp(text);
    },
  });
  return h(`div.url${top ? '.top' : ''}`, {},
    icon('link'),
    input,
    h('span.kbd', { 'aria-hidden': 'true' }, PASTE_KEY),
    state.input ? h('button.btn.ink.sm', { onclick: clear }, 'Clear') : null,
  );
}

function dropArea() {
  if (state.status === 'loading') {
    return h('div.drop', { role: 'status' }, h('div.spinner'), h('h2', {}, 'Looking it up…'), h('p', {}, state.input));
  }
  if (state.status === 'error') {
    return h('div.drop', { role: 'alert' }, symbol(), h('h2', {}, 'Can’t grab that.'), h('p', {}, state.error));
  }
  const platforms = ['YouTube', 'TikTok', 'Instagram', 'Vimeo', 'X', 'SoundCloud'];
  return h('div.drop', {},
    symbol(),
    h('h2', {}, 'Drop it like it’s hot.'),
    h('p', {}, 'Drag a link from your browser, or a .txt of links for a batch. Grab works with 1,000+ sites.'),
    h('div.plats', {}, platforms.map((name) => chip(name)), h('span.chip', {}, '+ more')),
  );
}

function symbol() {
  return h('picture', {},
    h('source', { srcset: 'img/grab-symbol-dark.png', media: '(prefers-color-scheme: dark)' }),
    h('img', { src: 'img/grab-symbol.png', alt: '' }));
}

function single() {
  const item = state.preview.items[0];
  const media = h('div.media', {},
    mediaThumb(item),
    state.options.trimOn ? trimmer(item) : null,
    h('div.meta', {},
      chip(item.platform),
      h('h3', {}, item.title),
      h('div.by', {}, byline(item)),
    ),
  );
  return [
    h('h1', {}, 'What are we grabbing?'),
    h('div.sub', {}, 'Video pages, shorts, reels, playlists. Clipboard links are picked up automatically.'),
    urlBar(false),
    h('div.detect', {}, media, panel([item])),
  ];
}

function mediaThumb(item) {
  const box = thumb(item.url, item.thumbnail);
  if (item.duration_s) box.append(h('span.dur', {}, clock(item.duration_s)));
  if (state.options.trimOn && item.duration_s) {
    const { trimStart, trimEnd } = state.options;
    box.append(h('div.trim', {}, h('i', { style: {
      left: `${(trimStart / item.duration_s) * 100}%`,
      right: `${100 - (trimEnd / item.duration_s) * 100}%`,
    } })));
  }
  return box;
}

function byline(item) {
  const parts = [item.uploader, item.upload_date ? `uploaded ${item.upload_date}` : null].filter(Boolean);
  const nodes = [];
  parts.forEach((part, index) => {
    if (index) nodes.push(h('span.sep'));
    nodes.push(part);
  });
  if (state.options.trimOn) {
    if (nodes.length) nodes.push(h('span.sep'));
    nodes.push(h('span.accent', {}, `Trim ${clock(state.options.trimStart)} → ${clock(state.options.trimEnd)}`));
  }
  if (item.note) {
    if (nodes.length) nodes.push(h('span.sep'));
    nodes.push(item.note);
  }
  return nodes;
}

/** Two sliders under the thumbnail; the bar on the thumbnail follows them. */
function trimmer(item) {
  const max = Math.round(item.duration_s);
  const startOut = h('output', {}, clock(state.options.trimStart));
  const endOut = h('output', {}, clock(state.options.trimEnd));
  const update = (which, value) => {
    const o = state.options;
    if (which === 'start') o.trimStart = Math.min(Number(value), o.trimEnd - 1);
    else o.trimEnd = Math.max(Number(value), o.trimStart + 1);
    startOut.textContent = clock(o.trimStart);
    endOut.textContent = clock(o.trimEnd);
    const bar = root.querySelector('.thumb .trim i');
    if (bar) {
      bar.style.left = `${(o.trimStart / item.duration_s) * 100}%`;
      bar.style.right = `${100 - (o.trimEnd / item.duration_s) * 100}%`;
    }
    const label = root.querySelector('.meta .accent');
    if (label) label.textContent = `Trim ${clock(o.trimStart)} → ${clock(o.trimEnd)}`;
    refreshEstimate();
  };
  return h('div.trimmer', {},
    h('label', { for: 'trim-start' }, 'From'),
    h('div.row', {}, h('input', { id: 'trim-start', type: 'range', min: 0, max, value: state.options.trimStart, oninput: (event) => update('start', event.target.value) }), startOut),
    h('label', { for: 'trim-end' }, 'To'),
    h('div.row', {}, h('input', { id: 'trim-end', type: 'range', min: 0, max, value: state.options.trimEnd, oninput: (event) => update('end', event.target.value) }), endOut),
  );
}

function collection() {
  const items = state.preview.items;
  const ready = items.filter((item) => item.ready);
  const total = ready.reduce((sum, item) => sum + (item.duration_s ?? 0), 0);
  const platform = ready[0]?.platform ?? '';
  const stack = h('div.stack', {}, ready.slice(0, 3).reverse().map((item, index, shown) => {
    const box = thumb(item.url, item.thumbnail);
    const depth = shown.length - 1 - index;
    box.style.left = `${depth * 7}px`;
    box.style.top = `${(shown.length - 1 - depth) * 5}px`;
    return box;
  }));
  const eligible = selectable();
  const allChosen = eligible.length > 0 && eligible.every((item) => state.selected.has(item.index));
  // Mock 04: an MP3 collection counts tracks.
  const noun = state.options.format === 'mp3' ? ['track', 'tracks'] : ['item', 'items'];
  const list = h('div.pllist', { role: 'group', 'aria-label': 'Items' }, items.map((item, position) => playlistRow(item, position)));
  const column = h('div.collection', {},
    h('div.plhead', {}, stack, h('div', {},
      chip(platform, `${platform} ${state.preview.collection ? 'playlist' : 'links'}`.trim()),
      h('h3', {}, state.preview.collection ?? `${items.length} links`),
      h('div.sub', {}, `${items.length} ${noun[items.length === 1 ? 0 : 1]}${total ? ` · ${clock(total)}` : ''} · `, h('span.accent', {}, `${state.selected.size} selected`)),
    )),
    h('div.row.spread.pltools', {},
      h('button', { role: 'checkbox', 'aria-checked': String(allChosen), onclick: () => selectAll(!allChosen) }, h('span.cb'), 'Select all'),
      toggle('Skip already in library', state.options.skipExisting, (on) => { state.options.skipExisting = on; render(); refreshEstimate(); }, 'tg.inline'),
    ),
    list,
  );
  return [urlBar(true), h('div.detect.playlist', {}, column, panel(ready))];
}

function playlistRow(item, position) {
  const number = String(position + 1).padStart(2, '0');
  const chosen = state.selected.has(item.index);
  const title = h(`h6${item.note ? '.off' : ''}`, {}, `${number} · ${item.title}`, item.note ? h('small', {}, ` · ${item.note}`) : null);
  return h('button.pl', {
    role: 'checkbox',
    'aria-checked': String(chosen),
    disabled: !item.ready,
    onclick: () => {
      if (state.selected.has(item.index)) state.selected.delete(item.index);
      else state.selected.add(item.index);
      render();
      refreshEstimate();
    },
  }, h('span.cb'), thumb(item.url, item.thumbnail), title, h('span.d', {}, clock(item.duration_s)));
}

/** Items "Select all" covers: with skipping on, those already in the library are left out. */
function selectable() {
  const ready = state.preview.items.filter((item) => item.ready);
  return state.options.skipExisting ? ready.filter((item) => item.note !== 'in library') : ready;
}

function selectAll(on) {
  state.selected = new Set(on ? selectable().map((item) => item.index) : []);
  render();
  refreshEstimate();
}

function panel(items) {
  const o = state.options;
  const mp4 = o.format === 'mp4';
  const single = isSingle();
  const maxSide = Math.max(0, ...items.map((item) => item.max_short_side ?? 0));
  const change = (key) => (value) => { o[key] = value; render(); refreshEstimate(); };
  const formatSeg = choice('seg', 'Save as', [
    { value: 'mp4', content: [icon('film'), 'MP4 ', h('small', {}, 'video')] },
    { value: 'mp3', content: [icon('music'), 'MP3 ', h('small', {}, 'audio')] },
  ], o.format, change('format'));
  const quality = mp4
    // The mocks have no `best` pill: a `best` default lights the top pill
    // but keeps its value until another pill is picked.
    ? choice('pills', 'Quality', QUALITIES.map((q) => ({ ...q, dim: maxSide && Number(q.value) > maxSide })),
      o.quality === 'best' ? QUALITIES[0].value : o.quality, change('quality'))
    : choice('pills', 'Bitrate', BITRATES.map((b, i) => ({ value: b, content: i === 0 ? `${b} kbps` : b })), o.bitrate, change('bitrate'));
  const destination = single || mp4
    ? h('div.field', {}, h('span.label', {}, 'Destination'), h('div.dest', {},
        icon('folder'),
        h('span.path', {}, o.downloadTo ?? defaultFolder(mp4, items[0]?.platform)),
        h('button.ch', { onclick: pickFolder }, 'Change')))
    : h('div.field', {}, h('span.label', {}, 'File name'), h('div.dest', {}, h('span.path', {}, `${state.settings.collection_name ?? ''}`)));
  const toggles = mp4
    ? [
      toggle('Embed thumbnail & metadata', o.embed, (on) => { o.embed = on; refreshEstimate(); }),
      toggle(`Download subtitles (${o.subs.join(', ')})`, o.subsOn, (on) => { o.subsOn = on; refreshEstimate(); }),
    ]
    : [
      toggle('Embed cover art', o.thumbnail, (on) => { o.thumbnail = on; }),
      toggle('Write ID3 tags (artist, album)', o.tags, (on) => { o.tags = on; }),
      toggle('Normalize loudness', o.normalize, (on) => { o.normalize = on; refreshEstimate(); }),
    ];
  if (single && items[0]?.duration_s) {
    toggles.push(toggle('Trim to selection', o.trimOn, (on) => {
      o.trimOn = on;
      if (on && !o.trimEnd) o.trimEnd = Math.round(items[0].duration_s);
      render();
      refreshEstimate();
    }));
  }
  const count = state.selected.size;
  const label = single ? `Grab ${o.format.toUpperCase()}` : `Grab ${count} as ${o.format.toUpperCase()}`;
  return h('div.panel', {},
    h('div.field', {}, h('span.label', { id: 'save-as' }, 'Save as'), formatSeg),
    h('div.field', {}, h('span.label', {}, mp4 ? 'Quality' : 'Bitrate'), quality),
    destination,
    h('div.toggles', {}, toggles),
    h('button.btn.go', { disabled: count === 0, onclick: startGrab }, icon('down'), label),
    h('div.est', { 'aria-live': 'polite' }),
  );
}

function defaultFolder(mp4, platform) {
  const base = mp4 ? state.info.video_dir : state.info.audio_dir;
  const perPlatform = state.settings.platform_dirs !== false && platform;
  return perPlatform ? `${base}/${platform}` : base ?? '';
}

async function pickFolder() {
  const folder = await invoke('pick_folder').catch((error) => { toast(errorText(error), { ok: false }); return null; });
  if (!folder) return;
  state.options.downloadTo = folder;
  render();
  refreshEstimate();
}

async function startGrab() {
  try {
    const ids = await invoke('grab', { indexes: [...state.selected], options: grabOptions() });
    toast(`${ids.length === 1 ? `“${state.preview.items[0].title}”` : `${ids.length} items`} added to the queue`, {
      action: { label: 'Show', run: () => app.show('queue') },
    });
    clear();
  } catch (error) {
    toast(errorText(error), { ok: false });
  }
}

