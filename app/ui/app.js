'use strict';
const invoke = window.__TAURI__.core.invoke;
const call = (cmd, args = {}) => invoke('call', { request: { cmd, ...args } });
const $ = id => document.getElementById(id);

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

let S = null;                       // last status from the daemon
let U = null;                       // what the tray app knows about updates
let view = { page: 'repo', id: null };
let wiz = null;
const working = new Map();          // worktree id -> what is happening to it

let toastTimer;
function toast(msg) {
  $('toast').textContent = msg;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { $('toast').textContent = ''; }, 8000);
}
const act = fn => async () => { try { await fn(); } catch (e) { toast(String(e)); } await refresh(); };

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
        h('button', { class: bad ? 'bad' : 'main' }, button))));
    d.showModal();
    if (field) field.focus();
  });
}

async function refresh() {
  try { S = await call('status'); } catch (e) { S = { error: String(e), repos: [], trash: [], alerts: [], exclusive: 0, offline: true }; }
  U = await invoke('update_state', { check: false }).catch(() => null);
  drawTop(); drawSide();
  // Never redraw a page someone is typing in.
  // Not the activity page: its filter would close under the pointer.
  if (view.page === 'repo' || view.page === 'trash') drawMain();
}

function go(v) { view = v; drawSide(); drawMain(); $('main').focus(); }

function drawTop() {
  const setUp = !S.offline && S.root;
  $('top').replaceChildren(h('div', null,
    h('div', { class: 'gauge-row' },
      h('div', { class: 'grow' },
        h('div', { class: 'gauge-words' },
          h('span', null, setUp ? `Worktrees use ${size(S.exclusive)}` : 'wtm'),
          setUp && !S.error && h('span', { class: 'quiet' }, `${size(S.free)} of ${size(S.total)} free on the drive`))),
      setUp && h('button', { onclick: cleanUp }, 'Clean up')),
    S.error && setUp && h('p', { class: 'alert error' }, S.error),
    S.offline && h('p', { class: 'alert error' }, S.error),
    S.alerts.map(a => h('p', { class: 'alert' }, a)),
    U?.latest && h('p', { class: 'update' }, `wtm ${U.latest.version} is available. `,
      h('button', { class: 'main', disabled: U.installing, onclick: installUpdate }, U.installing ? 'Updating…' : 'Update and restart'))));
}

/** The tray app restarts itself when it's done, so this page goes away with it. */
async function installUpdate() {
  U.installing = true; drawTop(); if (view.page === 'machine') drawMain();
  toast('Downloading the update…');
  try { await invoke('update_install'); } catch (e) { toast(String(e)); }
  await refresh(); if (view.page === 'machine') drawMain();
}

const cleanUp = act(async () => {
  const p = await call('gc', { dry_run: true });
  if (!p.planned.length) return toast(['Nothing to remove.', ...p.alerts].join('\n'));
  const yes = await ask(`Remove ${p.planned.length} worktree${p.planned.length > 1 ? 's' : ''}?`,
    p.planned.map(x => `${x.name}: ${x.why}`).join('; ') + '. Uncommitted work goes to the trash first.', 'Remove', { bad: true });
  if (!yes) return;
  const r = await call('gc', { dry_run: false });
  toast([`Removed ${r.removed.length}.`, ...r.errors, ...r.alerts].join('\n'));
});

function drawSide() {
  if (view.page === 'repo' && !S.repos.some(r => r.repo.id === view.id)) view.id = S.repos[0]?.repo.id ?? null;
  const item = (v, on, ...k) => h('button', { onclick: () => go(v), 'aria-current': on ? 'true' : null }, ...k);
  $('side').replaceChildren(
    ...S.repos.map(r => item({ page: 'repo', id: r.repo.id }, ['repo', 'settings'].includes(view.page) && view.id === r.repo.id,
      h('span', { class: 'repo' }, h('span', null, r.repo.name), h('span', { class: 'quiet num' }, size(r.exclusive))))),
    h('button', { class: 'add', onclick: startWizard }, 'Add repo'),
    h('div', { class: 'push' }),
    item({ page: 'activity' }, view.page === 'activity', 'Activity'),
    item({ page: 'trash' }, view.page === 'trash', `Trash (${S.trash.length})`),
    item({ page: 'machine' }, view.page === 'machine', 'Machine settings'));
}

function drawMain() {
  const pages = { repo: repoPage, activity: activityPage, trash: trashPage, machine: machinePage, settings: settingsPage, wizard: wizardPage };
  const m = $('main'), y = m.scrollTop;
  Promise.resolve(pages[view.page]()).then(c => { m.replaceChildren(...[c].flat(9).filter(x => x != null && x !== false)); m.scrollTop = y; }, e => m.replaceChildren(h('p', { class: 'msg error' }, String(e))));
}

