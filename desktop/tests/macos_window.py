"""Run on a logged-in Mac with no other Platno desktop instance open."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
from urllib.request import urlopen

from lifecycle import gone, wait_for


def children(pid):
    result = subprocess.run(["pgrep", "-P", str(pid)], text=True, capture_output=True)
    return [int(value) for value in result.stdout.split()]


def check(binary, abrupt):
    with tempfile.TemporaryDirectory() as home:
        proc = subprocess.Popen([binary], env=dict(os.environ, HOME=home, PATH="/usr/bin:/bin"))
        try:
            data = Path(home, "Library/Application Support/si.weblj.platno.desktop/server")
            def ready():
                assert proc.poll() is None, "Platno exited before its server started; check for another instance"
                path = data / "desktop.port"
                return path.is_file() and path.read_text().isdigit()
            wait_for(ready, "the desktop splash to start the server", 60)
            port = int((data / "desktop.port").read_text())
            with urlopen(f"http://127.0.0.1:{port}/api/auth/setup-status", timeout=3) as response:
                assert json.load(response) == {"configured": False}
            subprocess.run([binary], env=dict(os.environ, HOME=home), check=True, timeout=5)
            subtree = [pid for pid in children(proc.pid) if children(pid)]
            assert subtree, "no supervisor with a live server found"
            watched = subtree + [child for guardian in subtree for child in children(guardian)]
            if abrupt:
                proc.kill()
            else:
                script = f"ObjC.import('AppKit'); $.NSRunningApplication.runningApplicationWithProcessIdentifier({proc.pid}).terminate"
                subprocess.run(["osascript", "-l", "JavaScript", "-e", script], check=True, timeout=10)
            proc.wait(timeout=12)
            wait_for(lambda: all(gone(pid) for pid in watched), "desktop descendants to exit")
            with socket.socket() as probe:
                assert probe.connect_ex(("127.0.0.1", port)) != 0
            print(f"{'Force-killed' if abrupt else 'Quit'} the packaged GUI; its API, single-instance guard and shutdown passed.")
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)


if __name__ == "__main__":
    executable = Path(sys.argv[1]).resolve() / "Contents/MacOS/platno-desktop"
    for abrupt in (False, True):
        check(executable, abrupt)
