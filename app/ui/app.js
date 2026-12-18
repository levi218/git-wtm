'use strict';
const invoke = window.__TAURI__.core.invoke;
const call = (cmd, args = {}) => invoke('call', { request: { cmd, ...args } });
const $ = id => document.getElementById(id);
const APP = 'Worktree Manager';

/** Build an element. Text always goes in as text, so names from git can't become markup. */
function h(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (v == null || v === false) continue;
    if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k === 'value' || k === 'checked' || k === 'max') e[k] = v;
    else e.setAttribute(k, v === true ? '' : v);
  }
  e.append(...kids.flat(9).filter(k => k != null && k !== false));
  return e;
}
const size = n => n == null ? '…' : n >= 2 ** 30 ? (n / 2 ** 30).toFixed(1) + ' GB' : (n / 2 ** 20).toFixed(n < 2 ** 23 ? 1 : 0) + ' MB';
function age(t) {
  const s = Date.now() / 1000 - t;
  return s < 90 ? 'now' : s < 5400 ? Math.round(s / 60) + ' min' : s < 172800 ? Math.round(s / 3600) + ' h' : Math.round(s / 86400) + ' d';
}
const ago = t => t == null ? 'never' : age(t) === 'now' ? 'just now' : age(t) + ' ago';
const plural = (n, one, many = one + 's') => `${n} ${n === 1 ? one : many}`;