// ---- repo ----

function repoPage() {
  const r = S.repos.find(x => x.repo.id === view.id);
  if (!r) return [h('h1', null, 'No repos yet'), h('p', { class: 'msg quiet' }, 'Add a repo to give each agent its own ready-built worktree without copying the whole tree.'),
    h('button', { class: 'main', onclick: startWizard }, 'Add repo')];
  const { repo } = r;
  return [
    h('div', { class: 'head' },
      h('div', null, h('h1', null, repo.name), h('p', { class: 'quiet path' }, repo.path)),
      h('button', { class: 'main', onclick: newWorktree(repo) }, 'New worktree'),
      h('button', { disabled: working.has('f' + repo.id), onclick: fetchRepo(repo), title: r.fetched ? `Last fetched ${age(r.fetched)} ago`.replace('now ago', 'just now') : 'Never fetched' }, working.get('f' + repo.id) || 'Fetch'),
      h('button', { onclick: () => go({ page: 'settings', id: repo.id }) }, 'Settings')),
    r.quota != null && h('div', { class: 'gauge' },
      h('div', { class: 'gauge-words' }, h('span', null, `${size(r.exclusive)} of the ${size(r.quota)} quota used`),
        r.fits != null && r.fits < 100 && h('span', { class: 'quiet' }, `about ${r.fits} more fit`)),
      h('progress', { max: r.quota, value: r.exclusive, class: r.exclusive > .9 * r.quota && 'full', 'aria-label': 'Quota used' })),
    r.worktrees.length ? h('table', null,
      h('thead', null, h('tr', null, h('th', null, 'Worktree'), h('th', { class: 'opt' }, 'Made by'), h('th', { class: 'num' }, 'Own size'), h('th', { class: 'num opt' }, 'Shared'), h('th', { class: 'num' }, 'Active'), h('th', null, ''))),
      h('tbody', null, r.worktrees.map(w => row(w))))
      : h('p', { class: 'empty' }, 'No worktrees. Claude Code makes one with claude --worktree, or use New worktree.'),
    r.strays?.length > 0 && strays(r),
    h('section', null, h('h2', null, 'Goldens'),
      h('p', { class: 'quiet' }, r.fetched ? `Last fetched ${age(r.fetched)} ago.`.replace('now ago', 'just now') : 'Not fetched yet, so how far behind the goldens are is only known from your own pulls.'),
      h('table', null, h('tbody', null, r.goldens.map(g => h('tr', null,
        h('td', { class: 'name' }, g.branch), h('td', { class: 'path' }, g.commit.slice(0, 10)),
        h('td', { class: 'quiet' }, g.state === 'building' ? 'building…' : `built ${age(g.created)} ago`.replace('now ago', 'just now')),
        h('td', { class: g.behind ? 'warning' : 'quiet' }, g.behind == null ? '' : g.behind ? `${g.behind} commit${g.behind > 1 ? 's' : ''} behind` : 'up to date'),
        h('td', { class: 'acts' }, h('button', { class: 'plain', disabled: g.state !== 'ready' || working.has('g' + g.id), onclick: refreshGolden(repo, g),
          title: g.behind ? `${g.branch} has ${g.behind} commit${g.behind > 1 ? 's' : ''} this golden doesn’t` : null }, working.get('g' + g.id) || (g.behind ? `Refresh (${g.behind} behind)` : 'Refresh'))))))),
      !r.goldens.length && h('p', { class: 'quiet' }, 'This repo has no golden yet, so worktrees can’t be made. '),
      h('div', { class: 'buttons' }, h('button', { onclick: addGolden(repo) }, 'Add a golden'))),
  ];
}

function row(w) {
  const busy = working.get(w.id) || (w.state !== 'active' ? w.state + '…' : null);
  return h('tr', null,
    h('td', { class: 'name' }, w.name, w.pinned && h('span', { class: 'quiet' }, ' (pinned)'), w.branch && h('div', { class: 'quiet small' }, w.branch)),
    h('td', { class: 'opt' }, w.creator === 'claude' ? 'Claude' : 'You'),
    h('td', { class: 'num', title: 'What deleting it would free' }, size(w.exclusive)),
    h('td', { class: 'num quiet opt' }, size(w.shared)),
    h('td', { class: 'num' }, age(w.last_activity)),
    h('td', { class: 'acts' }, busy ? h('span', { class: 'quiet' }, busy) : [
      h('button', { class: 'plain', onclick: act(() => invoke('open_worktree', { id: w.id, terminal: false })) }, 'Open'),
      h('button', { class: 'plain opt', onclick: act(() => invoke('open_worktree', { id: w.id, terminal: true })) }, 'Terminal'),
      h('button', { class: 'plain', onclick: act(() => call('pin', { id: w.id, on: !w.pinned })) }, w.pinned ? 'Unpin' : 'Pin'),
      h('button', { class: 'plain bad', onclick: removeWorktree(w), 'aria-label': `Delete ${w.name}` }, 'Delete')]));
}

