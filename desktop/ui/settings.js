// Settings screen (mock 06): defaults, naming, engine health. Every value
// is saved to the shared config file and checked with the CLI's rules.

import { h, icon, invoke, toggle, toast, errorText } from './ui.js';

let root;
let app;
let view = { values: {}, defaults: {} };
let engineParts = [];
let engineNote = null;

export function initSettings(element, context) {
  root = element;
  app = context;
}

export async function loadSettings() {
  view = await invoke('settings_get');
  return view;
}

export async function showSettings() {
  await loadSettings().catch((error) => toast(errorText(error), { ok: false }));
  // null = still checking: each part is run once, which can take seconds.
  engineParts = null;
  engineNote = null;
  render();
  engineParts = await invoke('engine_status').catch((error) => {
    engineNote = { ok: false, text: errorText(error) };
    return [];
  });
  render();
}

async function save(key, value) {
  try {
    await invoke('settings_save', { changes: { [key]: value } });
  } catch (error) {
    toast(errorText(error), { ok: false });
  }
  await app.reloadSettings();
  render();
}

async function savePrefs(change) {
  const prefs = { ...app.prefs(), ...change };
  try {
    await invoke('prefs_save', { prefs });
    app.setPrefs(prefs);
  } catch (error) {
    toast(errorText(error), { ok: false });
  }
}

const value = (key) => view.values[key] ?? view.defaults[key];

function select(key, label, options) {
  const current = String(value(key));
  // The box draws the mock's `▾`; the native select inside stays bare.
  return h('span.sel', {}, h('select', {
    'aria-label': label,
    onchange: (event) => {
      const raw = event.target.value;
      save(key, typeof view.defaults[key] === 'number' ? Number(raw) : raw);
    },
  }, options.map(([option, text]) => h('option', { value: option, selected: String(option) === current }, text))));
}

/** Same box as `select`, for a desktop-only preference. */
function prefSelect(key, label, options) {
  const current = app.prefs()[key];
  return h('span.sel', {}, h('select', {
    'aria-label': label,
    onchange: (event) => savePrefs({ [key]: event.target.value }),
  }, options.map(([option, text]) => h('option', { value: option, selected: option === current }, text))));
}

function kv(label, hint, control, id) {
  return h('div.kv', {}, h('span.k', { id }, label, hint ? h('small', {}, hint) : null), control);
}

function switchRow(label, hint, checked, onchange) {
  const button = toggle('', checked, onchange, 'sw');
  button.setAttribute('aria-label', label);
  button.replaceChildren();
  return kv(label, hint, button);
}

function folderRow(key, label) {
  return kv(label, null, h('button.sel', {
    title: String(value(key)),
    onclick: async () => {
      const folder = await invoke('pick_folder').catch(() => null);
      if (folder) save(key, folder);
    },
  }, h('span.v', {}, String(value(key)))));
}

/** Template with its {fields} in the accent; click to edit. */
function template(key, label) {
  const shown = h('button.tmpl', { 'aria-label': `${label}: ${value(key)}. Edit` },
    String(value(key)).split(/(\{[^}]*\})/).filter(Boolean).map((part) => (part.startsWith('{') ? h('b', {}, part) : part)));
  shown.addEventListener('click', () => {
    const input = h('input.tmpl', { value: String(value(key)), 'aria-label': label, spellcheck: false });
    let done = false;
    const finish = (keep) => {
      if (done) return;
      done = true;
      if (keep && input.value !== String(value(key))) save(key, input.value.trim() || null);
      else render();
    };
    input.addEventListener('keydown', (event) => {
      if (event.key === 'Enter') finish(true);
      if (event.key === 'Escape') finish(false);
    });
    input.addEventListener('blur', () => finish(true));
    shown.replaceWith(input);
    input.focus();
  });
  return shown;
}