/** Messages from the daemon say wtm, as the command does; the window uses the full name. Commands, files and paths stay. */
const named = s => String(s).replace(/(?<![\w.\\/'-])wtm(?![\w.\\/-]| (?:drive|base|golden|setup|bench|config|update|install|uninstall|repo|gc|status|archive|trash|create|remove|remove-stray|fetch|pin|unpin|metrics|log|enroll)\b)/g, APP);

// ---- icons ----

const ICONS = {
  plus: ['M12 5v14', 'M5 12h14'],
  folder: ['M3 6.5A1.5 1.5 0 0 1 4.5 5H9l2 2h8.5A1.5 1.5 0 0 1 21 8.5v9a1.5 1.5 0 0 1-1.5 1.5h-15A1.5 1.5 0 0 1 3 17.5z'],
  terminal: ['M4 17l6-5-6-5', 'M12 19h8'],
  pin: ['M12 16v6', 'M8 3h8', 'M9 3v6l-3 4v3h12v-3l-3-4V3'],
  unpin: ['M12 16v6', 'M8 3h8', 'M9 3v6l-3 4v3h12v-3l-3-4V3', 'M3 3l18 18'],
  delete: ['M4 7h16', 'M9 7V4h6v3', 'M6 7l1 13h10l1-13', 'M10 11v6', 'M14 11v6'],
  refresh: ['M20 12a8 8 0 1 1-2.34-5.66', 'M20 4v5h-5'],
  fetch: ['M12 3v12', 'M7 10l5 5 5-5', 'M4 20h16'],
  restore: ['M4 12a8 8 0 1 0 2.34-5.66', 'M4 4v5h5'],
  sweep: ['M12 3l1.6 4.4L18 9l-4.4 1.6L12 15l-1.6-4.4L6 9l4.4-1.6z', 'M18.5 14.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z'],
  ok: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'M8 12.5l2.8 2.8L16 9.5'],
  warn: ['M12 3.5L22 20H2z', 'M12 10v4.5', 'M12 17.5v.01'],
  error: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'M9 9l6 6', 'M15 9l-6 6'],
  info: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z', 'M12 11v6', 'M12 7.5v.01'],
  waiting: ['M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0-18z'],
  spinner: ['M12 3a9 9 0 1 1-9 9'],
  shield: ['M12 3l8 3v6c0 4.5-3.4 7.9-8 9-4.6-1.1-8-4.5-8-9V6z'],
  archive: ['M3 4h18v4H3z', 'M5 8v11h14V8', 'M10 12h4'],
  activity: ['M3 12h4l3-8 4 16 3-8h4'],
  cog: ['M19.03 10.43L21.72 10.73L21.72 13.27L19.03 13.57L18.08 15.86L19.77 17.97L17.97 19.77L15.86 18.08L13.57 19.03L13.27 21.72L10.73 21.72L10.43 19.03L8.14 18.08L6.03 19.77L4.23 17.97L5.92 15.86L4.97 13.57L2.28 13.27L2.28 10.73L4.97 10.43L5.92 8.14L4.23 6.03L6.03 4.23L8.14 5.92L10.43 4.97L10.73 2.28L13.27 2.28L13.57 4.97L15.86 5.92L17.97 4.23L19.77 6.03L18.08 8.14z', 'M12 15a3 3 0 1 0 0-6a3 3 0 0 0 0 6z'],
  x: ['M6 6l12 12', 'M18 6L6 18'],
  sessionOpen: ['M4 5h16v11H9l-5 4z', 'M8 10.5h.01', 'M12 10.5h.01', 'M16 10.5h.01'],
  play: ['M8 5v14l11-7z'],
  edit: ['M4 20l1-4L16 5l3 3L8 19z', 'M14 7l3 3'],
  push: ['M12 16V5', 'M7 10l5-5 5 5', 'M5 19h14'],
  pr: ['M6 3a2 2 0 1 0 0 4a2 2 0 1 0 0-4z', 'M6 7v10', 'M6 17a2 2 0 1 0 0 4a2 2 0 1 0 0-4z', 'M18 17a2 2 0 1 0 0 4a2 2 0 1 0 0-4z', 'M18 17V10a3 3 0 0 0-3-3h-4', 'M13 5l-2 2 2 2'],
  session: ['M5.5 4h13A1.5 1.5 0 0 1 20 5.5v9a1.5 1.5 0 0 1-1.5 1.5H10l-4.5 4v-4A1.5 1.5 0 0 1 4 14.5v-9A1.5 1.5 0 0 1 5.5 4z'],
  sessionEnded: ['M5.5 4h13A1.5 1.5 0 0 1 20 5.5v9a1.5 1.5 0 0 1-1.5 1.5H10l-4.5 4v-4A1.5 1.5 0 0 1 4 14.5v-9A1.5 1.5 0 0 1 5.5 4z', 'M9 10h6'],
};
const SVG = 'http://www.w3.org/2000/svg';
function icon(name, cls) {
  const s = document.createElementNS(SVG, 'svg');
  s.setAttribute('viewBox', '0 0 24 24');
  s.setAttribute('class', 'ic' + (name === 'spinner' ? ' spin' : '') + (cls ? ' ' + cls : ''));
  s.setAttribute('aria-hidden', 'true');
  for (const d of ICONS[name]) { const p = document.createElementNS(SVG, 'path'); p.setAttribute('d', d); s.append(p); }
  return s;
}
/** A button that shows only an icon. `label` names it for screen readers; `tip` is what hovering shows. */
function ib(name, label, onclick, { tip, cls, disabled, busy } = {}) {
  return h('button', { type: 'button', class: 'icon' + (cls ? ' ' + cls : ''), 'aria-label': label, 'data-tip': tip || label, onclick, disabled: disabled || busy },
    icon(busy ? 'spinner' : name));
}
/** An (i) that explains something on hover or focus. */
const explain = (text, cls) => h('span', { class: 'explain' + (cls ? ' ' + cls : ''), tabindex: '0', role: 'note', 'aria-label': text, 'data-tip': text }, icon('info'));
/** What state something is in, as an icon with its name for screen readers. */
const STATES = {
  ok: ['ok', 'OK'], warning: ['warn', 'Note'], blocker: ['error', 'Problem'],
  waiting: ['waiting', 'Waiting'], running: ['spinner', 'Running'], done: ['ok', 'Done'], failed: ['error', 'Failed'],
};
const state = s => { const [i, t] = STATES[s] || STATES.waiting; return h('span', { class: 'st ' + s, role: 'img', 'aria-label': t, 'data-tip': t }, icon(i)); };

// ---- state ----

let S = null;                       // last status from the daemon
let U = null;                       // what the tray app knows about updates
let C = null;                       // machine settings, once read
let view = { page: 'repo', id: null };
let wiz = null;
const working = new Map();          // worktree id -> what is happening to it

let toastTimer;
/** A note at the bottom right. kind: ok, error, warn, info or busy (stays until the next one). */
function toast(msg, kind = 'ok') {
  const t = $('toast');
  clearTimeout(toastTimer);
  t.className = kind;
  t.setAttribute('role', kind === 'error' ? 'alert' : 'status');
  const ic = { ok: 'ok', error: 'error', warn: 'warn', info: 'info', busy: 'spinner' }[kind];
  t.replaceChildren(h('div', { class: 'note' }, icon(ic, 'lead'), h('span', { class: 'text' }, named(msg)),
    h('button', { type: 'button', class: 'icon close', 'aria-label': 'Dismiss', onclick: () => t.replaceChildren() }, icon('x'))));
  if (kind !== 'busy') toastTimer = setTimeout(() => t.replaceChildren(), kind === 'error' ? 20000 : 7000);
}
const fail = e => toast(String(e), 'error');
const act = fn => async () => { try { await fn(); } catch (e) { fail(e); } await refresh(); };

/** Ask before something is deleted. Resolves to the input's value (or true), or null. */
function ask(title, text, button, { input, bad } = {}) {
  const d = $('dlg');
  return new Promise(done => {
    const field = input && h('input', { type: 'text', id: 'ask', value: input.value || '', spellcheck: 'false' });
    const end = v => { d.oncancel = null; d.close(); done(v); };
    d.oncancel = () => done(null);
    d.replaceChildren(h('form', { onsubmit: e => { e.preventDefault(); end(field ? field.value.trim() : true); } },
      h('h2', null, title), text && h('p', { class: 'quiet' }, text),
      field && h('label', { for: 'ask' }, input.label), field,
      h('div', { class: 'buttons' }, h('button', { type: 'button', onclick: () => end(null) }, 'Cancel'),
        h('button', { class: bad ? 'bad solid' : 'main' }, button))));
    d.showModal();
    if (field) field.focus();
  });
}

async function config() { return C ??= await call('get_config'); }

async function refresh() {
  try { S = await call('status'); } catch (e) { S = { error: String(e), repos: [], trash: [], alerts: [], exclusive: 0, offline: true }; }
  U = await invoke('update_state', { check: false }).catch(() => null);
  if (!C && !S.offline) await config().catch(() => null);
  if (held) stale = true; else redraw();
}
function redraw() {
  drawTop(); drawSide();
  // Never redraw a page someone is typing in.
  // Not the activity page: its filter would close under the pointer.
  if (view.page === 'repo' || view.page === 'trash') drawMain();
}
// A button redrawn between press and release loses the click, so the timed redraw waits for the release.
// After it, not in it: the click comes right after the release.
let held = false, stale = false;
addEventListener('pointerdown', () => { held = true; }, true);
for (const e of ['pointerup', 'pointercancel']) addEventListener(e, () => { held = false; if (stale) setTimeout(() => { if (!held && stale) { stale = false; redraw(); } }); }, true);

/** From Start until Finish or Undo, the setup's page is the only one: leaving it would lose Finish and Undo. */
const locked = () => wiz?.step === 'run';
function go(v) { if (locked() && v.page !== 'wizard') return; view = v; drawSide(); drawMain(); $('main').focus(); }

// ---- the bar at the top: how full the Dev Drive is ----

/** A bar of parts. Each part is [class, bytes]; what is left of `total` shows as free. */
function usageBar(total, parts, label) {
  const bar = h('div', { class: 'bar', role: 'img', 'aria-label': label });
  for (const [cls, n] of parts) {
    if (!(n > 0)) continue;
    const s = h('span', { class: 'seg ' + cls });
    s.style.width = Math.min(100, 100 * n / total) + '%';
    bar.append(s);
  }
  return bar;
}
const key = (cls, name, n, short, tip) => h('span', { class: 'key' + (tip ? ' tip-below' : ''), 'data-tip': tip, tabindex: tip ? '0' : null },
  h('i', { class: 'dot ' + cls }), short ? [h('span', { class: 'long' }, name), h('span', { class: 'short' }, short)] : name, ' ', h('b', null, size(n)));

/** Used space that is in none of the measured parts. */
const rest = b => Math.max(0, (S.total || 0) - (S.free || 0) - S.exclusive - b.packages - b.git - b.checkouts - b.bases - (b.metadata || 0));

/** What takes the Dev Drive, as [class, name, bytes, short name, explanation]. Until the parts are
 *  measured, everything but worktrees is one part. */
function driveParts() {
  const used = (S.total || 0) - (S.free || 0), b = S.breakdown;
  const wt = ['wt', 'Worktrees', S.exclusive, null, 'What deleting every worktree would free: the files they changed or rebuilt. Files they share with a base checkout count there.'];
  if (!b) return [wt, ['other', 'Base checkouts and other data', Math.max(0, used - S.exclusive), 'Other', 'Not split up yet: the parts are measured in the background, a minute or so after the app starts.']];
  const meta = b.metadata || 0, other = rest(b);
  const away = b.caches.filter(c => !c.on_drive);
  return [wt,
    ['base', 'Base checkouts', b.bases, 'Bases', 'The ready-built checkouts worktrees are cloned from, and their ready-made clones: what they don’t share with the main checkout.'],
    ['repo', 'Repos', b.checkouts + b.git, null, `The repos themselves: main checkouts ${size(b.checkouts)}, git data ${size(b.git)}.`],
    ...(b.caches.length ? [['pkg', 'NuGet cache', b.packages, 'NuGet', away.length ? `Not on the Dev Drive: ${away.map(c => c.folder).join(', ')}. Builds copy package files from there in full. Settings can move it.`
      : 'NuGet’s package cache on the Dev Drive. Build output clones its files, so they take space only once.']] : []),
    ['other', 'Other', other + meta, null, `File system metadata ${size(meta)}: ReFS’s own bookkeeping, about 1 GB per copy of a tree of 200,000 files, even when the copy shares its data. `
      + `The rest, ${size(other)}: the archive, worktrees not managed by ${APP}, sizes not measured yet, and other files.`]];
}

function drawTop() {
  const setUp = !S.offline && S.root;
  const used = (S.total || 0) - (S.free || 0), parts = driveParts();
  $('top').replaceChildren(h('div', null, h('div', { class: 'top-row' },
      h('div', { class: 'brand' }, h('img', { src: 'icon.png', alt: '' }), h('span', null, APP)),
      setUp && !S.error ? h('div', { class: 'drive' },
        h('div', { class: 'drive-words' }, h('span', null, 'Dev Drive'), h('span', { class: 'quiet' }, `${size(used)} of ${size(S.total)} used`)),
        usageBar(S.total, parts.map(p => [p[0], p[2]]), `${size(used)} of ${size(S.total)} used: ` + parts.map(p => `${p[1]} ${size(p[2])}`).join(', ')),
        h('div', { class: 'legend' }, parts.map(p => key(...p)), key('free', 'Free', S.free)))
        : h('div', { class: 'drive' })),
    S.error && setUp && h('p', { class: 'alert error' }, icon('error'), named(S.error)),
    S.offline && h('p', { class: 'alert error' }, icon('error'), named(S.error)),
    S.alerts.filter(a => !strayAlert(a) && !lockAlert(a)).map(a => h('p', { class: 'alert' }, icon('warn'), named(a))),
    U?.latest && h('p', { class: 'update' }, icon('info'), `${APP} ${U.latest.version} is available. `,
      h('button', { class: 'main', disabled: U.installing, onclick: installUpdate }, U.installing ? 'Updating…' : 'Update and restart'))));
}

/** The tray app restarts itself when it's done, so this page goes away with it. */
async function installUpdate() {
  U.installing = true; drawTop(); if (view.page === 'machine') drawMain();
  toast('Downloading the update…', 'busy');
  try { await invoke('update_install'); } catch (e) { fail(e); }
  await refresh(); if (view.page === 'machine') drawMain();
}

/** One way to free space: what it is or what is wrong, and its button on the right. */
function actionRow(title, text, button, warn) {
  return h('div', { class: 'action' + (warn ? ' warn' : '') },
    h('div', { class: 'action-text' }, h('div', { class: 'action-title' }, warn && icon('warn'), title), h('div', { class: 'quiet small' }, text)), button);
}
/** Run the cleanup rules now instead of waiting for the background loop. */
const idleRow = () => actionRow('Idle worktrees',
  'Delete the worktrees the cleanup rules would delete now: idle, merged, with a finished Claude session, or over a space limit. You see the list first.',
  h('button', { onclick: cleanUp }, icon('delete'), 'Delete idle worktrees'));
const cleanUp = act(async () => {
  const p = await call('gc', { dry_run: true });
  if (!p.planned.length) return toast(['Nothing to delete.', ...p.alerts].join('\n'), p.alerts.length ? 'warn' : 'info');
  const yes = await ask(`Delete ${plural(p.planned.length, 'worktree')}?`,
    p.planned.map(x => `${x.name}: ${x.why}`).join('; ') + '. Uncommitted work is archived first.', 'Delete', { bad: true });
  if (!yes) return;
  const r = await call('gc', { dry_run: false });
  toast([`Deleted ${r.removed.length}.`, ...r.errors, ...r.alerts].join('\n'), r.errors.length ? 'error' : r.alerts.length ? 'warn' : 'ok');
});

function drawSide() {
  if (view.page === 'repo' && !S.repos.some(r => r.repo.id === view.id)) view.id = S.repos[0]?.repo.id ?? null;
  const off = locked();
  const item = (v, on, ...k) => h('button', { onclick: () => go(v), disabled: off, 'aria-current': on ? 'true' : null }, ...k);
  const n = S.trash.length;
  $('side').replaceChildren(
    ...S.repos.map(r => item({ page: 'repo', id: r.repo.id }, ['repo', 'settings'].includes(view.page) && view.id === r.repo.id,
      h('span', { class: 'repo' }, h('span', null, r.repo.name), r.strays?.length > 0 && strayMark(r), h('span', { class: 'quiet num' }, size(r.exclusive))))),
    h('button', { class: 'add', onclick: startWizard, disabled: off, 'aria-label': 'Add repo', 'data-tip': 'Add repo' }, icon('plus')),
    h('div', { class: 'push' }),
    item({ page: 'activity' }, view.page === 'activity', icon('activity'), 'Activity'),
    h('button', { onclick: () => go({ page: 'trash' }), disabled: off, 'aria-current': view.page === 'trash' ? 'true' : null, 'aria-label': `Archive (${n})` },
      icon('archive'), 'Archive', n > 0 && h('span', { class: 'badge' }, String(n))),
    item({ page: 'machine' }, view.page === 'machine', icon('cog'), 'Settings'));
}

/** Worktrees git has but this app didn't make take their full size; the repo list says so instead of the top bar. */
function strayMark(r) {
  const n = r.strays.length, known = r.strays.filter(x => x.exclusive != null), bytes = known.reduce((a, x) => a + x.exclusive, 0);
  const text = `${plural(n, 'worktree')} not managed by ${APP}${known.length ? ` (${size(bytes)})` : ''}. ${n === 1 ? 'It is a full checkout and is' : 'They are full checkouts and are'} never deleted automatically.`;
  return h('span', { class: 'stray-mark tip-below tip-start', role: 'img', 'aria-label': text, 'data-tip': text }, icon('warn'));
}
/** Lets git clean up the repo's object store: stale locks first, then it merges its packs. */
function gitButton(repo) {
  const busy = working.has('git' + repo.id);
  return h('button', { class: 'tip-end', disabled: busy, onclick: gitMaintenance(repo),
    'data-tip': 'Deletes stale lock files that stop git’s own cleanup, if no git command runs in the repo, then runs git maintenance: '
      + 'packs loose objects and merges small packs. It needs room for the packs it merges, and refuses to go below the free space the drive keeps.' },
    icon(busy ? 'spinner' : 'sweep'), busy ? 'Cleaning up…' : 'Clean up git data');
}
/** A repo whose git data needs cleaning up, as a row with its button; null when it doesn't. */
function gitRow(r, named) {
  const packs = packsOf(r.repo.id), locks = r.git_locks || [];
  if (!locks.length && !(packs > 100)) return null;
  const text = (locks.length ? `A stale ${locks.join(' and ')} in .git stops git from cleaning up its object store.`
    : `git has ${packs} pack files, so it hasn’t cleaned up in a while.`) + ' The repo takes more space and git gets slower.';
  return actionRow(named ? `${r.repo.name}: git data needs cleaning up` : 'Git data needs cleaning up', text, gitButton(r.repo), true);
}
const gitMaintenance = repo => act(async () => {
  toast(`git is cleaning up ${repo.name}…`, 'busy');
  const t = await during('git' + repo.id, '', () => call('git_maintenance', { repo: repo.id }));
  const locks = t.locks.length ? `Deleted the stale ${t.locks.join(' and ')}. ` : '';
  toast(`${locks}${repo.name}: ${plural(t.packs_before ?? 0, 'pack file')} (${size(t.bytes_before)}) are now ${t.packs_after ?? 0} (${size(t.bytes_after)}).`);
});

/** Pack files of a repo, from the last measurement of the drive. */
const packsOf = id => S.breakdown?.repos.find(x => x.id === id)?.packs;

/** The daemon's alert about those worktrees, which the repo list shows instead. */
const strayAlert = a => /worktrees? that wtm didn't make/.test(a);
/** The daemon's alert about a stale git lock, which Settings shows instead, with its button. */
const lockAlert = a => /a stale lock keeps git from cleaning up/.test(a);

let drawn = 0;
function drawMain() {
  const pages = { repo: repoPage, activity: activityPage, trash: trashPage, machine: machinePage, settings: settingsPage, wizard: wizardPage };
  const m = $('main'), y = m.scrollTop, n = ++drawn;
  // Some pages load first. One that is slow to load must not cover the page clicked after it.
  let done = false;
  const put = (...c) => { done = true; if (n === drawn) m.replaceChildren(...c); };
  // A page that waits for the daemon says so, or the click would seem to have done nothing.
  setTimeout(() => { if (!done && n === drawn) m.replaceChildren(h('p', { class: 'msg quiet' }, icon('spinner', 'lead'), 'Loading…')); }, 300);
  Promise.resolve(pages[view.page]()).then(c => { put(...[c].flat(9).filter(x => x != null && x !== false)); if (n === drawn) m.scrollTop = y; }, e => put(h('p', { class: 'msg error' }, named(e))));
}

// ---- repo ----

/** What the space limit is, in words. Used on the repo page, in its settings and in the wizard. */
function limitText(c) {
  const recent = c ? Math.round(c.evict_grace_minutes) : 10;
  return 'Disk space this repo’s worktrees may take for their own files: files they changed and build output they rebuilt. '
    + 'Files they still share with the base checkout don’t count, nor do the base checkouts and the archive. '
    + `Above the limit, ${APP} deletes the least recently used worktrees until the rest fit, but never pinned ones, ones a program is running in, or ones used in the last ${plural(recent, 'minute')}. `
    + 'Uncommitted work is archived first, and branches with new commits stay in the repo.';
}

function repoPage() {
  const r = S.repos.find(x => x.repo.id === view.id);
  if (!r) return [h('h1', null, 'No repos yet'), h('p', { class: 'msg quiet' }, 'Add a repo to give each agent its own ready-built worktree without copying the whole tree.'),
    h('button', { class: 'main', onclick: startWizard }, icon('plus'), 'Add repo')];
  const { repo } = r;
  return [
    h('div', { class: 'head' },
      h('div', null, h('h1', null, repo.name), h('p', { class: 'quiet path' }, repo.path)),
      ib('plus', 'New worktree', newWorktree(repo), { cls: 'tip-below' }),
      ib('cog', 'Repo settings', () => go({ page: 'settings', id: repo.id }), { cls: 'tip-below tip-end' })),
    r.quota != null && h('div', { class: 'gauge' },
      h('div', { class: 'gauge-words' }, h('span', null, 'Worktree space limit ', explain(limitText(C), 'tip-below tip-start')),
        h('span', null, r.fits != null && r.fits < 100 && h('span', { class: 'quiet' }, `room for about ${plural(r.fits, 'more worktree')} · `), `${size(r.exclusive)} of ${size(r.quota)} used`)),
      h('progress', { max: r.quota, value: r.exclusive, class: r.exclusive > .9 * r.quota && 'full', 'aria-label': 'Worktree space limit used' })),
    r.worktrees.length ? h('table', null,
      h('thead', null, h('tr', null, sortable('name', 'Worktree'), sortable('creator', 'Created by'),
        sortable('exclusive', 'Own size', 'num', explain('What deleting it would free: the files it doesn’t share with the base checkout.', 'tip-below')),
        sortable('shared', 'Shared', 'num opt', explain('Files it shares with the base checkout. They take no extra space.', 'tip-below')),
        sortable('last', 'Last used', 'num'),
        h('th', null, 'Status ', explain('Whether it is still in use: an agent session that hasn’t ended, a program running in it, uncommitted changes, commits that aren’t pushed or an open pull request. '
          + `Safe to delete means none of these. Deleting archives uncommitted work and keeps branches with commits either way. Pull requests are looked up with the GitHub CLI (gh) or, for Azure DevOps, the Azure CLI (az), if it is signed in.`, 'tip-below tip-end')),
        h('th', null, h('span', { class: 'sr' }, 'Actions')))),
      h('tbody', null, sorted(r.worktrees).map(w => row(w))))
      : h('p', { class: 'empty' }, 'No worktrees. Claude Code makes one with claude --worktree, wtm codex <name> starts Codex in one, or use New worktree.'),
    r.strays?.length > 0 && strays(r),
    gitNote(r),
    bases(r),
  ];
}

const CREATORS = { claude: 'Claude', codex: 'Codex' };

// ---- sorting the worktree list; the choice is kept for all repos ----

/** How to sort by each column, and which way it goes first: names A to Z, sizes and times largest first. */
const SORTS = {
  name: [w => w.name.toLowerCase(), false],
  creator: [w => CREATORS[w.creator] || 'You', false],
  exclusive: [w => w.exclusive ?? -1, true],
  shared: [w => w.shared ?? -1, true],
  last: [w => w.last_activity ?? 0, true],
};
let sortBy = (() => { try { const v = JSON.parse(localStorage.getItem('worktree-sort')); return SORTS[v?.key] ? v : null; } catch { return null; } })();

/** Without a choice, the order they were made in. Ties keep that order too. */
function sorted(list) {
  if (!sortBy) return list;
  const [get] = SORTS[sortBy.key], dir = sortBy.desc ? -1 : 1;
  return list.map((w, i) => [w, i]).sort(([a, i], [b, j]) => {
    const x = get(a), y = get(b);
    return (x < y ? -dir : x > y ? dir : 0) || i - j;
  }).map(([w]) => w);
}

/** A click sorts by the column, a second turns it round, a third goes back to the order they were made in. */
function sortable(key, label, cls, extra) {
  const on = sortBy?.key === key, first = SORTS[key][1];
  const next = () => {
    sortBy = !on ? { key, desc: first } : sortBy.desc === first ? { key, desc: !first } : null;
    if (sortBy) localStorage.setItem('worktree-sort', JSON.stringify(sortBy)); else localStorage.removeItem('worktree-sort');
    drawMain();
  };
  return h('th', { class: cls, 'aria-sort': on ? (sortBy.desc ? 'descending' : 'ascending') : 'none' },
    h('button', { type: 'button', class: 'sort' + (on ? ' on' : ''), onclick: next, 'aria-label': `Sort by ${label.toLowerCase()}` },
      label, h('span', { class: 'arrow', 'aria-hidden': 'true' }, on ? (sortBy.desc ? '↓' : '↑') : '')), extra && ' ', extra);
}

/** When git can't or didn't clean up the repo's object store. */
function gitNote(r) {
  const row = gitRow(r);
  return row && h('div', { class: 'actions' }, row);
}

/** Busy rows show a spinner and what is going on. */
const doing = text => h('span', { class: 'doing quiet' }, icon('spinner'), text);

function row(w) {
  const busy = working.get(w.id) || (w.state !== 'active' ? w.state + '…' : null);
  return h('tr', { 'data-name': w.name },
    h('td', { class: 'name' }, w.name,
      w.pinned && h('span', { class: 'pinned', role: 'img', 'aria-label': 'pinned', 'data-tip': 'Pinned: never deleted automatically' }, icon('pin')),
      w.branch && h('div', { class: 'quiet small' }, w.branch)),
    h('td', { class: 'creator' }, agent(w), sessionMark(w)),
    h('td', { class: 'num' }, size(w.exclusive)),
    h('td', { class: 'num quiet opt' }, size(w.shared)),
    h('td', { class: 'num' }, age(w.last_activity)),
    health(w),
    h('td', { class: 'acts' }, busy ? doing(busy) : [
      ib('folder', `Open ${w.name}`, act(() => invoke('open_worktree', { id: w.id, terminal: false })), { tip: 'Open in Explorer' }),
      ib('terminal', `Terminal in ${w.name}`, act(() => invoke('open_worktree', { id: w.id, terminal: true })), { tip: 'Open a terminal here', cls: 'opt' }),
      w.pinned ? ib('unpin', `Unpin ${w.name}`, act(() => call('pin', { id: w.id, on: false })), { tip: 'Unpin, so it can be deleted automatically again' })
        : ib('pin', `Pin ${w.name}`, act(() => call('pin', { id: w.id, on: true })), { tip: 'Pin: never delete it automatically' }),
      ib('delete', `Delete ${w.name}`, removeWorktree(w), { tip: 'Delete (uncommitted work is archived)', cls: 'bad tip-end' })]));
}

/** Who made it. */
const agent = w => CREATORS[w.creator] || 'You';

const PR_STATE = { open: 'open', draft: 'draft', merged: 'merged', closed: 'closed' };

/** Whether a worktree is still in use or can go, and its pull request: one icon each, explained on hover. */
function health(w) {
  const x = w.health;
  if (!x || w.state !== 'active') return h('td', { class: 'health' });
  const mark = (name, cls, tip) => h('span', { class: 'hs ' + cls, role: 'img', tabindex: '0', 'aria-label': tip, 'data-tip': tip }, icon(name));
  const agent = (CREATORS[w.creator] || 'Agent') + ' session';
  const marks = [
    x.session_open && mark('sessionOpen', 'busy', `${agent} still open`),
    x.running.length > 0 && mark('play', 'busy', `Running in it: ${x.running.join(', ')}`),
    x.dirty && mark('edit', 'busy', 'Uncommitted changes'),
    x.unpushed > 0 && mark('push', 'busy', `${plural(x.unpushed, 'commit')} not pushed`),
  ].filter(Boolean);
  if (!marks.length && !(x.pr && ['open', 'draft'].includes(x.pr.state))) {
    marks.push(x.checked == null ? mark('waiting', 'quiet', 'Not checked yet')
      : mark('ok', 'safe', x.merged ? 'Merged, safe to delete' : 'Safe to delete: nothing in it is in use or unsaved'));
  }
  const pr = x.pr && h('button', { type: 'button', class: 'icon hs pr ' + x.pr.state, onclick: act(() => invoke('open_pr', { id: w.id })),
    'aria-label': `PR #${x.pr.number}, ${PR_STATE[x.pr.state] || x.pr.state}`, 'data-tip': `PR #${x.pr.number} is ${PR_STATE[x.pr.state] || x.pr.state}. Open it on GitHub` }, icon('pr'));
  return h('td', { class: 'health' }, marks, pr);
}

/** Whether the agent session that made a worktree is still going. */
function sessionMark(w) {
  if (!w.session && w.session_ended == null) return null;
  const live = w.session_ended == null;
  const who = CREATORS[w.creator] || 'Agent';
  const tip = live ? `${who} session running`
    : `${who} session ended ${ago(w.session_ended)}. ` + (C?.remove_after_session
      ? `Deleted ${plural(C.session_grace_minutes, 'minute')} after it ended, unless it is pinned or someone works in it.`
      : 'It stays until it is idle, merged or deleted.');
  return h('span', { class: 'session tip-start' + (live ? ' live' : ''), role: 'img', 'aria-label': tip, 'data-tip': tip }, icon(live ? 'session' : 'sessionEnded'));
}

/** Worktrees git has for the repo that wtm didn't make. */
function strays(r) {
  const n = r.strays.length;
  return h('section', null, h('h2', null, `Not managed by ${APP}`),
    h('p', { class: 'msg warning' }, icon('warn'), `git has ${n === 1 ? 'a worktree' : n + ' worktrees'} for this repo that ${APP} doesn’t manage, for example one Claude Code made without the hooks. `
      + `${n === 1 ? 'It is a full checkout, not a clone' : 'They are full checkouts, not clones'}, so ${n === 1 ? 'it takes' : 'each takes'} its whole size, and ${n === 1 ? 'it is' : 'they are'} never deleted automatically.`),
    h('table', null,
      h('thead', null, h('tr', null, h('th', null, 'Folder'), h('th', { class: 'num' }, 'Size'), h('th', null, ''), h('th', null, h('span', { class: 'sr' }, 'Actions')))),
      h('tbody', null, r.strays.map(x => {
        const busy = working.get('s' + x.path);
        return h('tr', null,
          h('td', { class: 'name' }, x.path.split('\\').pop(), h('div', { class: 'quiet small path' }, x.path), h('div', { class: 'quiet small' }, x.branch || 'detached HEAD')),
          h('td', { class: 'num' }, x.exclusive == null ? 'measuring…' : size(x.exclusive)),
          h('td', { class: 'quiet' }, x.dirty ? 'has changes' : ''),
          h('td', { class: 'acts' }, busy ? doing(busy) : ib('delete', `Delete ${x.path}`, removeStray(x), { tip: 'Delete (uncommitted work is archived)', cls: 'bad tip-end' })));
      }))));
}

/** The ready-built checkouts worktrees are cloned from. Fetching only changes what they compare against, so it lives here. */
function bases(r) {
  const { repo } = r, fetching = working.get('f' + repo.id);
  return h('section', null,
    h('div', { class: 'section-head' },
      h('h2', null, 'Base checkouts ', explain('A base checkout is a ready-built checkout of a branch, build output included. New worktrees are cloned from it, '
        + 'so they share its files and don’t have to build first. Each one takes up to the space of one full tree.')),
      h('span', { class: 'quiet small' }, fetching ? 'Fetching…' : `Fetched ${ago(r.fetched)}`),
      ib('fetch', 'Fetch', fetchRepo(repo), { busy: !!fetching, tip: 'Fetch from the remote, to see how far behind each base checkout is' }),
      ib('plus', 'Add a base checkout', addGolden(repo), { cls: 'tip-end' })),
    !r.fetched && h('p', { class: 'quiet small' }, 'Not fetched yet, so how far behind they are is only known from your own pulls.'),
    r.goldens.length ? h('table', null, h('tbody', null, r.goldens.map(g => {
      const busy = working.get('g' + g.id);
      return h('tr', null,
        h('td', { class: 'name' }, g.branch), h('td', { class: 'path quiet' }, g.commit.slice(0, 10)),
        h('td', { class: g.note ? 'warning' : 'quiet' }, g.state === 'building' ? doing('building…') : `built ${ago(g.created)}`,
          g.note && h('span', null, ', but its build failed ', explain('New worktrees start with the build output it has, which may be incomplete. ' + named(g.note.split('\n')[0]), 'tip-end'))),
        h('td', { class: g.behind ? 'warning' : 'quiet' }, g.behind == null ? '' : g.behind ? `${plural(g.behind, 'commit')} behind` : 'up to date'),
        h('td', { class: 'acts' }, ib('refresh', `Refresh ${g.branch}`, refreshGolden(repo, g), { busy: !!busy, disabled: g.state !== 'ready',
          tip: 'Rebuild it at the newest commit of ' + g.branch, cls: 'tip-end' })));
    }))) : h('p', { class: 'quiet' }, 'This repo has no base checkout yet, so worktrees can’t be made.'));
}

const removeStray = x => act(async () => {
  if (!await ask(`Delete ${x.path.split('\\').pop()}?`, `${x.path} goes. Programs running in it are stopped. Uncommitted changes are archived`
    + (x.branch ? `, and the branch ${x.branch} stays in the repo.` : '.'), 'Delete', { bad: true })) return;
  const r = await during('s' + x.path, 'deleting…', () => call('remove_stray', { path: x.path, pid: null }));
  toast(r.archived ? `${r.name} deleted. Its changes are in the archive.` : `${r.name} deleted.`);
});
const fetchRepo = repo => act(async () => {
  const s = await during('f' + repo.id, 'Fetching…', () => call('fetch', { repo: repo.id }));
  const gs = s.repos.find(x => x.repo.id === repo.id)?.goldens.filter(g => g.behind) || [];
  toast(gs.length ? 'Fetched. Behind: ' + gs.map(g => `${g.branch} by ${g.behind}`).join(', ') + '.' : 'Fetched. The base checkouts are up to date.', gs.length ? 'info' : 'ok');
});

/** Show what is happening to one row while the daemon works. */
async function during(id, text, fn) {
  working.set(id, text); drawMain();
  try { return await fn(); } finally { working.delete(id); }
}

const removeWorktree = w => act(async () => {
  if (!await ask(`Delete ${w.name}?`, 'Programs running in it are stopped. Uncommitted changes are archived, and branches with new commits stay in the repo.', 'Delete', { bad: true })) return;
  const r = await during(w.id, 'deleting…', () => call('remove', { id: w.id, pid: null, why: 'deleted in the app' }));
  toast(r.archived ? `${w.name} deleted. Its changes are in the archive.` : `${w.name} deleted.`);
});
const newWorktree = repo => act(async () => {
  const name = await ask('New worktree', null, 'Create', { input: { label: 'Name (a branch with the same name is created)' } });
  if (!name) return;
  toast(`Creating ${name}…`, 'busy');
  const t = Date.now();
  const w = await call('create', { repo: repo.id, name, base: null, branch: name, creator: 'manual', session: null, reuse: false });
  toast(`${w.name} is ready after ${((Date.now() - t) / 1000).toFixed(1)} s.`);
  await call('measure');
});
const refreshGolden = (repo, g) => act(async () => {
  const x = await during('g' + g.id, 'refreshing…', () => call('golden_refresh', { repo: repo.id, branch: g.branch }));
  toast(x.note ? `The base checkout of ${g.branch} is up to date, but its build failed: ${x.note.split('\n')[0]}` : `The base checkout of ${g.branch} is up to date.`, x.note ? 'warn' : 'ok');
});
const addGolden = repo => act(async () => {
  const b = await ask('Add a base checkout', 'A base checkout is the ready-built checkout that new worktrees of a branch are cloned from, build output included. It takes up to the space of one full tree.',
    'Add', { input: { label: 'Branch', value: repo.main_branch } });
  if (!b) return;
  toast(`Making the base checkout of ${b}…`, 'busy');
  const x = await call('golden_refresh', { repo: repo.id, branch: b });
  toast(x.note ? `The base checkout of ${b} is ready, but its build failed: ${x.note.split('\n')[0]}` : `The base checkout of ${b} is ready.`, x.note ? 'warn' : 'ok');
});

// ---- settings ----

const lines = t => t.split('\n').map(s => s.trim()).filter(Boolean);
function field(label, el, hint) {
  el.id = 'f-' + label.replace(/\W+/g, '-');
  return [h('label', { class: 'k', for: el.id }, label), h('div', null, el, hint && (hint.nodeType || Array.isArray(hint) ? h('div', { class: 'hint' }, hint) : h('p', { class: 'hint' }, hint)))];
}
const group = (title, intro) => h('div', { class: 'wide group' }, h('h3', null, title), intro && h('p', { class: 'hint' }, intro));
const number = (v, extra) => h('input', { type: 'number', min: '0', step: 'any', value: v ?? '', ...extra });
const numberOf = el => el.value === '' ? null : Number(el.value);

async function settingsPage() {
  const r = S.repos.find(x => x.repo.id === view.id);
  if (!r) return h('p', null, 'This repo is gone.');
  const c = await config();
  const s = r.repo.settings;
  const f = {
    adapter: h('select', null, [['dotnet', '.NET'], ['relocatable', 'None: build output works in any folder']].map(([v, t]) => h('option', { value: v, selected: s.adapter === v }, t))),
    build: h('textarea', { rows: 3, value: s.build.join('\n') }),
    post: h('textarea', { rows: 2, value: s.post_create.join('\n') }),
    exclude: h('textarea', { rows: 3, value: s.exclude.join('\n') }),
    quota: number(s.quota_gb, { required: true, min: '0.001' }), idle: number(s.idle_hours, { placeholder: String(c.idle_hours) }), prio: h('input', { type: 'number', step: '1', value: s.priority }),
  };
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Repo settings'), h('p', { class: 'quiet' }, `${r.repo.name}. A .wtm.toml file in the repo overrides these.`))),
    h('form', { onsubmit: e => { e.preventDefault(); save(); } }, h('div', { class: 'form' },
      group('Space and cleanup'),
      field('Worktree space limit (GB)', f.quota, limitText(c)),
      field('Idle limit (hours)', f.idle, `Unpinned worktrees nobody used for this long are deleted; uncommitted work is archived first. Empty uses the machine setting (${c.idle_hours} h).`),
      field('Priority', f.prio, 'When the whole drive runs low on space, worktrees of repos with a lower number are deleted first. Repos start at 0.'),
      group('Building'),
      field('Build adapter', f.adapter, 'Keeps a cloned build valid in its new folder.'),
      field('Build commands', f.build, 'Optional, one per line. Run in each new base checkout; if one fails, the base checkout is used anyway. Without them, base checkouts take the build output your main checkout has.'),
      field('After creating a worktree', f.post, 'Commands run in each new worktree, one per line.'),
      field('Leave out of worktrees', f.exclude, 'One file or folder name per line. Not cloned into new worktrees.')),
    h('div', { class: 'buttons' }, h('button', { class: 'main' }, 'Save'), h('button', { type: 'button', onclick: () => go({ page: 'repo', id: r.repo.id }) }, 'Cancel'))),
    h('section', null, h('h2', null, `Stop managing this repo`),
      h('p', { class: 'quiet' }, `Deletes its worktrees and base checkouts. Uncommitted work is archived, and ${r.repo.path} stays.`),
      h('div', { class: 'buttons' }, h('button', { class: 'bad', onclick: removeRepo(r) }, icon('delete'), 'Remove repo')))];
  async function save() {
    try {
      await call('repo_settings', { repo: r.repo.id, settings: { ...s, adapter: f.adapter.value, build: lines(f.build.value), post_create: lines(f.post.value), exclude: lines(f.exclude.value), quota_gb: numberOf(f.quota), idle_hours: numberOf(f.idle), priority: numberOf(f.prio) || 0 } });
      toast('Saved.'); await refresh(); go({ page: 'repo', id: r.repo.id });
    } catch (e) { fail(e); }
  }
}
const removeRepo = r => act(async () => {
  if (!await ask(`Remove ${r.repo.name} from ${APP}?`, `${plural(r.worktrees.length, 'worktree')} and ${plural(r.goldens.length, 'base checkout')} are deleted. Uncommitted work is archived.`, 'Remove', { bad: true })) return;
  toast('Removing…', 'busy');
  const v = await call('repo_remove', { repo: r.repo.id, pid: null });
  const n = v.filter(x => x.archived).length;
  toast(`${r.repo.name} removed.` + (n ? ` ${plural(n, 'worktree')} had changes; they are in the archive.` : ''));
  view = { page: 'repo', id: null };
});