/** Worktrees git has for the repo that wtm didn't make. */
function strays(r) {
  const n = r.strays.length;
  return h('section', null, h('h2', null, 'Not made by wtm'),
    h('p', { class: 'msg warning' }, `git has ${n === 1 ? 'a worktree' : n + ' worktrees'} for this repo that wtm didn’t make, for example by Claude Code without wtm’s hooks. `
      + `${n === 1 ? 'It is a full checkout, not a clone' : 'They are full checkouts, not clones'}, so ${n === 1 ? 'it takes' : 'each takes'} its whole size, and wtm never removes ${n === 1 ? 'it' : 'them'} by itself.`),
    h('table', null,
      h('thead', null, h('tr', null, h('th', null, 'Folder'), h('th', { class: 'num' }, 'Size'), h('th', null, ''), h('th', null, ''))),
      h('tbody', null, r.strays.map(x => {
        const busy = working.get('s' + x.path);
        return h('tr', null,
          h('td', { class: 'name' }, x.path.split('\\').pop(), h('div', { class: 'quiet small path' }, x.path), h('div', { class: 'quiet small' }, x.branch || 'detached HEAD')),
          h('td', { class: 'num', title: 'What deleting it would free' }, x.exclusive == null ? 'measuring…' : size(x.exclusive)),
          h('td', { class: 'quiet' }, x.dirty ? 'has changes' : ''),
          h('td', { class: 'acts' }, busy ? h('span', { class: 'quiet' }, busy)
            : h('button', { class: 'plain bad', onclick: removeStray(x), 'aria-label': `Delete ${x.path}` }, 'Delete')));
      }))));
}
const removeStray = x => act(async () => {
  if (!await ask(`Delete ${x.path.split('\\').pop()}?`, `${x.path} goes. Programs running in it are stopped. Uncommitted changes are kept in the trash`
    + (x.branch ? `, and the branch ${x.branch} stays in the repo.` : '.'), 'Delete', { bad: true })) return;
  const r = await during('s' + x.path, 'deleting…', () => call('remove_stray', { path: x.path, pid: null }));
  toast(r.archived ? `${r.name} deleted. Its changes are in the trash.` : `${r.name} deleted.`);
});
const fetchRepo = repo => act(async () => {
  const s = await during('f' + repo.id, 'Fetching…', () => call('fetch', { repo: repo.id }));
  const gs = s.repos.find(x => x.repo.id === repo.id)?.goldens.filter(g => g.behind) || [];
  toast(gs.length ? 'Fetched. Behind: ' + gs.map(g => `${g.branch} by ${g.behind}`).join(', ') + '.' : 'Fetched. The goldens are up to date.');
});

/** Show what is happening to one row while the daemon works. */
async function during(id, text, fn) {
  working.set(id, text); drawMain();
  try { return await fn(); } finally { working.delete(id); }
}

const removeWorktree = w => act(async () => {
  if (!await ask(`Delete ${w.name}?`, 'Programs running in it are stopped. Uncommitted changes are kept in the trash, and branches with new commits stay in the repo.', 'Delete', { bad: true })) return;
  const r = await during(w.id, 'deleting…', () => call('remove', { id: w.id, pid: null, why: 'deleted in the app' }));
  toast(r.archived ? `${w.name} deleted. Its changes are in the trash.` : `${w.name} deleted.`);
});
const newWorktree = repo => act(async () => {
  const name = await ask('New worktree', null, 'Create', { input: { label: 'Name (a branch with the same name is created)' } });
  if (!name) return;
  toast(`Creating ${name}…`);
  const t = Date.now();
  const w = await call('create', { repo: repo.id, name, base: null, branch: name, creator: 'manual', session: null, reuse: false });
  toast(`${w.name} is ready after ${((Date.now() - t) / 1000).toFixed(1)} s.`);
  await call('measure');
});
const refreshGolden = (repo, g) => act(async () => {
  const x = await during('g' + g.id, 'refreshing…', () => call('golden_refresh', { repo: repo.id, branch: g.branch }));
  toast(x.note ? `The golden of ${g.branch} is up to date, but its build failed: ${x.note.split('\n')[0]}` : `The golden of ${g.branch} is up to date.`);
});
const addGolden = repo => act(async () => {
  const b = await ask('Add a golden', 'A golden is the checkout that worktrees of a branch are cloned from, build output included. It costs up to one full tree.', 'Add', { input: { label: 'Branch', value: repo.main_branch } });
  if (!b) return;
  toast(`Making the golden of ${b}…`);
  const x = await call('golden_refresh', { repo: repo.id, branch: b });
  toast(x.note ? `The golden of ${b} is ready, but its build failed: ${x.note.split('\n')[0]}` : `The golden of ${b} is ready.`);
});

