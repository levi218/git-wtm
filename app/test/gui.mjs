// Drives the real tray app (wtm-tray.exe) through WebView2's debugging port, checks every result
// with wtm.exe, and saves screenshots. Run: . .tools/env.sh; node app/test/gui.mjs
import { spawn, spawnSync, execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import assert from 'node:assert/strict';

const top = path.resolve(import.meta.dirname, '../..');
const bin = path.join(top, 'target', process.env.WTM_PROFILE || 'debug');
const base = path.join(process.env.WTM_TEST_ROOT || 'W:\\t', 'gui');      // on the Dev Drive
const tmp = path.join(os.tmpdir(), 'wtm-tests', 'gui');                     // home + source, off it
const src = path.join(tmp, 'src', 'shop'), home = path.join(tmp, 'home');
const shots = path.join(top, 'app', 'test', 'shots');
const disk = process.env.WTM_TEST_DISK || 'D:\\WTM\\testdrive\\wtm-test.vhdx';
const port = 9333;
assert(fs.statSync(disk).size + 400 * 2 ** 20 < 12 * 2 ** 30, 'disk budget: the test disk is too full');

const env = { ...process.env, WTM_HOME: home, WTM_CLAUDE_SETTINGS: path.join(home, 'claude-settings.json'), WTM_EXE: path.join(bin, 'wtm.exe'), WTM_GH: path.join(home, 'gh.cmd'),
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`, WEBVIEW2_USER_DATA_FOLDER: path.join(tmp, 'webview') };
const wtm = (...a) => { const r = spawnSync(path.join(bin, 'wtm.exe'), a, { env, encoding: 'utf8' }); if (r.status) throw new Error(`wtm ${a}: ${r.stderr}`); return r.stdout.trim(); };
const status = () => JSON.parse(wtm('--json', 'status'));
const git = (d, ...a) => execFileSync('git', ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'core.autocrlf=false', ...a], { cwd: d, encoding: 'utf8' }).trim();
const sleep = ms => new Promise(r => setTimeout(r, ms));
const rm = d => fs.rmSync(d, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });

function solution(dir, n) {
  const w = (p, s) => { p = path.join(dir, p); fs.mkdirSync(path.dirname(p), { recursive: true }); fs.writeFileSync(p, s); };
  const kind = '{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}';
  let sln = 'Microsoft Visual Studio Solution File, Format Version 12.00\n', cfg = '';
  for (let i = 0; i < n; i++) {
    const p = 'Shop.Part' + String(i).padStart(2, '0'), up = 'Shop.Part' + String(i >> 1).padStart(2, '0');
    w(`src/${p}/${p}.csproj`, `<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><TargetFramework>net9.0</TargetFramework></PropertyGroup>${i ? `<ItemGroup><ProjectReference Include="../${up}/${up}.csproj"/></ItemGroup>` : ''}</Project>\n`);
    for (let f = 0; f < 10; f++) w(`src/${p}/C${f}.cs`, `namespace ${p};\npublic class C${f} {\n${Array.from({ length: 30 }, (_, m) => `  public int M${m}(int x) => x * ${m + i};\n`).join('')}}\n`);
    const u = `{${(i + 1).toString(16).toUpperCase().padStart(8, '0')}-0000-0000-0000-000000000000}`;
    sln += `Project("${kind}") = "${p}", "src\\${p}\\${p}.csproj", "${u}"\nEndProject\n`;
    cfg += `\t\t${u}.Debug|Any CPU.ActiveCfg = Debug|Any CPU\n\t\t${u}.Debug|Any CPU.Build.0 = Debug|Any CPU\n`;
  }
  w('Shop.sln', `${sln}Global\n\tGlobalSection(SolutionConfigurationPlatforms) = preSolution\n\t\tDebug|Any CPU = Debug|Any CPU\n\tEndGlobalSection\n\tGlobalSection(ProjectConfigurationPlatforms) = postSolution\n${cfg}\tEndGlobalSection\nEndGlobal\n`);
  w('.gitignore', 'bin/\nobj/\n');
  git(dir, 'init', '-q', '-b', 'main'); git(dir, 'add', '-A'); git(dir, 'commit', '-qm', 'first');
}

// ---- page driver ----
let ws, id = 0; const wait = new Map(), errors = [];
const send = (method, params = {}) => new Promise((ok, no) => { wait.set(++id, { ok, no }); ws.send(JSON.stringify({ id, method, params })); });
async function js(expr) {
  const r = await send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description || r.exceptionDetails.text);
  return r.result.value;
}
async function until(what, expr, ms = 20000) {
  const t = Date.now();
  for (;;) { const v = await js(expr); if (v) return v; if (Date.now() - t > ms) { await shot('failed'); throw new Error(`timed out: ${what}\n${await js('document.body.innerText')}`); } await sleep(100); }
}
const has = (s, ms) => until(`text "${s}"`, `document.body.innerText.includes(${JSON.stringify(s)})`, ms);
/** Click with a real mouse event at the element's position, so hidden or covered buttons fail. */
async function click(label, scope = 'document') {
  const find = `[...${scope}.querySelectorAll('button, label')].find(b => (b.innerText.trim() === ${JSON.stringify(label)} || b.getAttribute('aria-label') === ${JSON.stringify(label)}) && !b.disabled)`;
  await until(`button ${label}`, `!!(${find})`);
  const p = await js(`(() => { const b = ${find}; b.scrollIntoView({ block: 'center' }); const r = b.getBoundingClientRect(); const x = r.x + Math.min(r.width / 2, 12), y = r.y + r.height / 2; return { x, y, hit: b.contains(document.elementFromPoint(x, y)) }; })()`);
  assert(p.hit, `${label} is covered`);
  for (const type of ['mousePressed', 'mouseReleased']) await send('Input.dispatchMouseEvent', { type, x: p.x, y: p.y, button: 'left', clickCount: 1 });
}
async function fill(sel, text) {
  await js(`(() => { const e = document.querySelector(${JSON.stringify(sel)}); e.focus(); e.select(); })()`);
  await send('Input.insertText', { text });
}
async function shot(name) {
  await sleep(150);
  const r = await send('Page.captureScreenshot', { format: 'png' });
  fs.writeFileSync(path.join(shots, name + '.png'), Buffer.from(r.data, 'base64'));
}
const row = name => `[...document.querySelectorAll('tr')].find(r => r.innerText.startsWith(${JSON.stringify(name)}))`;
let n = 0; const took = {};
async function step(name, fn) { const t = Date.now(); await fn(); took[name] = (Date.now() - t) / 1000; console.log(`ok ${++n} ${name} (${took[name].toFixed(1)} s)`); }

// ---- run ----
try { wtm('daemon', 'stop'); } catch {}
rm(base); rm(tmp); fs.mkdirSync(shots, { recursive: true }); fs.mkdirSync(base, { recursive: true }); fs.mkdirSync(home, { recursive: true });
solution(src, 12);
fs.mkdirSync(path.join(src, 'src', 'Shop.Part00', 'bin'), { recursive: true });
fs.writeFileSync(path.join(src, 'src', 'Shop.Part00', 'bin', 'Shop.Part00.dll'), Buffer.alloc(3 << 20, 1));
git(src, 'worktree', 'add', '-q', '-b', 'feature/checkout', path.join(tmp, 'src', 'shop-checkout'));
fs.writeFileSync(path.join(tmp, 'src', 'shop-checkout', 'notes.txt'), 'not committed\n');
// An old repo: a branch whose commit is gone, as happens after years of gc. git fsck fails on it,
// and setup repairs the copy on its own.
fs.writeFileSync(path.join(src, '.git', 'refs', 'heads', 'old-experiment'), '1234567890123456789012345678901234567890\n');
const before = git(src, 'status', '--porcelain') + fs.readFileSync(path.join(src, '.git', 'config'), 'utf8');
fs.writeFileSync(path.join(home, 'config.toml'), `disk_file = '${disk}'\ngc_interval_seconds = 5\n`);

const started = Date.now();
const app = spawn(path.join(bin, 'wtm-tray.exe'), [], { env, stdio: 'ignore' });
let code = 1;
try {
  let page;
  while (!page) { assert(Date.now() - started < 60000, 'the window did not open'); await sleep(200); page = await fetch(`http://127.0.0.1:${port}/json`).then(r => r.json()).then(l => l.find(p => p.type === 'page' && p.url.includes('tauri'))).catch(() => null); }
  ws = new WebSocket(page.webSocketDebuggerUrl);
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
  ws.onmessage = m => {
    const d = JSON.parse(m.data);
    if (d.id) { const w = wait.get(d.id); wait.delete(d.id); d.error ? w.no(new Error(d.error.message)) : w.ok(d.result); }
    else if (d.method === 'Runtime.exceptionThrown') errors.push(d.params.exceptionDetails.exception?.description);
    else if (d.method === 'Log.entryAdded' && d.params.entry.level === 'error') errors.push(d.params.entry.text);
  };
  await send('Runtime.enable'); await send('Log.enable'); await send('Page.enable');
  await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: 'light' }] });
  await send('Emulation.setDeviceMetricsOverride', { width: 1080, height: 720, deviceScaleFactor: 2, mobile: false });

  await step('start with nothing set up', async () => { await has('No repos yet'); await shot('01-empty'); });
  await step('a wrong folder gives a clear message', async () => {
    await click('Add repo', 'document.querySelector("#side")'); await has('Pick the repo');
    await fill('input[type=text]', tmp); await click('Continue'); await until('an error', `!!document.querySelector('.msg.error')`);
  });
  await step('wizard: inspect', async () => {
    await fill('input[type=text]', src); await shot('02-pick'); await click('Continue'); await has('Options'); await has('Bring along worktrees');
    const pick = v => js(`{ const s = document.querySelector('#f-Dev-Drive'); s.value = ${JSON.stringify(v)}; s.dispatchEvent(new Event('change')); }`);
    const letter = base[0].toUpperCase();
    assert.match(await js(`document.querySelector('#f-Dev-Drive').innerText`), new RegExp(`${letter}: Dev Drive, .* free`));
    await pick('new'); await until('letters', `!!document.querySelector('#f-Drive-letter')`);
    assert(!(await js(`document.querySelector('#f-Drive-letter').innerText`)).includes(`${letter}:`), 'a letter in use is not offered');
    await js(`document.querySelector('#f-Dev-Drive').scrollIntoView({ block: 'center' })`); await sleep(500); await shot('03c-new-drive');
    await pick(`${letter}:\\wt`); await until('back to the drive', `!document.querySelector('#f-Drive-letter')`);
    // The folder dialog is Windows' own, so put in what it would return.
    await js(`Object.assign(wiz.o, { custom: ${JSON.stringify(path.join(base, 'wt'))}, root: ${JSON.stringify(path.join(base, 'wt'))} }); drawMain()`); await until('own folder', `document.querySelector('#f-Dev-Drive').value.endsWith('gui\\\\wt')`);
    await js(`[...document.querySelectorAll('.checks label')].find(l => l.innerText.includes('shop-checkout')).querySelector('input').click()`);
    await has('Suggested: 10 GB'); await has('Add a repo');
    assert.equal(await js(`document.querySelector('#f-Worktree-space-limit-GB-').value`), '10');
    await fill('#f-Worktree-space-limit-GB-', '9000'); await has('more than the drive has left');
    await fill('#f-Worktree-space-limit-GB-', '12'); await js(`document.querySelector('#f-Worktree-space-limit-GB-').scrollIntoView({ block: 'center' })`); await shot('03b-quota');
    await js(`document.querySelector('#main').scrollTop = 0`); await shot('03-inspect');
  });
  // Output the checkout already has. Nothing is built unless asked for.
  await step('wizard: a main solution is optional', async () => {
    const main = '#f-Main-solution-or-project', set = v => js(`{ const s = document.querySelector('${main}'); s.value = '${v}'; s.dispatchEvent(new Event('change')); }`);
    assert.equal(await js(`document.querySelector('${main}').value`), '');
    await set('Shop.sln'); await click('Show the steps'); await has('dotnet build "Shop.sln"'); await has('setup goes on if this fails');
    await click('Back'); await set(''); await js(`document.querySelector('${main}').scrollIntoView({ block: 'center' })`); await shot('03d-main');
  });
  await step('wizard: review shows the commands', async () => {
    await click('Show the steps'); await has('Review the steps'); await shot('04-review');
    assert(!fs.existsSync(path.join(base, 'shop')), 'nothing may happen before Start');
  });
  await step('wizard: run', async () => {
    await click('Start'); await until('a running step', `!!document.querySelector('.steps .st.running')`, 20000); await sleep(1500); await shot('05-running');
    // The setup can't be left until Finish or Undo: every button in the side bar is off.
    const sideOff = `[...document.querySelectorAll('#side button')].every(b => b.disabled)`;
    assert(await js(sideOff), 'the side bar is locked while setup runs');
    await has('Finish to keep this setup', 400000); await shot('06-done');
    // The repair shows as its own row right below the copy, and says what it dropped.
    const rows = await js(`[...document.querySelectorAll('.steps > li')].map(li => [li.className, li.innerText])`);
    const at = rows.findIndex(([c]) => c.includes('sub'));
    assert(at > 0 && rows[at - 1][1].startsWith('Copy the repo'), `the repair row is below the copy: ${JSON.stringify(rows)}`);
    assert.match(rows[at][1], /Repair git’s data in the copy|Repair git's data in the copy/); assert.match(rows[at][1], /dropped old-experiment/);
    assert.match(rows[at][0], /done/);
    await js(`document.querySelectorAll('.steps > li')[${at}].scrollIntoView({ block: 'center' })`); await sleep(300); await shot('06b-repair');
    await js(`document.querySelector('#main').scrollTop = 0`);
    assert(await js(sideOff), 'the side bar stays locked until Finish or Undo');
    assert(fs.existsSync(env.WTM_CLAUDE_SETTINGS), 'hooks are installed');
    assert.equal(git(src, 'status', '--porcelain') + fs.readFileSync(path.join(src, '.git', 'config'), 'utf8'), before, 'the original folder is unchanged');
  });
  await step('wizard: finish', async () => { await click('Finish'); await until('the New worktree button', `!!document.querySelector('[aria-label="New worktree"]')`);
    assert(!(await js(`[...document.querySelectorAll('#side button')].some(b => b.disabled)`)), 'Finish unlocks the side bar'); await has('feature/checkout'); assert.equal(status().repos.length, 1); assert.equal(status().repos[0].repo.settings.quota_gb, 12); });
  let dialogShot = false;
  const add = async name => { await click('New worktree'); await fill('#ask', name); if (!dialogShot) { dialogShot = true; await shot('08b-new-worktree'); } await click('Create', 'document.querySelector("dialog")'); await has(`${name} is ready after`, 120000); return js(`document.querySelector('#toast').innerText`); };
  await step('create worktrees', async () => {
    for (const x of ['fix-login', 'dark-mode', 'faster-search']) console.log('   ' + await add(x));
    assert.equal(await js(`$('toast').className`), 'ok', 'a done note is marked as done');
    const w = status().repos[0].worktrees.find(w => w.name === 'fix-login');
    assert.equal(fs.statSync(path.join(w.path, 'src', 'Shop.Part00', 'bin', 'Shop.Part00.dll')).size, 3 << 20, 'the build output came along');
    assert.equal(git(w.path, 'branch', '--show-current'), 'fix-login');
    fs.writeFileSync(path.join(w.path, 'src', 'Shop.Part03', 'C1.cs'), 'namespace X; public class Y {}\n');
    fs.writeFileSync(path.join(status().repos[0].worktrees.find(w => w.name === 'dark-mode').path, 'theme.bin'), Buffer.alloc(40 << 20, 7));
    // Stands in for the GitHub CLI: `gh pr list --json` output.
    fs.writeFileSync(path.join(home, 'gh.cmd'), '@echo [{"number":7,"state":"OPEN","isDraft":true,"url":"https://github.com/o/shop/pull/7","headRefName":"fix-login"},'
      + '{"number":5,"state":"MERGED","isDraft":false,"url":"https://github.com/o/shop/pull/5","headRefName":"faster-search"}]\r\n');
    wtm('status'); await js(`call('measure').then(refresh)`);
  });
  await step('status tells what keeps a worktree', async () => {
    const marks = n => js(`[...${row(n)}.querySelectorAll('td.health [aria-label]')].map(e => e.getAttribute('aria-label'))`);
    await until('status column', `!!${row('faster-search')}.querySelector('td.health [aria-label="Merged, safe to delete"]')`);
    assert.deepEqual(await marks('fix-login'), ['Uncommitted changes', 'PR #7, draft']);
    assert.deepEqual(await marks('faster-search'), ['Merged, safe to delete', 'PR #5, merged']);
    const p = await js(`(() => { const r = ${row('fix-login')}.querySelector('td.health [aria-label="Uncommitted changes"]').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); await sleep(600); await shot('07k-status-tip');
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 5, y: 5 });
    const h = status().repos[0].worktrees.find(w => w.name === 'fix-login').health;
    assert.deepEqual(h.blockers, ['it has uncommitted changes', 'PR #7 is a draft']);
  });
  await step('sort the worktrees', async () => {
    const list = `[...document.querySelectorAll('tr[data-name]')].map(r => r.dataset.name).join(' ')`;
    const order = want => until(`order ${want}`, `${list} === ${JSON.stringify(want)}`, 5000);
    const made = await js(list), abc = made.split(' ').sort().join(' ');
    const big = made.split(' ').filter(n => n !== 'dark-mode');
    await until('sizes', `${row('dark-mode')}?.innerText.includes('MB')`);
    await click('Sort by worktree'); await order(abc);
    assert.equal(await js(`(t => t.querySelector('button').getAttribute('aria-label') + ' ' + t.querySelector('.arrow').textContent)(document.querySelector('th[aria-sort="ascending"]'))`), 'Sort by worktree ↑');
    await click('Sort by worktree'); await order(abc.split(' ').reverse().join(' '));
    await click('Sort by worktree'); await order(made);
    await click('Sort by own size'); await until('the largest first', `${list}.startsWith('dark-mode ')`, 5000);
    await shot('07h-sorted');
    await js('location.reload()'); await until('the choice is kept', `${list}.startsWith('dark-mode ') && document.querySelector('th[aria-sort="descending"] button')?.getAttribute('aria-label') === 'Sort by own size'`);
    assert(big.length === made.split(' ').length - 1);
    await click('Sort by own size'); await until('the smallest first', `${list}.endsWith(' dark-mode')`, 5000);
    await click('Sort by own size'); await order(made);
  });
  await step('worktrees from Claude Code show their session', async () => {
    const hook = (event, v) => { const r = spawnSync(path.join(bin, 'wtm.exe'), ['hook', 'claude', event], { env, input: JSON.stringify(v), encoding: 'utf8' }); if (r.status) throw new Error(`hook ${event}: ${r.stderr}`); return r.stdout.trim(); };
    const repo = status().repos[0].repo.path;
    hook('create', { session_id: 's-auth', cwd: repo, name: 'claude-auth', hook_event_name: 'WorktreeCreate' });
    const docs = hook('create', { session_id: 's-docs', cwd: repo, name: 'claude-docs', hook_event_name: 'WorktreeCreate' });
    hook('session-end', { session_id: 's-docs', cwd: docs, reason: 'prompt_input_exit', hook_event_name: 'SessionEnd' });
    await js('refresh()'); await has('claude-auth'); await has('claude-docs');
    await until('session marks', `!!${row('claude-auth')}?.querySelector('.session.live') && !!${row('claude-docs')}?.querySelector('.session:not(.live)')`);
    assert(!(await js(`!!${row('fix-login')}.querySelector('.session')`)), 'only worktrees from Claude Code have a session mark');
    assert.match(await js(`${row('claude-docs')}.querySelector('.session').dataset.tip`), /ended .* stays until it is idle, merged or deleted/);
    const p = await js(`(() => { const r = ${row('claude-docs')}.querySelector('.session').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); await sleep(600); await shot('07l-session-tip');
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 5, y: 5 });
  });
  await step('pin', async () => {
    await click('Pin faster-search'); await until('pinned mark', `!!${row('faster-search')}.querySelector('.pinned')`); await sleep(300); await shot('07-repo');
    assert(status().repos[0].worktrees.find(w => w.name === 'faster-search').pinned);
  });
  await step('icons explain themselves; errors show as red notes', async () => {
    const p = await js(`(() => { const r = document.querySelector('[aria-label="Delete fix-login"]').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
    await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); await sleep(600);
    assert.equal(await js(`getComputedStyle(document.querySelector('[aria-label="Delete fix-login"]'), '::after').display`), 'block', 'the tooltip shows on hover');
    await shot('07e-tooltip'); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 5, y: 5 });
    await click('New worktree'); await fill('#ask', 'fix-login'); await click('Create', 'document.querySelector("dialog")');
    await until('an error note', `$('toast').className === 'error' && $('toast').innerText.length > 0`, 30000); await shot('07f-error');
    await js(`$('toast').textContent = ''`);
  });
  await step('strays and fetch', async () => {
    const repo = status().repos[0].repo.path, up = path.join(tmp, 'upstream'), stray = path.join(repo, '.claude', 'worktrees', 'quick-fix');
    // What Claude Code makes without wtm's hooks: a plain checkout.
    git(repo, 'worktree', 'add', '-q', '-b', 'worktree-quick-fix', stray);
    fs.writeFileSync(path.join(stray, 'scratch.txt'), 'not committed\n');
    git(tmp, 'clone', '-q', repo, up);
    for (const i of [1, 2, 3]) { fs.writeFileSync(path.join(up, `up${i}.txt`), 'x'); git(up, 'add', '-A'); git(up, 'commit', '-qm', `upstream ${i}`); }
    git(repo, 'remote', 'add', 'origin', up);
    await has('Not managed by Worktree Manager'); await has('quick-fix');
    await has('has changes', 30000);                                     // measured by the background loop
    await until('the repo list marks the stray', `!!document.querySelector('#side .stray-mark')`, 30000);
    assert(!(await js(`$('top').innerText.includes('didn')`)), 'the stray warning is in the repo list, not the top bar');
    { const p = await js(`(() => { const r = document.querySelector('#side .stray-mark').getBoundingClientRect(); return { x: r.x + r.width / 2, y: r.y + r.height / 2 }; })()`);
      await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: p.x, y: p.y }); await sleep(600); await shot('07g-stray-mark'); await send('Input.dispatchMouseEvent', { type: 'mouseMoved', x: 5, y: 5 }); }
    await click('Fetch'); await has('Fetched. Behind: main by 3', 60000); await shot('07i-info-toast'); await has('3 commits behind');
    assert.equal(status().repos[0].goldens[0].behind, 3);
    await js(`$('toast').textContent = ''; document.querySelector('#main').scrollTop = 0`); await shot('07b-strays-fetch');
    await js(`[...document.querySelectorAll('h2')].find(e => e.innerText.trim() === 'Base checkouts').scrollIntoView({ block: 'center' })`); await shot('07d-behind');
    await click('Add a base checkout'); await has('Add a base checkout'); await shot('07j-add-base'); await click('Cancel', 'document.querySelector("dialog")'); await sleep(300);
    await click(`Delete ${stray}`); await has('Delete quick-fix?'); await shot('07c-delete-stray');
    await click('Delete', 'document.querySelector("dialog")'); await has('quick-fix deleted. Its changes are in the archive', 60000);
    assert(!fs.existsSync(stray)); assert.equal(status().repos[0].strays.length, 0);
    git(repo, 'remote', 'remove', 'origin');
  });
  await step('activity', async () => {
    await click('Activity'); await has('Create a worktree'); await has('Median per step: prepare'); await shot('14-activity');
    await js(`document.querySelector('select[aria-label=Show]').value = 'failed'; document.querySelector('select[aria-label=Show]').dispatchEvent(new Event('change'))`);
    await has('Nothing logged.');
    await js(`logFilter = 'all'; $('toast').textContent = ''; go({ page: 'repo', id: S.repos[0].repo.id })`);
  });
  await step('cancel keeps, delete removes', async () => {
    await click('Delete fix-login'); await has('Delete fix-login?'); await shot('08-delete'); await click('Cancel', 'document.querySelector("dialog")'); await sleep(300);
    assert(status().repos[0].worktrees.some(w => w.name === 'fix-login'));
    await click('Delete fix-login'); await click('Delete', 'document.querySelector("dialog")'); await has('Its changes are in the archive', 60000);
    assert(!status().repos[0].worktrees.some(w => w.name === 'fix-login'));
  });
  await step('restore from the trash', async () => {
    await click('Archive (2)'); await has('Uncommitted work from deleted'); await shot('09-trash'); await click('Restore fix-login'); await has('fix-login is back', 60000);
    const w = status().repos[0].worktrees.find(w => w.name === 'fix-login');
    assert.match(fs.readFileSync(path.join(w.path, 'src', 'Shop.Part03', 'C1.cs'), 'utf8'), /class Y/);
  });
  await step('repo settings', async () => {
    await js(`go({ page: 'repo', id: S.repos[0].repo.id })`); await click('Repo settings'); await fill('#f-Worktree-space-limit-GB-', '7'); await shot('10-settings'); await click('Save'); await has('Saved.');
    assert.equal(status().repos[0].repo.settings.quota_gb, 7);
  });
  await step('machine settings and hooks', async () => {
    await click('Settings'); await has('Disk file');
    assert.equal(await js(`document.querySelector('#f-Delete-when-an-agent-session-ends').checked`), false, 'off by default');
    await js(`[...document.querySelectorAll('h3')].find(e => e.innerText.trim() === 'Cleanup').scrollIntoView({ block: 'start' })`); await shot('11d-cleanup');
    await click('Delete when an agent session ends');
    await fill('#f-Idle-limit-hours-', '36'); await fill('#f-Away-after-minutes-', '12'); await click('Save'); await sleep(500); await shot('11-machine');
    assert.match(fs.readFileSync(path.join(home, 'config.toml'), 'utf8'), /idle_hours = 36/);
    assert.match(fs.readFileSync(path.join(home, 'config.toml'), 'utf8'), /away_minutes = 12/);
    assert.match(fs.readFileSync(path.join(home, 'config.toml'), 'utf8'), /remove_after_session = true/);
    await fill('#f-New-size-GB-', '10'); await has('It can only grow'); await fill('#f-New-size-GB-', '80'); await has('grows only as data is written');
    await js(`document.querySelector('#f-New-size-GB-').scrollIntoView({ block: 'center' })`); await shot('11b-drive');
    await click('Resize'); await has('Resize the Dev Drive to 80 GB?'); await shot('11c-resize-confirm'); await click('Cancel', 'document.querySelector("dialog")'); await sleep(300);
    await click('Uninstall hooks'); await has('Hooks not installed'); await click('Install hooks'); await has('Hooks installed.');
    if (await js(`!!document.body.innerText.includes('Off. Cleanup runs')`)) { // leave a real entry alone
      await click('Start with Windows'); await has('On. Worktree Manager starts in the tray'); await click('Don’t start with Windows'); await has('Off. Cleanup runs');
    }
  });
  await step('clean up: plan, then nothing to do', async () => { await js(`go({ page: 'machine' })`); await click('Delete idle worktrees'); await has('Nothing to delete'); await shot('16-nothing-to-delete');
    // Back to the repo, where the steps after this one start.
    await js(`go({ page: 'repo', id: S.repos[0].repo.id })`); await until('the New worktree button', `!!document.querySelector('[aria-label="New worktree"]')`); });
  await step('dark and narrow', async () => {
    await send('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: 'dark' }] }); await sleep(8200); await shot('12-dark');
    await send('Emulation.setDeviceMetricsOverride', { width: 760, height: 480, deviceScaleFactor: 1, mobile: false }); await sleep(200);
    assert(await js(`document.documentElement.scrollWidth <= innerWidth && document.querySelector('#main').scrollWidth <= document.querySelector('#main').clientWidth + 1`), 'nothing is cut off at the smallest size');
    await shot('13-narrow');
    await send('Emulation.setDeviceMetricsOverride', { width: 1080, height: 720, deviceScaleFactor: 2, mobile: false });
  });
  await step('the tray keeps the daemon alive', async () => { wtm('daemon', 'stop'); await sleep(1000); await until('the New worktree button', `!!document.querySelector('[aria-label="New worktree"]')`); await until('daemon back', `call('ping').then(() => true, () => false)`); });
  await step('a second start only shows the first window', async () => {
    const t = Date.now(), r = spawnSync(path.join(bin, 'wtm-tray.exe'), [], { env, timeout: 15000 });
    assert.equal(r.status, 0, 'the second copy should have ended'); assert(Date.now() - t < 15000); assert.equal(app.exitCode, null);
  });
  await step('remove the repo', async () => {
    await js(`go({ page: 'settings', id: S.repos[0].repo.id })`); await click('Remove repo'); await has('Remove shop from Worktree Manager?'); await shot('17-remove-repo'); await click('Remove', 'document.querySelector("dialog")'); await has('No repos yet', 120000);
    assert.equal(status().repos.length, 0); assert(fs.existsSync(path.join(base, 'shop', '.git')), 'the checkout stays');
  });
  assert.deepEqual(errors, [], 'no errors in the page');
  const mem = spawnSync('powershell', ['-NoProfile', '-Command', `(Get-Process -Id ${app.pid}).WorkingSet64/1MB; (Get-Process wtm | measure WorkingSet64 -Sum).Sum/1MB`], { encoding: 'utf8' }).stdout.trim().split(/\s+/).map(x => Math.round(x));
  console.log('MEMORY tray process and daemon, MB:', mem.join(' '));
  fs.writeFileSync(path.join(shots, 'times.json'), JSON.stringify({ took, mem }, null, 1));
  console.log(`${n} steps passed`); code = 0;
} catch (e) { console.error(e.message, errors); } finally {
  app.kill(); await sleep(500); try { wtm('daemon', 'stop'); } catch {}
  await sleep(500); if (!code) { rm(base); rm(tmp); }
}
process.exit(code);
