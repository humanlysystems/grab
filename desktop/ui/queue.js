// Queue screen (mock 02): parallel downloads, conversion step visible,
// failures recoverable. Rows are kept per job and updated in place, so
// thumbnails do not reload on every progress event.

import { h, icon, invoke, chip, thumb, clock, size, sizePair, speed, toast, errorText } from './ui.js';

// `listed` is what a tab shows; `states` is what its count includes. Active
// also lists failures at the bottom so they stay in sight (mock 02).
const TABS = [
  { key: 'active', label: 'Active', states: ['running', 'waiting', 'paused'], listed: ['running', 'waiting', 'paused', 'failed'] },
  { key: 'finished', label: 'Finished', states: ['done', 'skipped'] },
  { key: 'failed', label: 'Failed', states: ['failed'] },
];

const STEP_TEXT = {
  merge: 'Merging…',
  mp3: 'Converting to MP3…',
  trim: 'Trimming…',
  normalize: 'Normalizing loudness…',
  subs: 'Adding subtitles…',
  tags: 'Writing tags…',
};

const jobs = new Map();
const rows = new Map();
let root;
let app;
let tab = 'active';
let refs = {};

export function initQueue(element, context, snapshot) {
  root = element;
  app = context;
  snapshot.forEach((job) => jobs.set(job.id, job));
  build();
}

/** One job changed (event from the backend). */
export function updateJob(job) {
  const before = jobs.get(job.id);
  if (job.state === 'removed') {
    jobs.delete(job.id);
    rows.get(job.id)?.root.remove();
    rows.delete(job.id);
  } else {
    jobs.set(job.id, job);
    if (before?.state !== 'done' && job.state === 'done') announceSaved(job);
    if (before?.state !== 'failed' && job.state === 'failed' && app.current() !== 'queue') {
      toast(`“${job.title || job.url}” failed: ${job.message ?? ''}`, { ok: false, action: { label: 'Show', run: () => app.show('queue') } });
    }
  }
  refresh();
}

export function activeCount() {
  return [...jobs.values()].filter((job) => ['running', 'waiting', 'paused'].includes(job.state)).length;
}

export function allJobs() {
  return [...jobs.values()];
}

function announceSaved(job) {
  toast(`“${job.title}” saved as ${job.format.toUpperCase()}`, {
    action: job.path ? { label: 'Show', run: () => invoke('reveal_path', { path: job.path }).catch(() => {}) } : undefined,
  });
}

function build() {
  refs.sub = h('div.sub');
  refs.pause = h('button.btn.ghost.sm', { onclick: togglePauseAll });
  refs.clear = h('button.btn.ink.sm', { onclick: () => invoke('queue_action', { action: 'clear_finished' }) }, 'Clear finished');
  refs.tabs = h('div.tabs', { role: 'tablist' }, TABS.map((entry) => h('button', {
    role: 'tab',
    'data-tab': entry.key,
    onclick: () => { tab = entry.key; refresh(); },
  })));
  refs.list = h('div.list', { role: 'tabpanel' });
  refs.foot = h('div.qfoot');
  root.replaceChildren(
    h('div.row.spread', {}, h('div', {}, h('h1', {}, 'Queue'), refs.sub), h('div.row', {}, refs.pause, refs.clear)),
    refs.tabs,
    refs.list,
    refs.foot,
  );
  refresh();
}

function refresh() {
  if (!root) return;
  const all = [...jobs.values()];
  const by = (states) => all.filter((job) => states.includes(job.state));
  const running = by(['running']);
  const waiting = by(['waiting']);
  const paused = by(['paused']);
  const total = running.reduce((sum, job) => sum + job.speed_bps, 0);
  const parts = [`${running.length} active`, `${waiting.length} waiting`];
  if (paused.length) parts.push(`${paused.length} paused`);
  if (total) parts.push(`${speed(total)} total`);
  refs.sub.textContent = parts.join(' · ');

  const pausable = running.length + waiting.length > 0;
  refs.pause.replaceChildren(icon(pausable ? 'pause' : 'play'), pausable ? 'Pause all' : 'Resume all');
  refs.pause.disabled = !pausable && paused.length === 0;

  TABS.forEach((entry, index) => {
    const button = refs.tabs.children[index];
    button.replaceChildren(entry.label, h('b', {}, String(by(entry.states).length)));
    button.setAttribute('aria-selected', String(entry.key === tab));
  });

  const current = TABS.find((entry) => entry.key === tab);
  const shown = by(current.listed ?? current.states);
  // Active: running first, then the line in queue order, then paused, then failed.
  const order = { running: 0, waiting: 1, paused: 2, failed: 3 };
  shown.sort((a, b) => (order[a.state] ?? 0) - (order[b.state] ?? 0) || (tab === 'active' ? a.id - b.id : b.id - a.id));
  const elements = shown.map((job, index) => row(job, index));
  if (elements.length) refs.list.replaceChildren(...elements);
  else refs.list.replaceChildren(h('div.empty', {}, emptyText()));

  const slots = app.settings().jobs ?? 3;
  const limit = String(app.settings().limit_rate ?? '0');
  const remaining = running.reduce((sum, job) => sum + Math.max(0, (job.total_bytes ?? 0) - job.bytes), 0);
  refs.foot.replaceChildren(
    h('span', {}, 'Parallel downloads ', h('b', {}, String(slots)), ' · Speed limit ', h('b', {}, limit === '0' ? 'off' : `${limit}/s`)),
    h('span.mono', {}, total && remaining ? `ETA all ≈ ${clock(remaining / total)}` : ''),
  );
  app.badge(activeCount());
}

