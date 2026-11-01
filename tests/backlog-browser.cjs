// Real-Chrome test of Continue watching (whole card plays, short progress registers, hide and restore, two seasons),
// previous/next episode buttons, Space and auto-hide with Settings open, the sync pill and the auto-sort switch.
// Needs the Node `playwright` package and ffmpeg.
const assert = require('node:assert/strict'), { chromium } = require('playwright'), fs = require('node:fs'), os = require('node:os'), path = require('node:path'), net = require('node:net'), { spawn, execFileSync } = require('node:child_process');
const PASSWORD = 'backlog password 12345';
(async () => {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'plexv2-backlog-')), data = path.join(tmp, 'data'), media = path.join(tmp, 'media', 'Test Show');
  fs.mkdirSync(data); fs.mkdirSync(media, { recursive: true });
  for (const name of ['Test.Show.S01E01.mp4', 'Test.Show.S01E02.mp4', 'Test.Show.S02E01.mp4']) execFileSync('ffmpeg', ['-v', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=320x180:rate=10:duration=60', '-f', 'lavfi', '-i', 'sine=frequency=330:duration=60', '-c:v', 'libx264', '-preset', 'ultrafast', '-pix_fmt', 'yuv420p', '-c:a', 'aac', '-shortest', path.join(media, name)]);
  const port = await new Promise(r => { const s = net.createServer(); s.listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => r(p)); }); });
  const binary = process.env.PLEXV2_TEST_BINARY || path.resolve('target/release/smart-media-scanner');
  const server = spawn(binary, [], { env: { ...process.env, SMART_MEDIA_DATA: data, SMART_MEDIA_HOST: '127.0.0.1', SMART_MEDIA_PORT: String(port), TMDB_TOKEN: '', SMART_MEDIA_COOKIE_SECURE: '0', SMART_MEDIA_TELEMETRY: 'off' }, stdio: 'ignore' });
  const url = 'http://127.0.0.1:' + port; let browser;
  try {
    for (let i = 0; i < 150; i++) { try { await fetch(url + '/api/auth/setup-status'); break; } catch { await new Promise(r => setTimeout(r, 100)); } }
    browser = await chromium.launch({ channel: 'chrome', headless: true });
    const errors = [], page = await (await browser.newContext({ viewport: { width: 1280, height: 800 } })).newPage();
    page.on('pageerror', e => errors.push(e.message));
    await page.goto(url);
    await page.locator('#email').fill('owner@example.test'); await page.locator('#password').fill(PASSWORD); await page.locator('#confirm').fill(PASSWORD); await page.locator('form button').click();
    await page.locator('.sg').waitFor();
    await page.evaluate(() => post('/api/owner/settings', { key: 'setup_guide', value: 'done' }));
    await page.reload(); await page.locator('#account-controls .profile-trigger').waitFor();
    await page.evaluate(async root => { await post('/api/scan', { roots: [root], full_scan: true }); while ((await api('/api/status')).running) await new Promise(r => setTimeout(r, 200)); await refreshFiles(); }, path.join(tmp, 'media'));
    const paths = await page.evaluate(() => files.map(f => f.path).sort());
    assert.equal(paths.length, 3);
    const [e1, e2, s2] = paths;

    // 1. Four seconds of progress is enough to register an episode (an episode opened by "next" and closed soon after).
    await page.evaluate(async ([a, b]) => { await post('/api/playback/progress', { path: a, position: 4, duration: 60, completed: false }); await post('/api/playback/progress', { path: b, position: 20, duration: 60, completed: false }); }, [e1, s2]);
    await page.reload(); await page.locator('.resume-card').first().waitFor();
    assert.equal(await page.locator('.resume-card').count(), 2, 'both seasons of the same show are listed');

    // Without network matching, give the three files one show so episode navigation can be tested.
    await page.evaluate(() => { for (const f of files) { const m = f.path.match(/S(\d\d)E(\d\d)/); f.result = { ...f.result, kind: 'tv', provider: 'tvmaze', provider_id: 999, season: Number(m[1]), episodes: [Number(m[2])], confidence: 100, requires_review: false, explanation: '', title: 'Test Show' }; } loadContinueWatching(); });
    await page.waitForFunction(() => document.querySelectorAll('.resume-card').length === 2);
    // 2. Clicking the title plays that episode, not the show.
    await page.locator('.resume-card').filter({ hasText: 'S1 · E1' }).first().locator('.resume-meta strong').click();
    await page.waitForFunction(p => (typeof playerState!=='undefined'&&playerState?.path) === p, e1, { timeout: 15000 });
    await page.locator('#resume-prompt:not([hidden]) button').first().click({ timeout: 5000 }).catch(() => {});
    await page.waitForFunction(() => document.getElementById('player-video')?.currentTime > 0.3, null, { timeout: 30000 });

    // 3. Previous is hidden on the first episode, next goes to the following one and back.
    assert(await page.locator('#player-prev').isHidden(), 'no previous episode on the first one');
    assert(await page.locator('#player-next').isVisible());
    await page.locator('#player-shell').hover(); await page.locator('#player-next').click();
    await page.waitForFunction(p => (typeof playerState!=='undefined'&&playerState?.path) === p, e2, { timeout: 15000 });
    await page.locator('#resume-prompt:not([hidden]) button').last().click({ timeout: 3000 }).catch(() => {});
    await page.waitForFunction(() => document.getElementById('player-video')?.currentTime > 0.3, null, { timeout: 30000 });
    assert(await page.locator('#player-prev').isVisible(), 'previous appears on the second episode');

    // 4. Space pauses after Settings was opened, and the controls and panel leave after five seconds.
    await page.locator('#player-settings-toggle').click();
    assert(await page.locator('#player-settings').isVisible());
    await page.mouse.move(640, 300);
    await page.waitForFunction(() => document.getElementById('player-settings')?.hidden || !document.querySelector('.player-bottom:hover') && getComputedStyle(document.querySelector('.player-bottom')).opacity === '0', null, { timeout: 12000 });
    const before = await page.evaluate(() => document.getElementById('player-video').paused);
    await page.keyboard.press('Space');
    assert.notEqual(await page.evaluate(() => document.getElementById('player-video').paused), before, 'Space toggles playback after the overlay left');
    // 5. The sync pill shows a percentage.
    await page.evaluate(() => showSyncPill('Syncing subtitles', 42, 'Listening', 'run'));
    assert(await page.locator('#sync-pill').isVisible()); assert((await page.locator('#sync-pill').innerText()).includes('42'));
    await page.evaluate(() => hideSyncPill());
    await page.evaluate(() => dialog.close());

    // 6. Remove with confirmation, then bring it back from Settings.
    await page.reload(); await page.locator('.resume-card').first().waitFor();
    const count = await page.locator('.resume-card').count();
    await page.locator('.resume-card').first().hover(); await page.locator('.resume-hide').first().click({ force: true });
    await page.locator('#resume-hide-dialog').waitFor();
    assert((await page.locator('#resume-hide-dialog').innerText()).includes('Settings'), 'the dialog says it can be brought back in Settings');
    await page.locator('#resume-hide-yes').click();
    await page.waitForFunction(n => document.querySelectorAll('.resume-card').length === n - 1, count);
    await page.evaluate(() => view('settings')); await page.getByRole('button', { name: /Restore/i }).first().waitFor();
    await page.getByRole('button', { name: /Restore/i }).first().click();
    await page.evaluate(() => view('dashboard')); await page.waitForFunction(n => document.querySelectorAll('.resume-card').length === n, count);

    // 7. The auto-sort switch is visible in Settings and saves at once.
    await page.evaluate(() => view('settings'));
    await page.locator('#auto-sort').waitFor(); assert(await page.locator('#auto-sort').isVisible());
    const was = await page.locator('#auto-sort').isChecked();
    await page.locator('#auto-sort').click(); await page.locator('#auto-sort-status').filter({ hasText: /Automatic sorting is/ }).waitFor();
    await page.reload(); await page.evaluate(() => view('settings')); await page.locator('#auto-sort').waitFor();
    assert.notEqual(await page.locator('#auto-sort').isChecked(), was, 'the switch is remembered');

    assert.deepEqual(errors, []);
    console.log('PASS: Continue watching plays the episode and lists both seasons, short progress registers, hide and restore, previous/next, Space after Settings, sync pill, auto-sort switch');
  } finally { await browser?.close(); server.kill(); fs.rmSync(tmp, { recursive: true, force: true }); }
})().catch(e => { console.error(e); process.exit(1); });