async function machinePage() {
  const c = await call('get_config'); C = c;
  const on = await invoke('hooks', { install: null }).catch(() => false);
  const codex = (await invoke('codex', { install: null }).catch(() => null))?.on;
  const start = await invoke('autostart', { on: null }).catch(() => null);
  const d = await call('drive_status').catch(() => null);
  const u = await invoke('update_state', { check: false }).catch(() => null);
  const keys = [
    ['Disk space', null],
    ['free_floor_gb', 'Keep free (GB)', `When the Dev Drive has less free space than this, ${APP} deletes worktrees of all repos until there is enough again: lowest repo priority first, then the least recently used. Pinned worktrees, ones a program is running in and recently used ones are spared.`],
    ['evict_grace_minutes', 'Recently used (minutes)', 'A worktree used this recently is never deleted to make space.'],
    ['Cleanup', null],
    ['idle_hours', 'Idle limit (hours)', 'Unpinned worktrees nobody used for this long are deleted. A repo can set its own.'],
    ['remove_after_session', 'Delete when an agent session ends', `Off: a worktree Claude Code or wtm codex made stays after its session ends, even when Claude Code asks to remove it on exit, until it is idle, merged or deleted. On: it is deleted once the session has ended for the time below, unless someone worked in it after that.`, 'bool'],
    ['session_grace_minutes', 'After an agent session ends (minutes)', 'With the setting above on, how long a worktree Claude Code or wtm codex made is kept after its session ends.'],
    ['trash_days', 'Keep the archive (days)', 'Uncommitted work from deleted worktrees is kept this long, then deleted for good.'],
    ['While you’re away', `Some work slows the machine down or takes the Dev Drive offline for a moment, so ${APP} waits until you’re away from the computer.`],
    ['away_minutes', 'Away after (minutes)', 'You count as away once this computer has had no keyboard or mouse input for this long. It is checked about once a minute.'],
    ['refresh_after_commits', 'Refresh base checkouts after (commits)', 'While you’re away, a base checkout is rebuilt once its branch is this many commits ahead of it. 0: only when you press Refresh.'],
    ...(d ? [['host_floor_gb', 'Shrink the disk file below (GB free)', `While you’re away, the disk file is shrunk at most every 6 hours, when that gives back over 5 GB. When the drive holding ${d.file} has less free than this, it is shrunk without waiting, as soon as nothing uses the Dev Drive.`]] : []),
    ['Speed', null],
    ['max_builds', 'Builds at once', 'Base checkout builds and the post-create commands of new worktrees that may run at the same time, for all repos together. The others wait their turn.'],
    ['max_processes', 'Programs at once', `Git and pull request lookups ${APP} may run at the same time, so many worktrees don’t slow the machine down. The others wait their turn; work you are waiting for goes before background checks, which also run at low priority. 0 picks one per four processors (2 to 8).`],
    ['spare_worktrees', 'Ready-made worktrees', 'Clones of each base checkout kept ready, so a new worktree takes seconds. Each costs a little space. 0 turns it off.'],
    ['clone_threads', 'Clone threads', '0 picks one per processor. With a slow virus scanner more can help; wtm bench measures it.']];
  const fields = keys.filter(k => k[2]);
  const f = Object.fromEntries(fields.map(([k, , , kind]) => [k, kind === 'bool' ? h('input', { type: 'checkbox', checked: !!c[k] }) : number(c[k])]));
  const valueOf = k => f[k].type === 'checkbox' ? f[k].checked : numberOf(f[k]) ?? c[k];
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Settings'), c.root && h('p', { class: 'quiet path' }, c.root))),
    h('form', { onsubmit: async e => {
      e.preventDefault();
      try { await call('set_config', { config: { ...c, ...Object.fromEntries(fields.map(([k]) => [k, valueOf(k)])) } }); C = null; toast('Saved.'); } catch (x) { fail(x); }
      refresh();
    } }, h('div', { class: 'form' }, keys.map(([k, l, t]) => t ? field(l, f[k], t) : group(k, l))), h('div', { class: 'buttons' }, h('button', { class: 'main' }, 'Save'))),
    spaceSection(),
    driveSection(c, d),
    start != null && h('section', null, h('h2', null, 'Start with Windows'),
      h('p', { class: 'quiet' }, start ? `On. ${APP} starts in the tray when you sign in and keeps the cleanup going.` : 'Off. Cleanup runs only after the app or Claude Code was used.'),
      h('div', { class: 'buttons' }, h('button', { onclick: async () => { try { await invoke('autostart', { on: !start }); } catch (e) { fail(e); } drawMain(); } }, start ? 'Don’t start with Windows' : 'Start with Windows'))),
    u && h('section', null, h('h2', null, 'Updates'),
      h('p', { class: 'quiet' }, `This is ${APP} ${u.current}. `
        + (!u.portable ? 'It runs from a build folder, so it doesn’t update itself.'
          : u.latest ? `${APP} ${u.latest.version} is available.` : u.error ? `Couldn’t look for updates: ${u.error}` : 'It is the newest release.')),
      u.latest?.notes && h('p', { class: 'quiet small notes' }, u.latest.notes.slice(0, 600)),
      u.portable && h('p', { class: 'quiet' }, c.auto_update ? 'New releases install by themselves while this window is closed.' : 'New releases are only announced.'),
      u.portable && h('div', { class: 'buttons' },
        u.latest ? h('button', { class: 'main', disabled: u.installing, onclick: installUpdate }, u.installing ? 'Updating…' : 'Update and restart')
          : h('button', { disabled: working.has('check'), onclick: async () => { working.set('check', 1); drawMain(); await invoke('update_state', { check: true }).catch(fail); working.delete('check'); refresh(); drawMain(); } }, working.has('check') ? 'Looking…' : 'Look now'),
        h('button', { onclick: async () => { try { await call('set_config', { config: { ...c, auto_update: !c.auto_update } }); C = null; } catch (e) { fail(e); } drawMain(); } },
          c.auto_update ? 'Only announce new releases' : 'Install new releases by themselves'))),
    h('section', null, h('h2', null, 'Claude Code'),
      h('p', { class: 'quiet' }, on ? `Hooks installed. Claude Code makes and removes its worktrees through ${APP}.` : 'Hooks not installed. Claude Code makes plain git worktrees.'),
      h('div', { class: 'buttons' }, h('button', { onclick: async () => { try { await invoke('hooks', { install: !on }); } catch (e) { fail(e); } drawMain(); } }, on ? 'Uninstall hooks' : 'Install hooks'))),
    codex != null && h('section', null, h('h2', null, 'Codex'),
      h('p', { class: 'quiet' }, codex ? `Instructions installed. Codex makes its worktrees with ${APP}; start Codex app tasks in Local mode.` : 'Instructions not installed. Codex works in the checkout it starts in, or makes full checkouts of its own.'),
      h('div', { class: 'buttons' }, h('button', { onclick: async () => {
        try { const r = await invoke('codex', { install: !codex }); if (r.lines.length) toast(r.lines.join('\n')); } catch (e) { fail(e); }
        drawMain();
      } }, codex ? 'Uninstall instructions' : 'Install instructions')))];
}