function emptyText() {
  return { active: 'Nothing downloading. Paste a link on Grab.', finished: 'Finished items show up here.', failed: 'No failures.' }[tab];
}

function row(job, index) {
  let entry = rows.get(job.id);
  if (!entry) {
    entry = {
      root: h('div.item'),
      thumb: thumb(job.url, job.thumbnail),
      title: h('h4'),
      by: h('div.by'),
      prog: h('div.prog'),
      acts: h('div.acts'),
    };
    entry.root.append(entry.thumb, h('div', {}, entry.title, entry.by), entry.prog, entry.acts);
    rows.set(job.id, entry);
  }
  entry.root.className = `item ${job.state}`;
  entry.title.textContent = job.title || job.url;
  entry.title.title = job.title || job.url;
  const label = job.format === 'mp3' ? `MP3 ${job.quality.replace(/k$/, '')}` : `MP4 ${job.quality}`;
  entry.by.replaceChildren(job.platform ? chip(job.platform) : null, h(`span.fmt${job.format === 'mp3' ? '.a' : ''}`, {}, label));
  entry.prog.replaceChildren(...progress(job, index));
  entry.acts.replaceChildren(...actions(job));
  return entry.root;
}

function progress(job, index) {
  const line = (left, right) => h('div.t', {}, left, right === undefined ? null : h('span.s', {}, right));
  const bar = (kind, percent) => h(`div.track${kind}`, {}, h('i', { style: { width: `${Math.max(0, Math.min(100, percent))}%` } }));
  const percent = job.total_bytes ? (job.bytes / job.total_bytes) * 100 : 0;
  switch (job.state) {
    case 'running':
      if (job.step) {
        const right = job.percent != null ? `ffmpeg · ${Math.round(job.percent)}%` : 'ffmpeg';
        return [line(h('span', {}, STEP_TEXT[job.step] ?? 'Processing…'), right), bar('.conv', job.percent ?? 100)];
      }
      if (!job.bytes) return [line(h('span', {}, 'Starting…'), '—'), bar('', 0)];
      return [
        line(h('span', {}, job.total_bytes ? `${Math.floor(percent)}% · ${sizePair(job.bytes, job.total_bytes)}` : size(job.bytes)),
          [speed(job.speed_bps), job.eta_s != null ? clock(job.eta_s) : null].filter(Boolean).join(' · ')),
        bar('', percent),
      ];
    case 'waiting':
      return [line(h('span.state.q', {}, `Waiting · slot ${index + 1} of ${app.settings().jobs ?? 3}`), '—'), bar('', 0)];
    case 'paused':
      return [line(h('span.state.q', {}, job.total_bytes ? `Paused · ${Math.floor(percent)}%` : 'Paused'), '—'), bar('', percent)];
    case 'done':
      return [line(h('span.state.ok', {}, `✓ Saved · ${size(job.final_bytes)}`)), bar('.done', 100)];
    case 'skipped':
      return [line(h('span.state.q', {}, `Skipped · ${job.message ?? ''}`)), bar('', 0)];
    case 'failed':
      return [line(h('span.state.err', { title: job.message ?? '' }, `● ${job.message ?? 'Failed'}`)), bar('.err', 100)];
    default:
      return [];
  }
}

function actions(job) {
  const act = (name, label, action, primary = false) => h(`button.ib${primary ? '.p' : ''}`, {
    'aria-label': label,
    title: label,
    onclick: () => (typeof action === 'function' ? action() : invoke('job_action', { id: job.id, action })).catch((error) => toast(errorText(error), { ok: false })),
  }, icon(name));
  switch (job.state) {
    case 'running':
      return job.step ? [act('x', 'Cancel', 'remove')] : [act('pause', 'Pause', 'pause'), act('x', 'Cancel', 'remove')];
    case 'waiting':
      return [act('x', 'Remove', 'remove')];
    case 'paused':
      return [act('play', 'Resume', 'resume', true), act('x', 'Remove', 'remove')];
    case 'done':
      return [act('reveal', 'Show in folder', () => invoke('reveal_path', { path: job.path })), act('x', 'Remove from list', 'remove')];
    case 'failed':
      return [act('retry', 'Retry', 'retry', true), act('x', 'Remove', 'remove')];
    default:
      return [act('x', 'Remove from list', 'remove')];
  }
}

function togglePauseAll() {
  const pausable = [...jobs.values()].some((job) => job.state === 'running' || job.state === 'waiting');
  invoke('queue_action', { action: pausable ? 'pause_all' : 'resume_all' }).catch((error) => toast(errorText(error), { ok: false }));
}
