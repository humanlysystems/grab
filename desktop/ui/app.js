// App shell: navigation, the usage disclaimer, the sidebar footer and the
// job events that keep the queue current.

import { h, invoke, listen, size, toast, errorText } from './ui.js';
import { initGrab, setDefaults } from './grab.js';
import { initQueue, updateJob } from './queue.js';
import { initLibrary, loadLibrary } from './library.js';
import { initSettings, loadSettings, showSettings } from './settings.js';

let current = 'grab';
let info = {};
let settings = {};
let prefs = { watch_clipboard: true, one_click: false, menu_bar: true, theme: 'system' };
/** Format the Grab screen has picked; `null` falls back to the default format. */
let footFormatShown = null;
/**
 * yt-dlp's version for the footer: `undefined` while the engine check runs,
 * `null` when yt-dlp is missing or broken.
 */
let ytDlpVersion;

const context = {
  current: () => current,
  show,
  prefs: () => prefs,
  setPrefs: (next) => { prefs = next; },
  settings: () => settings,
  badge,
  reloadSettings,
  reloadInfo,
  footFormat: (format) => {
    if (format === footFormatShown) return;
    footFormatShown = format;
    renderFoot();
  },
};

function show(view) {
  current = view;
  document.querySelectorAll('[data-view]').forEach((button) => {
    if (button.dataset.view === view) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  });
  document.querySelectorAll('[data-view-panel]').forEach((panel) => { panel.hidden = panel.dataset.viewPanel !== view; });
  if (view === 'library') loadLibrary();
  if (view === 'settings') showSettings();
}

function badge(count) {
  const node = document.getElementById('queue-count');
  node.hidden = count === 0;
  node.textContent = String(count);
}

async function reloadSettings() {
  const view = await loadSettings().catch(() => null);
  if (view) settings = view.values;
  await reloadInfo();
}

async function reloadInfo() {
  info = await invoke('app_info').catch((error) => { toast(errorText(error), { ok: false }); return info; });
  prefs = info.prefs ?? prefs;
  renderFoot();
  setDefaults(settings, info);
  // Not awaited: the first run of a newly installed yt-dlp can take half a
  // minute, and nothing on screen waits for its version.
  reloadEngineVersion();
}

async function reloadEngineVersion() {
  const parts = await invoke('engine_status').catch(() => []);
  ytDlpVersion = parts.find((part) => part.name === 'yt-dlp')?.version ?? null;
  renderFoot();
}

/** Folder, disk bar and engine version, as in the mocks' sidebar. */
function renderFoot() {
  const foot = document.getElementById('foot');
  const folder = (footFormatShown ?? settings.format) === 'mp3' ? info.audio_dir : info.video_dir;
  const used = info.total_bytes ? ((info.total_bytes - info.free_bytes) / info.total_bytes) * 100 : 0;
  const bar = h('div.bar', { role: 'meter', 'aria-label': 'Disk used', 'aria-valuenow': Math.round(used), 'aria-valuemin': 0, 'aria-valuemax': 100 },
    h('i', { style: { width: `${used}%` } }));
  foot.replaceChildren(
    folder ?? '',
    bar,
    info.free_bytes != null ? `${size(info.free_bytes)} free · ` : '',
    // The mocks show year and month only: `yt-dlp 2026.11`.
    h('code', { title: ytDlpVersion ?? '' }, ytDlpFootText()),
  );
}

function ytDlpFootText() {
  if (ytDlpVersion === undefined) return 'yt-dlp …';
  return ytDlpVersion ? `yt-dlp ${ytDlpVersion.split('.').slice(0, 2).join('.')}` : 'yt-dlp missing';
}

// ---------- usage disclaimer (mock 07) ----------

function showTerms() {
  const scrim = document.getElementById('terms');
  const agree = document.getElementById('terms-agree');
  const again = document.getElementById('terms-again');
  const proceed = document.getElementById('terms-continue');
  again.setAttribute('aria-checked', String(info.reminder_every_launch));
  const flip = (button) => button.setAttribute('aria-checked', String(button.getAttribute('aria-checked') !== 'true'));
  agree.onclick = () => { flip(agree); proceed.disabled = agree.getAttribute('aria-checked') !== 'true'; };
  again.onclick = () => flip(again);
  document.getElementById('terms-quit').onclick = () => invoke('quit');
  proceed.onclick = async () => {
    try {
      await invoke('accept_terms', { everyLaunch: again.getAttribute('aria-checked') === 'true' });
      scrim.hidden = true;
      document.querySelector('.app').inert = false;
      await reloadSettings();
    } catch (error) {
      toast(errorText(error), { ok: false });
    }
  };
  // Blocking: no close control, Escape does nothing, the app behind is inert.
  document.querySelector('.app').inert = true;
  scrim.hidden = false;
  agree.focus();
}

document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && !document.getElementById('terms').hidden) event.preventDefault();
});

// ---------- start ----------

async function start() {
  document.querySelectorAll('[data-view]').forEach((button) => button.addEventListener('click', () => show(button.dataset.view)));
  initSettings(document.getElementById('view-settings'), context);
  initLibrary(document.getElementById('view-library'));
  await reloadSettings();
  initGrab(document.getElementById('view-grab'), context);
  setDefaults(settings, info);
  const snapshot = await invoke('queue_snapshot').catch(() => []);
  initQueue(document.getElementById('view-queue'), context, snapshot);
  await listen('job', (job) => {
    updateJob(job);
    if (job.state === 'done' && current === 'library') loadLibrary();
  });
  if (info.terms_needed) showTerms();
  if (info.settings_error) toast(info.settings_error, { ok: false, action: { label: 'Settings', run: () => show('settings') } });
}

start();