/** What takes the space, the package cache, and giving back space that copies of package files take. */
function spaceSection() {
  const b = S.breakdown;
  if (!S.total) return null;
  const git = S.repos.map(r => gitRow(r, true)).filter(Boolean);
  if (!b) return h('section', null, h('h2', null, 'What uses the Dev Drive'),
    h('p', { class: 'quiet' }, 'Not measured yet: that happens in the background, a minute or so after the app starts.'),
    h('h3', null, 'Free up space'), h('div', { class: 'actions' }, git, idleRow()));
  const rows = [
    ['wt', 'Worktrees', S.exclusive, 'Files the worktrees changed or rebuilt.'],
    ['base', 'Base checkouts', b.bases, 'And their ready-made clones: what they don’t share with the main checkout.'],
    ['repo', 'Main checkouts', b.checkouts, 'The repos’ own folders, build output included.'],
    ['repo', 'Git data', b.git, 'The repos’ .git folders.'],
    ...(b.caches.length ? [['pkg', 'NuGet package cache', b.packages, b.caches.some(c => c.on_drive) ? 'On the Dev Drive.' : 'Not on the Dev Drive, so it takes no space here, but each build copies package files in full.']] : []),
    ['other', 'File system metadata', b.metadata || 0, 'ReFS’s own bookkeeping: about 1 GB per copy of a tree of 200,000 files, even when the copy shares all its data.'],
    ['other', 'Other', rest(b), `The archive, worktrees not managed by ${APP}, sizes not measured yet, and other files.`]];
  const away = b.caches.filter(c => !c.on_drive), on = b.caches.filter(c => c.on_drive);
  const measuring = working.has('measure');
  return h('section', null, h('div', { class: 'section-head' }, h('h2', null, 'What uses the Dev Drive'),
      h('span', { class: 'quiet small' }, measuring ? 'Measuring…' : `Measured ${ago(b.measured)}`),
      ib('refresh', 'Measure now', measureNow, { busy: measuring, tip: 'Measure again. Reads every file of the main and base checkouts, so it can take a while.', cls: 'tip-end' })),
    h('p', { class: 'quiet small' }, 'A block several of these share counts once, for the first of them in this list after the worktrees.'),
    h('table', null, h('tbody', null, rows.map(([cls, name, n, why]) => h('tr', null,
      h('td', { class: 'name' }, h('i', { class: 'dot ' + cls }), ' ', name), h('td', { class: 'num' }, size(n)), h('td', { class: 'quiet small' }, why))))),
    h('h3', null, 'Free up space'),
    h('div', { class: 'actions' },
      git,
      away.map(c => actionRow(`NuGet cache of ${c.repos.join(', ')} is on another drive`,
        `It’s at ${c.folder}, so each build copies the package files it uses in full instead of cloning them. Moving it writes a NuGet.Config at the root of the Dev Drive, `
        + 'which affects only builds on that drive, and copies in the packages the repos use.',
        h('button', { disabled: working.has('pkg'), onclick: movePackages }, icon(working.has('pkg') ? 'spinner' : 'fetch'), 'Move to the Dev Drive'), true)),
      on.length > 0 && actionRow('Package files in build output',
        'Output built before the cache was on the Dev Drive holds full copies of package files. This makes them share the cache’s blocks; contents and times stay the same.',
        h('button', { disabled: working.has('relink'), onclick: relink }, icon(working.has('relink') ? 'spinner' : 'sweep'), 'Share package files')),
      idleRow()));
}
const measureNow = act(async () => { working.set('measure', 1); drawMain(); try { await call('measure'); } finally { working.delete('measure'); } });
const movePackages = act(async () => {
  working.set('pkg', 1); drawMain(); toast('Moving the NuGet cache…', 'busy');
  try {
    const m = await call('packages_move');
    toast([`NuGet now keeps packages in ${m.folder}; ${plural(m.packages, 'package')} (${size(m.bytes)}) copied in. Use “Share package files” for output built before.`, ...m.notes].join('\n'), m.notes.length ? 'warn' : 'ok');
  } finally { working.delete('pkg'); }
});
const relink = act(async () => {
  working.set('relink', 1); drawMain();
  try {
    toast('Looking for copies of package files…', 'busy');
    const p = await call('relink', { dry_run: true, worktrees: false });
    if (!p.files) return toast('Every package file in the build output already shares its blocks with the cache.', 'info');
    if (!await ask(`Share ${plural(p.files, 'file')}?`, `${size(p.bytes)} of build output in the main and base checkouts is the same as files in the package cache. `
      + 'Each is replaced with a clone of the cache file, with the same contents and times. Files in use are left alone.', 'Share')) return toast('Nothing changed.', 'info');
    toast('Sharing package files…', 'busy');
    const r = await call('relink', { dry_run: false, worktrees: false });
    toast(`${plural(r.files, 'file')} (${size(r.bytes)}) now share their blocks with the cache.` + (r.skipped ? ` ${r.skipped} were in use and stay as they are.` : ''));
  } finally { working.delete('relink'); }
});