// ---- settings ----

const lines = t => t.split('\n').map(s => s.trim()).filter(Boolean);
function field(label, el, hint) {
  el.id = 'f-' + label.replace(/\W+/g, '-');
  return [h('label', { class: 'k', for: el.id }, label), h('div', null, el, hint && (hint.nodeType ? hint : h('p', { class: 'hint' }, hint)))];
}
const number = (v, extra) => h('input', { type: 'number', min: '0', step: 'any', value: v ?? '', ...extra });
const numberOf = el => el.value === '' ? null : Number(el.value);

function settingsPage() {
  const r = S.repos.find(x => x.repo.id === view.id);
  if (!r) return h('p', null, 'This repo is gone.');
  const s = r.repo.settings;
  const f = {
    adapter: h('select', null, [['dotnet', '.NET'], ['relocatable', 'None: build output works in any folder']].map(([v, t]) => h('option', { value: v, selected: s.adapter === v }, t))),
    build: h('textarea', { rows: 3, value: s.build.join('\n') }),
    post: h('textarea', { rows: 2, value: s.post_create.join('\n') }),
    exclude: h('textarea', { rows: 3, value: s.exclude.join('\n') }),
    quota: number(s.quota_gb, { required: true, min: '0.001' }), idle: number(s.idle_hours), prio: h('input', { type: 'number', step: '1', value: s.priority }),
  };
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, `${r.repo.name} settings`), h('p', { class: 'quiet' }, 'A .wtm.toml file in the repo overrides these.'))),
    h('form', { onsubmit: e => { e.preventDefault(); save(); } }, h('div', { class: 'form' },
      field('Build adapter', f.adapter, 'Keeps a cloned build valid in its new folder.'),
      field('Build commands', f.build, 'Optional, one per line. Run in each new golden; if one fails, the golden is used anyway. Without them, goldens take the build output your main checkout has.'),
      field('After creating a worktree', f.post, 'One command per line.'),
      field('Leave out of worktrees', f.exclude, 'One file or folder name per line.'),
      field('Quota (GB)', f.quota, 'Space this repo’s worktrees may use for their own files. Above it, the least recently used ones are removed. Goldens aren’t counted.'),
      field('Idle limit (hours)', f.idle, 'Empty uses the machine setting.'),
      field('Priority', f.prio, 'When space is needed, repos with a lower number lose worktrees first.')),
    h('div', { class: 'buttons' }, h('button', { class: 'main' }, 'Save'), h('button', { type: 'button', onclick: () => go({ page: 'repo', id: r.repo.id }) }, 'Cancel'))),
    h('section', null, h('h2', null, 'Stop managing this repo'),
      h('p', { class: 'quiet' }, `Deletes its worktrees and goldens. Uncommitted work goes to the trash, and ${r.repo.path} stays.`),
      h('div', { class: 'buttons' }, h('button', { class: 'bad', onclick: removeRepo(r) }, 'Remove repo')))];
  async function save() {
    try {
      await call('repo_settings', { repo: r.repo.id, settings: { ...s, adapter: f.adapter.value, build: lines(f.build.value), post_create: lines(f.post.value), exclude: lines(f.exclude.value), quota_gb: numberOf(f.quota), idle_hours: numberOf(f.idle), priority: numberOf(f.prio) || 0 } });
      toast('Saved.'); await refresh(); go({ page: 'repo', id: r.repo.id });
    } catch (e) { toast(String(e)); }
  }
}
const removeRepo = r => act(async () => {
  if (!await ask(`Remove ${r.repo.name} from wtm?`, `${r.worktrees.length} worktrees and ${r.goldens.length} goldens are deleted. Uncommitted work goes to the trash.`, 'Remove', { bad: true })) return;
  toast('Removing…');
  const v = await call('repo_remove', { repo: r.repo.id, pid: null });
  toast(`${r.repo.name} removed. ${v.filter(x => x.archived).length} worktrees had changes; they are in the trash.`);
  view = { page: 'repo', id: null };
});

