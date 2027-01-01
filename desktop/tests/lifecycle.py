"""Exercise the shipped guardian/server pair, without opening a GUI or touching a real library."""
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from urllib.request import urlopen


def wait_for(check, description, seconds=15):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = check()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {description}")


def parent(binary, folder):
    with (folder / "stdout").open("w") as log:
        guardian = subprocess.Popen([binary, "--supervise"], stdin=subprocess.PIPE, stdout=log, stderr=log)
        (folder / "guardian.pid").write_text(str(guardian.pid))
        sys.stdin.buffer.read(1)
        guardian.stdin.close()
        guardian.wait(timeout=30)


def gone(pid):
    if sys.platform == "win32":
        import ctypes
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel.OpenProcess.restype = ctypes.c_void_p
        handle = kernel.OpenProcess(0x100000, False, pid)
        if not handle:
            return ctypes.get_last_error() == 87
        try:
            return kernel.WaitForSingleObject(ctypes.c_void_p(handle), 0) == 0
        finally:
            kernel.CloseHandle(ctypes.c_void_p(handle))
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return True
    return False


def check(binary, abrupt, installed=False):
    appimage = binary.suffix == ".AppImage"
    server = binary.with_name("platno-media-server" + binary.suffix)
    if not appimage:
        assert server.is_file(), server
        if installed and b"PLATNO_DESKTOP_SELF_TEST" in binary.read_bytes():
            raise AssertionError(f"Self-test feature present in {binary}")
    with tempfile.TemporaryDirectory() as temp, socket.socket() as occupied:
        folder = Path(temp)
        occupied.bind(("127.0.0.1", 0))
        occupied.listen()
        env = dict(os.environ, SMART_MEDIA_DATA=temp, SMART_MEDIA_HOST="127.0.0.1",
                   SMART_MEDIA_PORT=str(occupied.getsockname()[1]), SMART_MEDIA_DISTRIBUTION="desktop",
                   SMART_MEDIA_UPDATE_CHECK="off")
        ffmpeg = shutil.which("ffmpeg")
        if not installed and ffmpeg and os.name == "posix":
            binary = Path(shutil.copy2(binary, folder / binary.name))
            wrapper = folder / server.name
            wrapper.write_text("#!/bin/sh\n" + shlex.quote(ffmpeg) +
                               ' -nostdin -loglevel error -re -f lavfi -i anullsrc -f null - &\n'
                               'echo $! > worker.pid\necho $$ > server.pid\nexec ' + shlex.quote(str(server)) + '\n')
            wrapper.chmod(0o755)
        owner = subprocess.Popen([sys.executable, __file__, "--parent", binary, folder], cwd=folder,
                                 env=env, stdin=subprocess.PIPE)
        try:
            def announced():
                path = folder / "stdout"
                return path.exists() and re.search(r"Smart Media Scanner: http://127\.0\.0\.1:(\d+)", path.read_text(errors="replace"))
            try:
                port = int(wait_for(announced, "sidecar readiness", seconds=60 if installed else 15)[1])
            except AssertionError:
                if (folder / "stdout").exists():
                    print((folder / "stdout").read_text(errors="replace"), file=sys.stderr)
                raise
            assert port != occupied.getsockname()[1]
            base = f"http://127.0.0.1:{port}"
            with urlopen(base + "/api/auth/setup-status", timeout=8) as response:
                assert json.load(response) == {"configured": False}
            with urlopen(base, timeout=5) as response:
                assert b"Platno" in response.read()
            if not appimage:
                duplicate = subprocess.run([server], env=env, cwd=folder, capture_output=True, timeout=10)
                assert duplicate.returncode and b"cannot lock data directory" in duplicate.stderr
            pids = [int(path.read_text()) for path in folder.glob("*.pid")]
            assert all(not gone(pid) for pid in pids)
            if abrupt:
                owner.kill()
            owner.stdin.close()
            owner_status = owner.wait(timeout=35)
            assert abrupt or owner_status == 0, f'test parent exited with {owner_status}'
            wait_for(lambda: all(gone(pid) for pid in pids), "process tree to exit")
            with socket.socket() as probe:
                assert probe.connect_ex(("127.0.0.1", port)) != 0
            print(f"{'Killed parent' if abrupt else 'Graceful close'} ({binary.name}): UI and API served on fallback port; listener and {len(pids)} tracked processes gone.")
        finally:
            if owner.poll() is None:
                owner.kill()
                owner.wait(timeout=10)


if __name__ == "__main__":
    if sys.argv[1] == "--parent":
        parent(sys.argv[2], Path(sys.argv[3]))
    elif sys.argv[1] == "--installed":
        check(Path(sys.argv[2]).resolve(), False, installed=True)
    else:
        for abrupt in (False, True):
            check(Path(sys.argv[1]).resolve(), abrupt)
