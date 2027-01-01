"""Build and stage the server using Tauri's externalBin target naming."""
import json
import os
from pathlib import Path
import shutil
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent


def build(target, cross):
    args = ["cargo", "build", "--locked", "--release", "--message-format=json-render-diagnostics"]
    if cross:
        args += ["--target", target]
    output = subprocess.check_output(args, cwd=ROOT, text=True)
    return next(Path(event["executable"]) for event in map(json.loads, output.splitlines())
                if event.get("executable") and event["target"]["name"] == "smart-media-scanner")


if __name__ == "__main__":
    host = next(line.split(": ")[1] for line in subprocess.check_output(
        ["rustc", "-vV"], text=True).splitlines() if line.startswith("host: "))
    target = os.environ.get("PLATNO_DESKTOP_TARGET") or os.environ.get("TAURI_ENV_TARGET_TRIPLE", host)
    destination = HERE / "binaries" / ("platno-media-server-" + target + (".exe" if "windows" in target else ""))
    destination.parent.mkdir(exist_ok=True)
    if target == "universal-apple-darwin":
        slices = []
        for arch in ["aarch64-apple-darwin", "x86_64-apple-darwin"]:
            slices.append(shutil.copy2(build(arch, True), destination.with_name("platno-media-server-" + arch)))
        subprocess.run(["lipo", "-create", *slices, "-output", destination], check=True)
        subprocess.run(["codesign", "--force", "--sign", "-", destination], check=True)
    else:
        shutil.copy2(build(target, target != host), destination)