/** How full the Dev Drive is, its disk file, and making it bigger or the file smaller. */
function driveSection(c, d) {
  if (!c.root || !S.total) return null;
  const used = S.total - S.free, parts = driveParts();
  const head = [h('h2', null, `Dev Drive ${c.root.slice(0, 2)}`),
    h('div', { class: 'gauge' },
      h('div', { class: 'gauge-words' }, h('span', null, `${size(used)} of ${size(S.total)} used`), h('span', { class: 'quiet' }, `${size(S.free)} free`)),
      usageBar(S.total, parts.map(p => [p[0], p[2]]), `${size(used)} of ${size(S.total)} used`))];
  if (!d) return h('section', null, head, h('p', { class: 'quiet' }, `${APP} didn’t create this drive, so it can’t change its size. Windows can: Settings, System, Storage, Disks & volumes.`));
  const fixed = d.file_bytes + 2 ** 30 >= d.size_bytes;
  const now = Math.floor(d.size_bytes / 2 ** 30), want = number(working.get('size') ?? now + 50, { min: String(now + 1), step: '1', id: 'f-New-size-GB-' });
  const say = h('p', { class: 'hint' });
  const check = () => {
    const extra = (Number(want.value) - d.size_bytes / 2 ** 30) * 2 ** 30;
    say.className = 'hint';
    if (!(extra >= 2 ** 30)) say.replaceChildren(`It can only grow: ReFS drives can’t shrink.`);
    else if (fixed) {
      say.replaceChildren(`The disk file has a fixed size, so it takes the extra ${size(extra)} at once. The drive holding it has ${size(d.host_free)} free.`);
      if (extra + 2 * 2 ** 30 > d.host_free) say.className = 'hint warning';
    } else {
      say.replaceChildren(`The disk file grows only as data is written, so the extra size takes no space until it is used.`);
      if (Number(want.value) * 2 ** 30 > d.file_bytes + d.host_free) { say.className = 'hint warning'; say.append(` Note: the drive holding it has only ${size(d.host_free)} free, so it can fill up before the Dev Drive does.`); }
    }
  };
  want.oninput = () => { working.set('size', want.value); check(); };
  check();
  const resizing = working.has('resize');
  return h('section', null, head,
    h('form', { class: 'inline', onsubmit: e => { e.preventDefault(); resize(Number(want.value)); } },
      h('label', { for: want.id }, 'Size (GB)'), want,
      h('button', { disabled: resizing, 'data-tip': 'Asks for admin rights' }, icon(resizing ? 'spinner' : 'shield'), resizing ? 'Resizing…' : 'Resize')),
    say,
    h('h3', null, 'Disk file'),
    h('p', { class: 'quiet' }, h('span', { class: 'path' }, d.file), ` takes ${size(d.file_bytes)} for ${size(d.used_bytes)} of data. The drive holding it has ${size(d.host_free)} free. `
      + (d.can_compact ? `${APP} shrinks it by itself while you’re away, without asking for admin rights.` : 'To let it be shrunk, run: wtm drive enable-compact')),
    d.can_compact && h('div', { class: 'buttons' }, h('button', { disabled: working.has('disk'), onclick: compact }, working.has('disk') ? icon('spinner') : null, working.get('disk') || 'Shrink now')));
}

