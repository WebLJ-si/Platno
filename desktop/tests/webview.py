"""Run the feature-gated release binary with a disposable home and real media."""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
from urllib.request import urlopen


def run(binary, server, mode):
    if b'PLATNO_DESKTOP_SELF_TEST' not in binary.read_bytes():
        raise ValueError('Build with --features custom-protocol,self-test first')
    with tempfile.TemporaryDirectory(prefix='platno-window-', ignore_cleanup_errors=True) as name:  # WebView2 releases its files late
        root = Path(name).resolve()
        media = root / 'media'
        media.mkdir()
        (media / 'Direct.Fixture.2019.en.srt').write_text(
            '1\n00:00:00,000 --> 00:00:11,900\nPlatno external cue\n', encoding='utf-8')
        for file, audio in [('Direct.Fixture.2019.mp4', 'aac'), ('Converted.Fixture.2020.mkv', 'ac3')]:
            subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
                            'testsrc2=size=320x180:rate=24', '-f', 'lavfi', '-i', 'sine=frequency=330',
                            '-t', '12', '-c:v', 'libx264', '-preset', 'ultrafast', '-g', '48',
                            '-pix_fmt', 'yuv420p', '-c:a', audio, str(media / file)], check=True, timeout=40)
        env = {key: value for key, value in os.environ.items() if not key.startswith(('SMART_MEDIA_', 'WEBVIEW2_'))
               and key not in ('TMDB_TOKEN', 'OPENSUBTITLES_API_KEY')}
        for key in ['HOME', 'TMPDIR', 'TMP', 'TEMP', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME']:
            env[key] = str(root)
        server_env = dict(env, SMART_MEDIA_HOST='127.0.0.1', SMART_MEDIA_PORT='0', SMART_MEDIA_DATA=str(root / 'server'),
                          SMART_MEDIA_TRANSCODE_DIR=str(root / 'conversion'), SMART_MEDIA_WIKIDATA='off',
                          SMART_MEDIA_TELEMETRY='off', SMART_MEDIA_UPDATE_CHECK='off',
                          SMART_MEDIA_FFMPEG=shutil.which('ffmpeg'), SMART_MEDIA_FFPROBE=shutil.which('ffprobe'))
        log = root / 'server.log'
        with log.open('wb') as output, subprocess.Popen([server], cwd=root, env=server_env, stdout=output, stderr=output) as proc:
            try:
                deadline = time.monotonic() + 30
                while not (match := re.search(r'Smart Media Scanner: (http://127\.0\.0\.1:\d+)', log.read_text(errors='replace'))):
                    if proc.poll() is not None or time.monotonic() > deadline:
                        raise RuntimeError(log.read_text(errors='replace'))
                    time.sleep(.05)
                base = match[1] + '/'
                config = root / 'server-url'
                if mode != 'first':
                    config.write_text(base if mode == 'saved' else 'http://127.0.0.1:0/')
                with urlopen(base + 'api/auth/setup-status', timeout=8) as response:
                    assert response.status == 200
                result = subprocess.run([binary], cwd=root, env=dict(env, PLATNO_DESKTOP_SELF_TEST=base),
                                        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors='replace', timeout=150)
                print(result.stdout, flush=True)
                result.check_returncode()
                assert ('PLATNO_E2E SETUP' in result.stdout) == (mode != 'saved'), mode
                if mode == 'offline':
                    assert 'PLATNO_E2E SETUP Could not reach' in result.stdout
                assert all('PLATNO_E2E ' + stage in result.stdout for stage in ('READY', 'direct', 'subtitle', 'transcode', 'PASS'))
                assert config.read_text() == base
                with urlopen(base + 'api/auth/setup-status', timeout=5) as response:
                    assert response.status == 200, 'The independent server must survive client exit'
            finally:
                proc.terminate()
                try:
                    proc.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    proc.kill()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--server', type=Path, default=Path(__file__).resolve().parents[2] / 'target/release' /
                        ('smart-media-scanner.exe' if os.name == 'nt' else 'smart-media-scanner'))
    args = parser.parse_args()
    for mode in ('first', 'saved', 'offline'):
        print(f'Window launch: {mode}', flush=True)
        run(args.binary.resolve(), args.server.resolve(), mode)
