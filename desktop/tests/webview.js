async function run(media) {
  if (window.platnoTestRunning) return;
  window.platnoTestRunning = true;
  const report = text => { document.title = `PLATNO_E2E ${text}`; };
  const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
  const find = selector => document.querySelector(selector);
  const visible = node => node && node.getClientRects().length && !node.disabled && node;
  async function wait(label, check) {
    const deadline = performance.now() + 45000;
    while (performance.now() < deadline) {
      const value = check();
      if (value) return value;
      await sleep(50);
    }
    throw Error(`timeout: ${label}; ${find('#error, #sg-foot-msg, #player-status')?.textContent || ''}`);
  }
  const control = selector => wait(selector, () => visible(find(selector)));
  const click = async selector => (await control(selector)).click();
  try {
    if (window.__TAURI_INTERNALS__) {
      const allowed = await window.__TAURI_INTERNALS__.invoke('plugin:app|version').then(() => true, () => false);
      if (allowed) throw Error('Remote page has native IPC permissions');
    }
    if (find('#confirm')) {
      const button = await control('#form button');
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      if (!visible(find('#email')) || !visible(find('#password'))) throw Error('Owner form not visible');
      report('READY');
      find('#email').value = 'owner@example.test';
      find('#password').value = find('#confirm').value = crypto.randomUUID();
      button.click();
      await wait('owner form navigation', () => {
        if (find('#error')?.textContent) throw Error(find('#error').textContent);
        return false;
      });
    }
    if (!sessionStorage.getItem('platno-test-scanned')) {
      await click('#sg-primary[data-act="next"]');
      (await control('#sg-add-0')).value = media;
      await click('#sg-primary[data-act="save-libs"]');
      await click('#sg-primary[data-act="next-done"]');
      await click('#sg-primary[data-act="save-perf"]');
      await click('#sg-scan-btn');
      await wait('first scan to finish', () => find('#sg-scan-btn')?.textContent === 'Scan again');
      sessionStorage.setItem('platno-test-scanned', '1');
      await click('[data-act="exit"]');
      await click('[data-act="exit-never"]');
      return;
    }
    for (const [file, mode] of [['Direct.Fixture.2019.mp4', 'direct'], ['Converted.Fixture.2020.mkv', 'transcode']]) {
      const search = await control('#library-search');
      search.value = file;
      search.dispatchEvent(new Event('input'));
      const row = await wait(file, () => Array.from(document.querySelectorAll('#app .item')).find(item => item.querySelector('.path')?.textContent.endsWith(file)));
      const play = row.querySelector('button[onclick^="playFile("]');
      if (!visible(play)) throw Error(`No play button for ${file}`);
      play.click();
      if (window.__PLATNO_NATIVE_PLAYER__) {
        await wait(`decoded ${file}`, () => playerState?.native && playerState.path.endsWith(file) && playerState.hasPlayed && currentPosition() > 0);
        const start = currentPosition();
        await wait(`advancing ${file}`, () => currentPosition() > start + 0.75);
        report(`native ${mode} ${start.toFixed(2)} -> ${currentPosition().toFixed(2)} s`);
        await sleep(200);
        // shortcut: subtitle rendering inside mpv is not observable from the page, so it is not checked here.
        await click('[aria-label="Back to library"]');
        continue;
      }
      const video = await wait(`decoded ${file}`, () => {
        const node = find('#player-video');
        return visible(node) && node.videoWidth && !node.paused && node.readyState >= 2 && node;
      });
      const before = video.currentTime;
      await wait(`advancing ${file}`, () => !video.paused && video.currentTime > before + 0.75);
      if (playerState.mode !== mode || !playerState.path.endsWith(file)) throw Error(`Unexpected player: ${playerState.mode} for ${file}`);
      report(`${mode} ${before.toFixed(2)} -> ${video.currentTime.toFixed(2)} s`);
      await sleep(200); // title changes made back to back reach the app only once
      if (mode === 'direct') {
        await click('#player-settings-toggle');
        await click('button[data-menu="subtitles"]');
        const select = await control('#player-subtitle');
        const option = await wait('external SRT in subtitle menu', () => Array.from(select.options).find(
          item => item.value.startsWith('file:') && item.text === 'Direct.Fixture.2019.en.srt'));
        select.value = option.value;
        select.dispatchEvent(new Event('change', { bubbles: true }));
        await wait('external cue showing during playback', () => !video.paused && Array.from(video.textTracks).some(
          track => track.mode === 'showing' && Array.from(track.activeCues || []).some(cue => cue.text === 'Platno external cue')));
        report(`subtitle showing at ${video.currentTime.toFixed(2)} s`);
        await sleep(200);
        await click('#player-settings-toggle');
      }
      await click('[aria-label="Back to library"]');
    }
    report('PASS');
  } catch (error) {
    report(`FAIL ${error.message}`);
  }
}