async function machinePage() {
  const c = await call('get_config');
  const on = await invoke('hooks', { install: null }).catch(() => false);
  const start = await invoke('autostart', { on: null }).catch(() => null);
  const d = await call('drive_status').catch(() => null);
  const u = await invoke('update_state', { check: false }).catch(() => null);
  const keys = [['free_floor_gb', 'Keep free (GB)', 'Worktrees are removed when the drive has less than this.'],
    ['idle_hours', 'Idle limit (hours)', 'Unpinned worktrees without activity for this long are removed.'], ['session_grace_minutes', 'After a Claude session ends (minutes)', 'How long its worktree is kept.'],
    ['trash_days', 'Keep trash (days)', 'After this, archived changes are deleted for good.'], ['max_builds', 'Builds at once', 'Shared by all repos.'],
    ...(d ? [['host_floor_gb', 'Shrink the disk file below (GB free)', `When the drive holding ${d.file} has less free, the file is shrunk as soon as nothing uses the Dev Drive.`]] : []),
    ['refresh_after_commits', 'Refresh goldens after (commits)', 'Done while you’re away. 0 turns it off.'],
    ['spare_worktrees', 'Ready-made worktrees', 'Clones of each golden kept ready, so a new worktree takes seconds. 0 turns it off.'],
    ['clone_threads', 'Clone threads', '0 picks one per processor. With a slow virus scanner more can help; run wtm bench to find out.']];
  const f = Object.fromEntries(keys.map(([k]) => [k, number(c[k])]));
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Machine settings'), c.root && h('p', { class: 'quiet path' }, c.root))),
    h('form', { onsubmit: async e => {
      e.preventDefault();
      try { await call('set_config', { config: { ...c, ...Object.fromEntries(keys.map(([k]) => [k, numberOf(f[k]) ?? c[k]])) } }); toast('Saved.'); } catch (x) { toast(String(x)); }
      refresh();
    } }, h('div', { class: 'form' }, keys.map(([k, l, t]) => field(l, f[k], t))), h('div', { class: 'buttons' }, h('button', { class: 'main' }, 'Save'))),
    d && h('section', null, h('h2', null, 'Disk file'),
      h('p', { class: 'quiet' }, `${d.file} takes ${size(d.file_bytes)} for ${size(d.used_bytes)} of data. Its drive has ${size(d.host_free)} free. `
        + (d.can_compact ? 'wtm shrinks it by itself while you’re away, without asking for admin rights.' : 'To let wtm shrink it, run: wtm drive enable-compact')),
      d.can_compact && h('div', { class: 'buttons' }, h('button', { disabled: working.has('disk'), onclick: compact }, working.get('disk') || 'Shrink now'))),
    start != null && h('section', null, h('h2', null, 'Start with Windows'),
      h('p', { class: 'quiet' }, start ? 'On. wtm starts in the tray when you sign in and keeps housekeeping going.' : 'Off. Housekeeping runs only after wtm or Claude Code was used.'),
      h('div', { class: 'buttons' }, h('button', { onclick: async () => { try { await invoke('autostart', { on: !start }); } catch (e) { toast(String(e)); } drawMain(); } }, start ? 'Don’t start with Windows' : 'Start with Windows'))),
    u && h('section', null, h('h2', null, 'Updates'),
      h('p', { class: 'quiet' }, `This is wtm ${u.current}. `
        + (!u.portable ? 'It runs from a build folder, so it doesn’t update itself.'
          : u.latest ? `wtm ${u.latest.version} is available.` : u.error ? `Couldn’t look for updates: ${u.error}` : 'It is the newest one wtm knows of.')),
      u.latest?.notes && h('p', { class: 'quiet small notes' }, u.latest.notes.slice(0, 600)),
      u.portable && h('p', { class: 'quiet' }, c.auto_update ? 'New releases install by themselves while this window is closed.' : 'New releases are only announced.'),
      u.portable && h('div', { class: 'buttons' },
        u.latest ? h('button', { class: 'main', disabled: u.installing, onclick: installUpdate }, u.installing ? 'Updating…' : 'Update and restart')
          : h('button', { disabled: working.has('check'), onclick: async () => { working.set('check', 1); drawMain(); await invoke('update_state', { check: true }).catch(e => toast(String(e))); working.delete('check'); refresh(); drawMain(); } }, working.has('check') ? 'Looking…' : 'Look now'),
        h('button', { onclick: async () => { try { await call('set_config', { config: { ...c, auto_update: !c.auto_update } }); } catch (e) { toast(String(e)); } drawMain(); } },
          c.auto_update ? 'Only announce new releases' : 'Install new releases by themselves'))),
    h('section', null, h('h2', null, 'Claude Code'),
      h('p', { class: 'quiet' }, on ? 'Installed. Claude Code makes and removes its worktrees through wtm.' : 'Not installed. Claude Code makes plain git worktrees.'),
      h('div', { class: 'buttons' }, h('button', { onclick: async () => { try { await invoke('hooks', { install: !on }); } catch (e) { toast(String(e)); } drawMain(); } }, on ? 'Uninstall hooks' : 'Install hooks')))];
}