async function resize(gb) {
  if (!await ask(`Resize the Dev Drive to ${gb} GB?`, `Windows asks for admin rights. If Windows can’t grow the drive while it is in use, it takes the drive offline for a moment, so nothing may have a file open on it.`, 'Resize')) return;
  working.set('resize', 1); drawMain(); toast('Resizing the Dev Drive…', 'busy');
  try { const s = await call('drive_resize', { size_gb: gb }); working.delete('size'); toast(`The Dev Drive now has ${size(s.size_bytes)}.`); } catch (e) { fail(e); }
  working.delete('resize'); await refresh(); drawMain();
}

const compact = act(async () => {
  working.set('disk', 'Shrinking…'); drawMain();
  try { const r = await call('compact'); toast(`The disk file went from ${size(r.before)} to ${size(r.after)}.`); } finally { working.delete('disk'); drawMain(); }
});

// ---- activity ----

const secs = ms => ms < 10000 ? (ms / 1000).toFixed(1) + ' s' : ms < 120000 ? Math.round(ms / 1000) + ' s' : (ms / 60000).toFixed(1) + ' min';
const OPS = { create: 'Create a worktree', remove: 'Delete a worktree', 'remove-stray': `Delete one not managed by ${APP}`, golden: 'Build a base checkout', fetch: 'Fetch' };
/** Log entries are named for the CLI; the window uses its own words. */
const action = a => a.replace('golden', 'base').replace('trash', 'archive');
let logFilter = 'all';