function render() {
  if (!root) return;
  const prefs = app.prefs();
  const qualities = [['best', 'best'], ...['2160', '1440', '1080', '720', '480', '360'].map((q) => [q, `${q}p`])];
  const defaults = h('div.box', {},
    h('h3', {}, icon('sliders'), 'Defaults'),
    kv('Default format', null, select('format', 'Default format', [['mp4', 'MP4'], ['mp3', 'MP3']])),
    kv('Video quality', 'Falls back to best available', select('quality', 'Video quality', qualities)),
    kv('Audio bitrate', null, select('bitrate', 'Audio bitrate', [320, 256, 192, 128].map((b) => [b, `${b} kbps`]))),
    folderRow('video_dir', 'Video folder'),
    folderRow('audio_dir', 'Audio folder'),
    switchRow('Sub-folder per platform', null, value('platform_dirs'), (on) => save('platform_dirs', on)),
    kv('Theme', null, prefSelect('theme', 'Theme', [['system', 'System'], ['light', 'Light'], ['dark', 'Dark']])),
  );
  const behaviour = h('div.box', {},
    h('h3', {}, icon('clip'), 'Behaviour'),
    switchRow('Watch clipboard for links', 'Suggest a grab when a supported URL is copied', prefs.watch_clipboard, (on) => savePrefs({ watch_clipboard: on })),
    switchRow('One-click mode', 'Skip the preview, use defaults', prefs.one_click, (on) => savePrefs({ one_click: on })),
    kv('Parallel downloads', null, select('jobs', 'Parallel downloads', [1, 2, 3, 4, 5, 6, 7, 8].map((n) => [n, String(n)]))),
    switchRow('Show in menu bar', null, prefs.menu_bar, (on) => savePrefs({ menu_bar: on })),
    switchRow('Usage reminder on every launch', 'Off = shown once, on first run only', value('usage_reminder_every_launch'), (on) => save('usage_reminder_every_launch', on)),
    kv('File name template', null, h('span')),
    template('name', 'File name template'),
  );
  const engine = h('div.box.wide', {},
    h('h3', {}, icon('bolt'), 'Engine'),
    h('div.row', {},
      // Mock 06 shows yt-dlp and ffmpeg; deno appears only when it needs attention.
      ...(engineParts ?? []).filter((part) => SHOWN_PARTS.includes(part.name) || (part.name === 'deno' && part.problem)).map(enginePart),
      engineParts ? null : h('p.notice', { role: 'status', style: { flex: '1' } }, 'Checking the engine…'),
      h('button.btn.ghost.sm', { onclick: updateEngine, disabled: !engineParts }, 'Check now')),
    engineNote ? h(`p.notice${engineNote.ok ? '' : '.err'}`, { role: 'status' }, engineNote.text) : null,
  );
  const children = [h('h1', {}, 'Settings')];
  if (view.error) children.push(h('p.notice.err', { role: 'alert' }, view.error));
  children.push(h('div.set', {}, defaults, behaviour, engine));
  root.replaceChildren(...children);
}

const SHOWN_PARTS = ['yt-dlp', 'ffmpeg'];
const PART_ROLE = { ffmpeg: 'used for MP3 + merges' };

function enginePart(part) {
  const origin = part.path?.includes('/engine/') || part.path?.includes('\\engine\\') ? 'bundled' : 'found on this computer';
  const where = part.problem ?? [origin, PART_ROLE[part.name]].filter(Boolean).join(' · ');
  return h('div.engine', { style: { flex: '1' } },
    h(`span.dot${part.problem ? '.bad' : ''}`),
    h('div', {}, `${part.name} `, h('code', {}, part.version ?? ''), h('br'), h('code', { title: part.path ?? '' }, where)));
}

async function updateEngine() {
  engineNote = { ok: true, text: 'Checking for a newer yt-dlp…' };
  render();
  try {
    engineNote = { ok: true, text: await invoke('update_engine') };
  } catch (error) {
    engineNote = { ok: false, text: errorText(error) };
  }
  engineParts = await invoke('engine_status').catch(() => engineParts);
  await app.reloadInfo();
  render();
}