const compact = act(async () => {
  working.set('disk', 'Shrinking…'); drawMain();
  try { const r = await call('compact'); toast(`The disk file went from ${size(r.before)} to ${size(r.after)}.`); } finally { working.delete('disk'); drawMain(); }
});

// ---- activity ----

const secs = ms => ms < 10000 ? (ms / 1000).toFixed(1) + ' s' : ms < 120000 ? Math.round(ms / 1000) + ' s' : (ms / 60000).toFixed(1) + ' min';
const OPS = { create: 'Create a worktree', remove: 'Delete a worktree', 'remove-stray': 'Delete one wtm didn’t make', golden: 'Build a golden', fetch: 'Fetch' };
let logFilter = 'all';

async function activityPage() {
  const [m, logs] = await Promise.all([call('metrics', { days: 30, recent: 50 }), call('logs', { n: 300 })]);
  const phases = list => list.map(([p, ms]) => `${p} ${secs(ms)}`).join(' · ');
  const shown = logs.filter(l => logFilter === 'all' || (logFilter === 'failed' ? /fail/.test(l.action) : l.action === logFilter));
  const actions = [...new Set(logs.map(l => l.action))].sort();
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Activity'), h('p', { class: 'quiet' }, 'How long things took over the last 30 days, and what wtm did.')),
      h('button', { onclick: drawMain }, 'Reload')),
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
        h('td', { class: 'quiet' }, age(x.time)),
        h('td', { class: 'name' }, `${OPS[x.op] || x.op}: ${x.subject || x.repo}`, h('div', { class: 'quiet small' }, [x.repo, x.ok ? x.detail : null].filter(Boolean).join(' · ')),
          !x.ok && h('div', { class: 'warning small' }, 'Failed: ' + x.detail)),
        h('td', { class: 'num' }, secs(x.ms)),
        h('td', { class: 'quiet small opt' }, phases(x.phases))))))),
    h('section', null, h('h2', null, 'Log'),
      h('div', { class: 'buttons' }, h('select', { 'aria-label': 'Show', onchange: e => { logFilter = e.target.value; drawMain(); } },
        [['all', 'Everything'], ['failed', 'Only failures'], ...actions.map(a => [a, a])].map(([v, t]) => h('option', { value: v, selected: v === logFilter }, t)))),
      shown.length ? h('table', null, h('tbody', null, shown.map(l => h('tr', null,
        h('td', { class: 'quiet' }, age(l.time)), h('td', { class: /fail/.test(l.action) ? 'warning' : 'quiet' }, l.action), h('td', { class: 'path' }, l.detail)))))
        : h('p', { class: 'empty' }, 'Nothing logged.'),
      h('p', { class: 'quiet small' }, 'Errors of the background process are in daemon.log in the wtm folder of your profile (.config\\wtm).'))];
}

// ---- trash ----

function trashPage() {
  const repo = id => S.repos.find(r => r.repo.id === id)?.repo.name;
  return [h('div', { class: 'head' }, h('div', null, h('h1', null, 'Trash'), h('p', { class: 'quiet' }, 'Uncommitted work from deleted worktrees.'))),
    S.trash.length ? h('table', null, h('tbody', null, S.trash.map(t => h('tr', null, h('td', { class: 'name' }, t.name, h('div', { class: 'quiet small' }, repo(t.repo) || 'repo removed')), h('td', { class: 'quiet' }, age(t.created)), h('td', { class: 'path quiet opt' }, t.path),
      h('td', { class: 'acts' }, t.head && repo(t.repo) && h('button', { class: 'plain', disabled: working.has('t' + t.id), onclick: act(async () => {
        const w = await during('t' + t.id, '', () => call('restore', { id: t.id, name: null })); toast(`${w.name} is back.`);
      }) }, 'Restore'))))))
      : h('p', { class: 'empty' }, 'The trash is empty.')];
}

