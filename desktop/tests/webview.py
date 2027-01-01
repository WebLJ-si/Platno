"""Run the feature-gated release binary with a disposable home and real media."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time


STARTUP_STAGES = ('process start', 'splash loaded', 'server listening', 'UI loaded', 'owner form rendered')


def run(binary):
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
        env = {key: value for key, value in os.environ.items() if not key.startswith(('SMART_MEDIA_', 'WEBVIEW2_'))}
        for key in ['HOME', 'TMPDIR', 'TMP', 'TEMP', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME', 'XDG_CACHE_HOME']:
            env[key] = str(root)
        env.update(PLATNO_DESKTOP_SELF_TEST='1', SMART_MEDIA_FFMPEG=shutil.which('ffmpeg'),
                   SMART_MEDIA_FFPROBE=shutil.which('ffprobe'))
        milestones = {}
        messages = []
        start = time.perf_counter()
        with subprocess.Popen([binary], cwd=root, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, text=True, errors='replace') as proc:
            def read():
                for line in proc.stdout:
                    marker = line.rstrip()
                    stage = 'owner form rendered' if marker == 'PLATNO_E2E READY' else marker.removeprefix('PLATNO_STARTUP ')
                    if stage in STARTUP_STAGES and stage not in milestones:
                        elapsed = (time.perf_counter() - start) * 1000
                        previous = next(reversed(milestones.values()), 0)
                        milestones[stage] = elapsed
                        print(f'Launch +{elapsed:.1f} ms (+{elapsed - previous:.1f} ms): {stage}', flush=True)
                    if line.startswith('PLATNO_E2E '):
                        messages.append(line.rstrip())
                    print(line.rstrip(), flush=True)
            reader = threading.Thread(target=read, daemon=True)
            reader.start()
            try:
                proc.wait(timeout=150)
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                reader.join(timeout=5)
            if (proc.returncode or tuple(milestones) != STARTUP_STAGES
                    or messages.count('PLATNO_E2E READY') != 1 or 'PLATNO_E2E PASS' not in messages
                    or not all(any(m.startswith(f'PLATNO_E2E {mode} ') for m in messages) for mode in ('direct', 'subtitle', 'transcode'))):
                raise RuntimeError(f'Window test failed (exit {proc.returncode}): {messages}; startup: {milestones}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    parser.add_argument('--runs', type=int, default=1)
    args = parser.parse_args()
    for index in range(args.runs):
        print(f'Window launch {index + 1}/{args.runs}', flush=True)
        run(args.binary.resolve())