async function activityPage() {
  const [m, logs] = await Promise.all([call('metrics', { days: 30, recent: 50 }), call('logs', { n: 300 })]);
  const phases = list => list.map(([p, ms]) => `${p} ${secs(ms)}`).join(' · ');
  const shown = logs.filter(l => logFilter === 'all' || (logFilter === 'failed' ? /fail/.test(l.action) : l.action === logFilter));
  const actions = [...new Set(logs.map(l => l.action))].sort();
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Activity'), h('p', { class: 'quiet' }, `How long things took over the last 30 days, and what ${APP} did.`)),
      ib('refresh', 'Reload', drawMain, { cls: 'tip-below tip-end' })),
    m.summary.length ? h('table', null,
      h('thead', null, h('tr', null, h('th', null, ''), h('th', { class: 'num' }, 'Done'), h('th', { class: 'num' }, 'Last'), h('th', { class: 'num' }, 'Median'),
        h('th', { class: 'num opt' }, '95%'), h('th', { class: 'num opt' }, 'Slowest'))),
      h('tbody', null, m.summary.map(s => h('tr', null,
        h('td', { class: 'name' }, OPS[s.op] || s.op, s.phases.length > 1 && h('div', { class: 'quiet small' }, 'Median per step: ' + phases(s.phases))),
        h('td', { class: 'num' }, String(s.count - s.failed), s.failed > 0 && h('div', { class: 'warning small' }, `${s.failed} failed`)),
        h('td', { class: 'num' }, secs(s.last_ms)), h('td', { class: 'num' }, secs(s.median_ms)),
        h('td', { class: 'num quiet opt' }, secs(s.p95_ms)), h('td', { class: 'num quiet opt' }, secs(s.max_ms))))))
      : h('p', { class: 'empty' }, 'Nothing timed yet. Timings appear once worktrees are created or deleted.'),
    m.recent.length > 0 && h('section', null, h('h2', null, 'Recent'),
      h('table', null, h('tbody', null, m.recent.map(x => h('tr', null,
        h('td', { class: 'st-cell' }, state(x.ok ? 'done' : 'failed')),
        h('td', { class: 'quiet' }, age(x.time)),
        h('td', { class: 'name' }, `${OPS[x.op] || x.op}: ${x.subject || x.repo}`, h('div', { class: 'quiet small' }, [x.repo, x.ok ? named(x.detail) : null].filter(Boolean).join(' · ')),
          !x.ok && h('div', { class: 'warning small' }, 'Failed: ' + named(x.detail))),
        h('td', { class: 'num' }, secs(x.ms)),
        h('td', { class: 'quiet small opt' }, phases(x.phases))))))),
    h('section', null, h('h2', null, 'Log'),
      h('div', { class: 'buttons' }, h('select', { 'aria-label': 'Show', onchange: e => { logFilter = e.target.value; drawMain(); } },
        [['all', 'Everything'], ['failed', 'Only failures'], ...actions.map(a => [a, action(a)])].map(([v, t]) => h('option', { value: v, selected: v === logFilter }, t)))),
      shown.length ? h('table', null, h('tbody', null, shown.map(l => h('tr', null,
        h('td', { class: 'quiet' }, age(l.time)), h('td', { class: /fail/.test(l.action) ? 'warning' : 'quiet' }, action(l.action)), h('td', { class: 'path' }, l.detail)))))
        : h('p', { class: 'empty' }, 'Nothing logged.'),
      h('p', { class: 'quiet small' }, 'Errors of the background process are in daemon.log, in the folder .config\\wtm of your profile.'))];
}

// ---- archive ----

async function trashPage() {
  const c = await config().catch(() => null);
  const repo = id => S.repos.find(r => r.repo.id === id)?.repo.name;
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Archive'),
      h('p', { class: 'quiet' }, 'Uncommitted work from deleted worktrees: changed and new files, and commits on no branch.' + (c ? ` Each is kept for ${plural(c.trash_days, 'day')}, then deleted for good.` : '')))),
    S.trash.length ? h('table', null, h('tbody', null, S.trash.map(t => h('tr', null, h('td', { class: 'name' }, t.name, h('div', { class: 'quiet small' }, repo(t.repo) || 'repo removed')), h('td', { class: 'quiet' }, ago(t.created)), h('td', { class: 'path quiet opt' }, t.path),
      h('td', { class: 'acts' }, t.head && repo(t.repo) && ib('restore', `Restore ${t.name}`, act(async () => {
        const w = await during('t' + t.id, '', () => call('restore', { id: t.id, name: null })); toast(`${w.name} is back.`);
      }), { busy: working.has('t' + t.id), tip: 'Restore it as a worktree', cls: 'tip-end' }))))))
      : h('p', { class: 'empty' }, 'The archive is empty.')];
}

// ---- wizard ----

function startWizard() { wiz = { step: 'pick' }; go({ page: 'wizard' }); }
// Finish and Undo end the setup; what still comes in for it after that has nowhere to go.
// The side bar is redrawn because it is locked while the setup runs.
const wizardGo = o => { if (!wiz) return; Object.assign(wiz, o); drawSide(); if (view.page === 'wizard') drawMain(); };
const tryTo = (busy, fn) => async () => { wizardGo({ busy, error: null }); try { await fn(); } catch (e) { wizardGo({ error: String(e) }); } wizardGo({ busy: null }); };

async function inspectFolder(path) {
  if (!path) return;
  await tryTo('Looking at the repo. Nothing is changed.', async () => {
    const i = await call('inspect', { path });
    const c = await call('get_config');
    const v = await call('volumes');
    const most = l => l.reduce((a, b) => !a || b.free > a.free ? b : a, null);
    const ours = v.volumes.filter(x => x.fs === 'ReFS'), here = ours.find(x => x.letter === i.path[0].toUpperCase());
    const pick = here || most(ours.filter(x => x.dev_drive)) || most(ours);
    const host = most(v.volumes.filter(x => x.fs !== 'ReFS'));
    const need = Math.ceil((i.git_bytes + 2 * i.tree_bytes) / 2 ** 30 * 1.5) + 20;
    wizardGo({ step: 'plan', i, c, v, o: { newDrive: !c.root && !pick, root: c.root || (pick ? `${pick.letter}:\\wt` : ''), custom: c.root || null, file: `${host?.letter ?? 'C'}:\\wtm.vhdx`, size: Math.max(60, need), letter: v.letters.includes('W') ? 'W' : v.letters[0] ?? '', fixed: false, goldens: new Set(), migrate: new Set(), quota: '', main: '', idle: c.idle_hours, hooks: true, packages: true } });
  })();
}
function choices() {
  const { i, o } = wiz;
  return { source: i.path, drive: o.newDrive ? { file: o.file, size_gb: Number(o.size), letter: o.letter.toUpperCase(), fixed: o.fixed } : null, root: o.newDrive ? `${o.letter.toUpperCase()}:\\wt` : o.root, dest: null, goldens: [...o.goldens], migrate: [...o.migrate], quota_gb: o.quota === '' ? null : Number(o.quota), idle_hours: Number(o.idle), install_hooks: o.hooks, main: o.main || null, settings: null, packages: o.packages };
}

function wizardPage() {
  const w = wiz;
  const title = (t, path) => h('div', { class: 'head' }, h('div', null, h('h1', null, t), path && h('p', { class: 'quiet path' }, path)));
  const note = [w.busy && h('p', { class: 'msg quiet doing' }, icon('spinner'), w.busy), w.error && h('p', { class: 'msg error' }, icon('error'), named(w.error))];
  if (w.step === 'pick') {
    const p = h('input', { type: 'text', size: 50, 'aria-label': 'Repo folder', placeholder: 'C:\\src\\my-repo', value: w.typed || '', oninput: e => { w.typed = e.target.value; } });
    return [title('Add a repo'), h('p', { class: 'msg' }, 'Pick the repo’s folder. It is looked at first, and you see a plan before anything happens. Your folder isn’t changed.'),
      h('form', { onsubmit: e => { e.preventDefault(); inspectFolder(p.value.trim()); } }, p, ' ', h('button', { type: 'button', disabled: w.busy, onclick: async () => inspectFolder(await invoke('pick_folder')) }, icon('folder'), 'Browse'), ' ', h('button', { class: 'main', disabled: w.busy }, 'Continue')), note];
  }
  if (w.step === 'plan') return [title('Add a repo', w.i.path), checks(w.i), options(), note,
    h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy || w.i.checks.some(c => c.level === 'blocker'), onclick: tryTo('Working out the steps…', async () => wizardGo({ plan: await call('setup_plan', { choices: choices() }), step: 'review' })) }, 'Show the steps'), h('button', { onclick: startWizard }, 'Back'))];
  if (w.step === 'review') return [title('Review the steps'), h('p', { class: 'msg' }, `Your folder ${w.i.path} isn’t changed. The steps need about ${size(w.plan.estimate_bytes)} on the Dev Drive.`),
    stepList(w.plan.steps, true), w.plan.warnings.map(x => h('p', { class: 'msg warning' }, icon('warn'), named(x))), note,
    h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy, onclick: runSetup }, 'Start'), h('button', { onclick: () => wizardGo({ step: 'plan', error: null }) }, 'Back'))];
  if (w.step === 'run') return [title(w.done ? 'Ready' : w.error ? 'Setup stopped' : 'Setting up…'), stepList(w.progress || w.plan.steps, false), note,
    w.done && [h('p', { class: 'msg' }, `Use ${w.plan.dest} from now on. Finish to keep this setup, or undo it to go back to how things were.`),
      h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy, onclick: finish(false) }, 'Finish'),
        w.plan.dest !== w.i.path && h('button', { disabled: w.busy, onclick: finish(true) }, 'Finish and rename the old folder'), h('button', { class: 'bad', disabled: w.busy, onclick: undo }, 'Undo'))],
    w.error && !w.done && h('div', { class: 'buttons' }, h('button', { class: 'main', onclick: runSetup }, 'Try again'), h('button', { class: 'bad', onclick: undo }, 'Undo'))];
}