// ---- wizard ----

function startWizard() { wiz = { step: 'pick' }; go({ page: 'wizard' }); }
const wizardGo = o => { Object.assign(wiz, o); if (view.page === 'wizard') drawMain(); };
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
    wizardGo({ step: 'plan', i, c, v, o: { newDrive: !c.root && !pick, root: c.root || (pick ? `${pick.letter}:\\wt` : ''), custom: c.root || null, file: `${host?.letter ?? 'C'}:\\wtm.vhdx`, size: Math.max(60, need), letter: v.letters.includes('W') ? 'W' : v.letters[0] ?? '', fixed: false, goldens: new Set(), migrate: new Set(), quota: '', main: '', idle: c.idle_hours, hooks: true } });
  })();
}
function choices() {
  const { i, o } = wiz;
  return { source: i.path, drive: o.newDrive ? { file: o.file, size_gb: Number(o.size), letter: o.letter.toUpperCase(), fixed: o.fixed } : null, root: o.newDrive ? `${o.letter.toUpperCase()}:\\wt` : o.root, dest: null, goldens: [...o.goldens], migrate: [...o.migrate], quota_gb: o.quota === '' ? null : Number(o.quota), idle_hours: Number(o.idle), install_hooks: o.hooks, main: o.main || null, settings: null };
}

function wizardPage() {
  const w = wiz;
  const title = (t, path) => h('div', { class: 'head' }, h('div', null, h('h1', null, t), path && h('p', { class: 'quiet path' }, path)));
  const note = [w.busy && h('p', { class: 'msg quiet' }, w.busy), w.error && h('p', { class: 'msg error' }, w.error)];
  if (w.step === 'pick') {
    const p = h('input', { type: 'text', size: 50, 'aria-label': 'Repo folder', placeholder: 'C:\\src\\my-repo', value: w.typed || '', oninput: e => { w.typed = e.target.value; } });
    return [title('Add a repo'), h('p', { class: 'msg' }, 'Pick the repo’s folder. wtm looks at it and shows a plan first. Your folder isn’t changed.'),
      h('form', { onsubmit: e => { e.preventDefault(); inspectFolder(p.value.trim()); } }, p, ' ', h('button', { type: 'button', disabled: w.busy, onclick: async () => inspectFolder(await invoke('pick_folder')) }, 'Browse'), ' ', h('button', { class: 'main', disabled: w.busy }, 'Continue')), note];
  }
  if (w.step === 'plan') return [title('Add a repo', w.i.path), checks(w.i), options(), note,
    h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy || w.i.checks.some(c => c.level === 'blocker'), onclick: tryTo('Working out the steps…', async () => wizardGo({ plan: await call('setup_plan', { choices: choices() }), step: 'review' })) }, 'Show the steps'), h('button', { onclick: startWizard }, 'Back'))];
  if (w.step === 'review') return [title('Review the steps'), h('p', { class: 'msg' }, `Your folder ${w.i.path} isn’t changed. The steps need about ${size(w.plan.estimate_bytes)} on the Dev Drive.`),
    stepList(w.plan.steps, true), w.plan.warnings.map(x => h('p', { class: 'msg warning' }, x)), note,
    h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy, onclick: runSetup }, 'Start'), h('button', { onclick: () => wizardGo({ step: 'plan', error: null }) }, 'Back'))];
  if (w.step === 'run') return [title(w.done ? 'Ready' : w.error ? 'Setup stopped' : 'Setting up…'), stepList(w.progress || w.plan.steps, false), note,
    w.done && [h('p', { class: 'msg' }, `Use ${w.plan.dest} from now on. Finish to keep this setup, or undo it to go back to how things were.`),
      h('div', { class: 'buttons' }, h('button', { class: 'main', disabled: w.busy, onclick: finish(false) }, 'Finish'),
        w.plan.dest !== w.i.path && h('button', { disabled: w.busy, onclick: finish(true) }, 'Finish and rename the old folder'), h('button', { class: 'bad', disabled: w.busy, onclick: undo }, 'Undo'))],
    w.error && !w.done && h('div', { class: 'buttons' }, h('button', { class: 'main', onclick: runSetup }, 'Try again'), h('button', { class: 'bad', onclick: undo }, 'Undo'))];
}

