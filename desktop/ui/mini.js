// Menu-bar mini window (mock 05): grab without opening the main window.

import { h, icon, invoke, listen, thumb, choice, clock, size, speed, toast, errorText } from './ui.js';

const jobs = new Map();
let format = 'mp4';

const STEP = { merge: 'merging', mp3: 'converting', trim: 'trimming', normalize: 'normalizing', subs: 'subtitles', tags: 'tagging' };

function controls() {
  const button = h('button.btn.go', { onclick: grab }, icon('down'), 'Grab');
  document.getElementById('mini-controls').replaceChildren(
    choice('seg', 'Save as', [{ value: 'mp4', content: 'MP4' }, { value: 'mp3', content: 'MP3' }], format, (value) => { format = value; }),
    button,
  );
}

async function grab() {
  const input = document.getElementById('mini-url');
  const link = input.value.trim();
  if (!link) return input.focus();
  try {
    await invoke('grab_now', { input: link, options: { format } });
    input.value = '';
  } catch (error) {
    toast(errorText(error), { ok: false });
  }
}

/** Running first, then the most recent finished ones; four at most. */
function render() {
  const all = [...jobs.values()];
  const rank = { running: 0, waiting: 1, paused: 2 };
  const shown = all.slice().sort((a, b) => (rank[a.state] ?? 3) - (rank[b.state] ?? 3) || b.id - a.id).slice(0, 4);
  const list = document.getElementById('mini-list');
  list.replaceChildren(...(shown.length ? shown.map(item) : [h('div.empty', {}, 'Paste a link to grab it.')]));
  const running = all.filter((job) => job.state === 'running');
  const total = running.reduce((sum, job) => sum + job.speed_bps, 0);
  document.getElementById('mini-summary').replaceChildren(h('b', {}, String(running.length)), ` active${total ? ` · ${speed(total)}` : ''}`);
}

function item(job) {
  const percent = job.total_bytes ? Math.floor((job.bytes / job.total_bytes) * 100) : 0;
  const label = job.format === 'mp3' ? `MP3 ${job.quality.replace(/k$/, '')}` : `MP4 ${job.quality}`;
  let kind = '';
  let width = percent;
  let left = `${percent}%`;
  let right = job.eta_s != null ? `${clock(job.eta_s)} left` : '';
  if (job.state === 'running' && job.step) { kind = '.conv'; width = job.percent ?? 100; left = STEP[job.step] ?? 'processing'; right = label; }
  if (job.state === 'waiting') { left = 'waiting'; right = label; }
  if (job.state === 'paused') { left = 'paused'; }
  if (job.state === 'done') { kind = '.done'; width = 100; left = h('span.ok', {}, '✓ saved'); right = size(job.final_bytes); }
  if (job.state === 'skipped') { width = 0; left = `skipped · ${job.message ?? ''}`; right = ''; }
  if (job.state === 'failed') { kind = '.err'; width = 100; left = h('span.err', { title: job.message ?? '' }, job.message ?? 'failed'); right = ''; }
  return h('div.it', {},
    thumb(job.url, job.thumbnail),
    h('div', {},
      h('h6', { title: job.title }, job.title || job.url),
      h(`div.track${kind}`, {}, h('i', { style: { width: `${width}%` } })),
      h('small', {}, h('span', {}, left), h('span', {}, right)),
    ),
  );
}

async function start() {
  controls();
  (await invoke('queue_snapshot').catch(() => [])).forEach((job) => jobs.set(job.id, job));
  render();
  await listen('job', (job) => {
    if (job.state === 'removed') jobs.delete(job.id);
    else jobs.set(job.id, job);
    render();
  });
  document.getElementById('mini-url').addEventListener('keydown', (event) => { if (event.key === 'Enter') grab(); });
  document.getElementById('mini-open').addEventListener('click', () => invoke('show_main'));
  document.getElementById('mini-settings').addEventListener('click', () => invoke('show_main'));
  window.addEventListener('focus', async () => {
    const field = document.getElementById('mini-url');
    if (field.value) return;
    const link = await invoke('clipboard_link').catch(() => null);
    if (link) field.value = link;
  });
}

start();
