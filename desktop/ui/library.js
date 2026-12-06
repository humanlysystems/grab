// Library screen (mock 03): everything grabbed, filterable by type and
// source. Entries come from the library index the CLI writes too.

import { h, icon, invoke, thumb, wave, size, clock, choice, toast, errorText } from './ui.js';

const SHORT = { Instagram: 'IG' };

let root;
let entries = [];
let missing = new Set();
let error = null;
const filter = { text: '', kind: 'all', source: 'any' };
let refs = {};

export function initLibrary(element) {
  root = element;
  refs.sub = h('div.sub');
  refs.search = h('input', {
    type: 'search',
    placeholder: 'Search titles, channels…',
    'aria-label': 'Search the library',
    oninput: (event) => { filter.text = event.target.value.trim().toLowerCase(); renderGrid(); },
  });
  refs.kinds = choice('segsm', 'Type', [
    { value: 'all', content: 'All' }, { value: 'video', content: 'Video' }, { value: 'audio', content: 'Audio' },
  ], filter.kind, (kind) => { filter.kind = kind; renderGrid(); });
  refs.sources = h('div');
  refs.grid = h('div.grid', { role: 'list' });
  root.replaceChildren(
    h('div.row.spread', {}, h('div', {}, h('h1', {}, 'Library'), refs.sub),
      h('button.btn.ghost.sm', { onclick: openFolder }, icon('folder'), 'Open folder')),
    h('div.toolbar', {}, h('label.search', {}, icon('search'), refs.search), refs.kinds, refs.sources),
    refs.grid,
  );
}

export async function loadLibrary() {
  try {
    const view = await invoke('library_list');
    entries = view.entries.slice().reverse(); // newest first
    missing = new Set(view.missing);
    error = view.error;
  } catch (failure) {
    error = errorText(failure);
  }
  renderSources();
  renderGrid();
}

function renderSources() {
  const counts = new Map();
  entries.forEach((entry) => counts.set(entry.platform, (counts.get(entry.platform) ?? 0) + 1));
  const top = [...counts.entries()].sort((a, b) => b[1] - a[1]).slice(0, 3).map(([platform]) => platform);
  if (filter.source !== 'any' && !top.includes(filter.source)) filter.source = 'any';
  refs.sources.replaceChildren(choice('segsm', 'Source', [
    { value: 'any', content: 'Any source' },
    ...top.map((platform) => ({ value: platform, content: SHORT[platform] ?? platform })),
  ], filter.source, (source) => { filter.source = source; renderGrid(); }));
}

function renderGrid() {
  const total = entries.reduce((sum, entry) => sum + (entry.bytes ?? 0), 0);
  refs.sub.textContent = error ?? `${entries.length} ${entries.length === 1 ? 'item' : 'items'} · ${size(total)}`;
  const shown = entries.filter((entry) =>
    (filter.kind === 'all' || (filter.kind === 'audio') === (entry.format === 'mp3'))
    && (filter.source === 'any' || entry.platform === filter.source)
    && (!filter.text || `${entry.title} ${entry.uploader ?? ''}`.toLowerCase().includes(filter.text)));
  if (!shown.length) {
    refs.grid.replaceChildren(h('div.empty', {}, entries.length ? 'Nothing matches.' : 'Nothing grabbed yet.'));
    return;
  }
  refs.grid.replaceChildren(...shown.map(tile));
}

/** `1080p`, `4K` for 2160p, `1080×1920` for portrait video, `320k` for audio (mock 03). */
function qualityLabel(entry) {
  if (entry.format === 'mp3') return `${entry.quality}`.replace(/k?$/, 'k');
  if (entry.width && entry.height && entry.height > entry.width) return `${entry.width}×${entry.height}`;
  const label = /^\d+$/.test(entry.quality) ? `${entry.quality}p` : entry.quality;
  return label === '2160p' ? '4K' : label;
}

function tile(entry) {
  const audio = entry.format === 'mp3';
  const gone = missing.has(entry.path);
  const box = thumb(`${entry.platform}/${entry.id}`, null);
  box.append(h(`span.fmt${audio ? '.a' : ''}`, {}, entry.format.toUpperCase()));
  if (entry.duration_s != null) box.append(h('span.dur', {}, clock(entry.duration_s)));
  if (audio) box.append(wave(entry.id));
  const act = (name, label, run) => h('button.ib', { 'aria-label': label, title: label, onclick: run }, icon(name));
  // Removing (spec §7.3) has no control in mock 03: it is on right-click and
  // the Delete key, confirmed through the mock's toast.
  const ask = (event) => { event.preventDefault(); confirmForget(entry); };
  return h(`div.tile${audio ? '.audio' : ''}${gone ? '.missing' : ''}`, {
    role: 'listitem',
    tabindex: 0,
    'aria-keyshortcuts': 'Delete',
    oncontextmenu: ask,
    onkeydown: (event) => { if (event.key === 'Delete' || event.key === 'Backspace') ask(event); },
  },
    box,
    gone ? null : h('div.hoverbar', {},
      act('play', 'Open', () => run('open_path', entry)),
      act('reveal', 'Show in folder', () => run('reveal_path', entry)),
    ),
    h('div.tm', {},
      h('h5', { title: entry.title }, entry.title),
      h('div', {}, h('span', {}, `${entry.platform} · ${qualityLabel(entry)}`), h('span', {}, gone ? 'missing' : size(entry.bytes))),
    ),
  );
}

function confirmForget(entry) {
  toast(`Remove “${entry.title}” from the library? The file stays.`, { action: { label: 'Remove', run: () => forget(entry) } });
}

function run(command, entry) {
  invoke(command, { path: entry.path }).catch((failure) => toast(errorText(failure), { ok: false }));
}

async function forget(entry) {
  try {
    await invoke('library_remove', { entry });
    toast(`“${entry.title}” removed from the library; the file stays`);
    await loadLibrary();
  } catch (failure) {
    toast(errorText(failure), { ok: false });
  }
}

function openFolder() {
  invoke('open_output_folder', { audio: filter.kind === 'audio' }).catch((failure) => toast(errorText(failure), { ok: false }));
}