const checks = i => h('ul', { class: 'steps' }, i.checks.map(c => h('li', null, h('span', { class: c.level }, { ok: 'OK', warning: 'Note', blocker: 'Problem' }[c.level]), h('div', null, c.name, h('div', { class: 'quiet small' }, c.detail)))));
const stepList = (steps, cmds) => h('ol', { class: 'steps' }, steps.map((s, n) => h('li', null, h('span', { class: cmds ? 'quiet' : s.state }, cmds ? n + 1 : { waiting: '', running: 'Running', done: 'Done', failed: 'Failed' }[s.state]),
  h('div', null, s.title, s.admin && h('span', { class: 'admin' }, '  asks for admin rights'), cmds ? h('pre', null, s.commands.join('\n')) : s.detail && s.state !== 'failed' && h('div', { class: 'quiet small' }, s.detail)))));

function options() {
  const { i, o, c, v } = wiz;
  const quota = number(o.quota, { min: '0.001', oninput: e => { o.quota = e.target.value; o.ownQuota = e.target.value !== ''; say(); } });
  const advice = h('div', { class: 'hint', 'aria-live': 'polite' });
  // What fits depends on the drive and the goldens, so ask again after each of those changes.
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
    if (!a) return advice.replaceChildren('The suggestion appears once the drive above is valid.');
    const n = Math.floor(q / a.rebuilt_bytes);
    advice.replaceChildren(
      h('p', null, `Suggested: ${a.quota_gb} GB. The quota covers what worktrees don’t share with the golden, mostly rebuilt output.`),
      h('p', null, a.rebuilt_bytes ? `A worktree that rebuilds everything takes about ${size(a.rebuilt_bytes)}` + (q && n < 100 ? `, so ${n || 'not even 1'} would fit in this quota.` : '.') : 'This folder has no build output, so the suggestion is a guess. You can change it later in the repo’s settings.'),
      h('p', null, `The copy and the goldens take up to ${size(a.once_bytes)}, once. That leaves ${size(a.room_bytes)} on the drive for its worktrees.`),
      ...(q > a.room_bytes ? [h('p', { class: 'warning' }, 'This is more than the drive has left. Idle worktrees will be removed earlier to keep space free.')] : []));
  }
  const some = i.solutions.length + i.projects.length > 0;
  const group = (label, l) => l.length > 0 && h('optgroup', { label }, l.map(x => h('option', { value: x, selected: x === o.main }, x)));
  const main = some && h('select', { onchange: e => { o.main = e.target.value; } }, h('option', { value: '' }, 'None'), group('Solutions', i.solutions), group('Projects', i.projects));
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
    c.root && S.repos.length ? field('Dev Drive', h('span', { class: 'path' }, o.root), 'All repos use the same wtm folder.') : field('Dev Drive', place(),
      o.newDrive ? 'A virtual disk in one file. Windows asks for admin rights once.' : `${o.root[0].toUpperCase() === i.path[0].toUpperCase() ? 'The repo stays where it is.' : `The repo is copied to ${o.root.replace(/[^\\]+$/, '') + i.path.split('\\').pop()}.`} Goldens and worktrees go in ${o.root}.`),
    o.newDrive && [field('Disk file', text('file', { size: 34 })), field('Size (GB)', num('size'), 'At least 51.'), field('Drive letter', choose(o.letter, v.letters.map(l => [l, `${l}:`]), x => { o.letter = x; later(); })),
      h('div', { class: 'wide' }, flag('fixed', 'Reserve the full size now. Otherwise the file grows as needed, and wtm shrinks it again'))],
    i.long_lived.length > 0 && [h('span', { class: 'k' }, 'Also build a golden for'), h('div', { class: 'checks' }, i.long_lived.map(b => toggle(o.goldens, b, b)), h('p', { class: 'hint' }, 'For branches you often start from. Each costs one full tree.'))],
    i.worktrees.length > 0 && [h('span', { class: 'k' }, 'Bring along worktrees'), h('div', { class: 'checks' }, i.worktrees.map(w => toggle(o.migrate, w.path, `${w.path}${w.dirty ? ' (has changes)' : ''}`)), h('p', { class: 'hint' }, 'They are copied. The originals stay.'))],
    some && field('Main solution or project', main, 'Optional. Pick the one you build most, and new worktrees don’t have to compile it again. It is built once now; if that fails, setup goes on. Either way worktrees start with the build output this folder has.'),
    field('Quota (GB)', quota, advice), field('Idle limit (hours)', num('idle')),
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
  await refresh(); go({ page: 'repo', id: wiz.i.id });
});
const undo = tryTo('Undoing…', async () => {
  const r = await call('setup_undo', { source: wiz.i.path });
  toast(['Undone.', ...r].join('\n')); await refresh(); go({ page: 'repo', id: null });
});

refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 5000);