const checks = i => h('ul', { class: 'steps' }, i.checks.map(c => h('li', null, state(c.level), h('div', null, c.name, h('div', { class: 'quiet small' }, named(c.detail))))));
const stepList = (steps, cmds) => h('ol', { class: 'steps' }, steps.map((s, n) => h('li', { class: cmds ? null : [s.state, s.sub && 'sub'].filter(Boolean).join(' ') }, cmds ? h('span', { class: 'quiet n' }, n + 1) : state(s.state),
  h('div', null, named(s.title), s.admin && h('span', { class: 'admin' }, icon('shield'), 'asks for admin rights'),
    cmds ? h('pre', null, s.commands.join('\n')) : s.detail && s.state !== 'failed' && h('div', { class: 'quiet small' }, named(s.detail))))));

/** The repo's NuGet cache is on another drive than the one picked. */
function packagesAway() {
  const { i, o } = wiz, letter = (o.newDrive ? o.letter : o.root[0] || '').toUpperCase();
  return !!i.packages && !!letter && i.packages[0].toUpperCase() !== letter;
}

function options() {
  const { i, o, c, v } = wiz;
  const quota = number(o.quota, { min: '0.001', oninput: e => { o.quota = e.target.value; o.ownQuota = e.target.value !== ''; say(); } });
  const advice = h('div', { 'aria-live': 'polite' });
  // What fits depends on the drive and the base checkouts, so ask again after each of those changes.
  let asked = 0, timer;
  const later = () => { clearTimeout(timer); timer = setTimeout(suggest, 300); };
  async function suggest() {
    const n = ++asked;
    const a = await call('quota_advice', { choices: choices(), sizes: { git_bytes: i.git_bytes, tree_bytes: i.tree_bytes, build_bytes: i.build_bytes } }).catch(() => null);
    if (n !== asked) return;
    wiz.advice = a;
    if (a && !o.ownQuota) quota.value = o.quota = a.quota_gb;
    say();
  }
  function say() {
    const a = wiz.advice, q = Number(o.quota) * 2 ** 30;
    if (!a) return advice.replaceChildren(h('p', null, 'The suggestion appears once the drive above is valid.'));
    const n = Math.floor(q / a.rebuilt_bytes);
    advice.replaceChildren(
      h('p', null, `Suggested: ${a.quota_gb} GB. `, explain(limitText(c))),
      h('p', null, a.rebuilt_bytes ? `A worktree that rebuilds everything takes about ${size(a.rebuilt_bytes)}` + (q && n < 100 ? `, so ${n || 'not even 1'} would fit in this limit.` : '.') : 'This folder has no build output, so the suggestion is a guess. You can change it later in the repo’s settings.'),
      h('p', null, `The copy and the base checkouts take up to ${size(a.once_bytes)}, once. That leaves ${size(a.room_bytes)} on the drive for its worktrees.`),
      ...(q > a.room_bytes ? [h('p', { class: 'warning' }, 'This is more than the drive has left. Idle worktrees will be deleted earlier to keep space free.')] : []));
  }
  const some = i.solutions.length + i.projects.length > 0;
  const optgroup = (label, l) => l.length > 0 && h('optgroup', { label }, l.map(x => h('option', { value: x, selected: x === o.main }, x)));
  const main = some && h('select', { onchange: e => { o.main = e.target.value; } }, h('option', { value: '' }, 'None'), optgroup('Solutions', i.solutions), optgroup('Projects', i.projects));
  const text = (k, extra) => h('input', { type: 'text', value: o[k], oninput: e => { o[k] = e.target.value; later(); }, ...extra });
  const num = k => number(o[k], { oninput: e => { o[k] = e.target.value; later(); } });
  const toggle = (set, v, label) => h('label', null, h('input', { type: 'checkbox', checked: set.has(v), onchange: e => { e.target.checked ? set.add(v) : set.delete(v); later(); } }), ' ', label);
  const flag = (k, label, redraw) => h('label', null, h('input', { type: 'checkbox', checked: o[k], onchange: e => { o[k] = e.target.checked; if (redraw) drawMain(); else later(); } }), ' ', label);
  const choose = (value, list, onpick) => h('select', { onchange: e => onpick(e.target.value) }, list.map(([x, t]) => h('option', { value: x, selected: x === value }, t)));
  function place() {
    const list = v.volumes.filter(x => x.fs === 'ReFS').map(x => [`${x.letter}:\\wt`, `${x.letter}: ${x.dev_drive ? 'Dev Drive' : 'ReFS drive'}, ${size(x.free)} of ${size(x.total)} free`]);
    if (o.custom && !list.some(([x]) => x === o.custom)) list.push([o.custom, o.custom]);
    list.push(['folder', 'Another folder on a Dev Drive…'], ['new', 'Create a new Dev Drive…']);
    return choose(o.newDrive ? 'new' : o.root, list, async x => {
      if (x === 'folder') {
        const p = await invoke('pick_folder');
        if (p) Object.assign(o, { custom: p, root: p, newDrive: false });
      } else {
        o.newDrive = x === 'new';
        if (!o.newDrive) o.root = x;
      }
      drawMain();
    });
  }
  if (wiz.advice) say();
  suggest();
  return h('section', null, h('h2', null, 'Options'), h('div', { class: 'form' },
    c.root && S.repos.length ? field('Dev Drive', h('span', { class: 'path' }, o.root), 'All repos use the same folder.') : field('Dev Drive', place(),
      o.newDrive ? 'A virtual disk in one file. Windows asks for admin rights once.' : `${o.root[0].toUpperCase() === i.path[0].toUpperCase() ? 'The repo stays where it is.' : `The repo is copied to ${o.root.replace(/[^\\]+$/, '') + i.path.split('\\').pop()}.`} Base checkouts and worktrees go in ${o.root}.`),
    o.newDrive && [field('Disk file', text('file', { size: 34 })), field('Size (GB)', num('size'), [h('p', null, 'At least 51.'), h('p', { class: 'warning' }, icon('warn'), ' Pick with room to spare: the drive can be made bigger later in Settings, but never smaller, because ReFS drives can’t shrink.')]), field('Drive letter', choose(o.letter, v.letters.map(l => [l, `${l}:`]), x => { o.letter = x; later(); })),
      h('div', { class: 'wide' }, flag('fixed', 'Reserve the full size now. Otherwise the file grows as needed, and is shrunk again while you’re away'))],
    i.long_lived.length > 0 && [h('span', { class: 'k' }, 'Also make a base checkout for'), h('div', { class: 'checks' }, i.long_lived.map(b => toggle(o.goldens, b, b)), h('p', { class: 'hint' }, 'For branches you often start from. Each takes up to the space of one full tree.'))],
    i.worktrees.length > 0 && [h('span', { class: 'k' }, 'Bring along worktrees'), h('div', { class: 'checks' }, i.worktrees.map(w => toggle(o.migrate, w.path, `${w.path}${w.dirty ? ' (has changes)' : ''}`)), h('p', { class: 'hint' }, 'They are copied. The originals stay.'))],
    some && field('Main solution or project', main, 'Optional. Pick the one you build most, and new worktrees don’t have to compile it again. It is built once now; if that fails, setup goes on. Either way worktrees start with the build output this folder has.'),
    field('Worktree space limit (GB)', quota, advice), field('Idle limit (hours)', num('idle'), 'Unpinned worktrees nobody used for this long are deleted; uncommitted work is archived first.'),
    packagesAway() && h('div', { class: 'wide' }, flag('packages', 'Put the NuGet package cache on the Dev Drive'),
      h('p', { class: 'hint' }, `It is at ${i.packages}, on another drive, so every build copies package files into each project’s output in full. On the Dev Drive they are cloned. `
        + 'A NuGet.Config at the root of the Dev Drive does it, for builds on that drive only, and the packages this repo uses are copied in.')),
    h('div', { class: 'wide' }, flag('hooks', 'Install the Claude Code hooks'))));
}

async function runSetup() {
  wizardGo({ step: 'run', error: null, done: false, progress: null });
  const w = wiz;
  const poll = setInterval(async () => { const p = await call('setup_progress').catch(() => null); if (p?.length && w === wiz && !w.done) wizardGo({ progress: p }); }, 700);
  try { await call('setup_run', { choices: choices() }); w.done = true; } catch (e) { w.error = String(e); }
  clearInterval(poll);
  w.progress = await call('setup_progress').catch(() => w.progress);
  await refresh(); if (w === wiz) wizardGo({});
}
const finish = rename => tryTo('Finishing…', async () => {
  toast(await call('setup_finalize', { source: wiz.i.path, rename_old: rename }));
  const id = wiz.i.id; wiz = null;
  await refresh(); go({ page: 'repo', id });
});
const undo = tryTo('Undoing…', async () => {
  const r = await call('setup_undo', { source: wiz.i.path });
  wiz = null;
  toast(['Undone.', ...r].join('\n')); await refresh(); go({ page: 'repo', id: null });
});

refresh();
// Not while the last one waits: slow answers would pile up and hold back the other pages' requests.
let asking = false;
setInterval(async () => { if (document.hidden || asking) return; asking = true; try { await refresh(); } finally { asking = false; } }, 5000);
