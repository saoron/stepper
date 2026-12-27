#!/usr/bin/env python3
"""End-to-end test of the self-updater, on macOS and Windows.

    scripts/update-smoke.py target/release/stepper[.exe]

Makes a copy of Stepper in a temporary folder and a "version 99.0.0" of it,
serves that from this machine as GitHub would, and lets the copy update
itself. Then once more with a wrong checksum, which must change nothing.
"""
import functools, hashlib, http.server, json, os, plistlib, shutil, subprocess, sys, tempfile, threading, time, zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAC = sys.platform == "darwin"
APP = "Stepper.app" if MAC else "Stepper.exe"
MARK = b"stepper-update-test"


def make(exe, at, version):
    """Stepper at `at`, telling versions apart by the plist or a last few bytes."""
    if not MAC:
        at.write_bytes(exe.read_bytes() + (MARK if version == "99.0.0" else b""))
        return
    (at / "Contents/MacOS").mkdir(parents=True)
    shutil.copy2(exe, at / "Contents/MacOS/stepper")
    plist = (ROOT / "packaging/Info.plist").read_text().replace("__VERSION__", version)
    # Not Stepper's own id: LaunchServices would list it for opening files.
    (at / "Contents/Info.plist").write_text(plist.replace("app.stepper.viewer", "app.stepper.updatetest"))
    subprocess.run(["codesign", "--force", "--sign", "-", at], check=True, capture_output=True)


def is_new(at):
    if MAC:
        return plistlib.loads((at / "Contents/Info.plist").read_bytes())["CFBundleShortVersionString"] == "99.0.0"
    return at.read_bytes().endswith(MARK)


def stop(at):
    """End whatever runs from `at`."""
    if MAC:
        subprocess.run(["pkill", "-f", str(at)])
    else:
        subprocess.run(["taskkill", "/F", "/IM", at.name], capture_output=True)


def update(exe, dir, url, feed):
    app = dir / APP
    make(exe, app, "0.0.1")
    env = dict(os.environ, STEPPER_TRACE="1", STEPPER_UPDATE_NOW="1", STEPPER_UPDATE_FEED=f"{url}/{feed}.json")
    log = dir / "log.txt"
    with log.open("wb") as out:
        old = subprocess.Popen(
            [app / "Contents/MacOS/stepper" if MAC else app, ROOT / "testdata/assembly.glb"],
            env=env, stdout=out, stderr=out)
        end = time.time() + 90
        while time.time() < end and old.poll() is None and b"update: Failed" not in log.read_bytes():
            time.sleep(0.2)
    return app, old, log.read_text(errors="replace")


def main():
    exe = Path(sys.argv[1]).resolve()
    tmp = Path(tempfile.mkdtemp(prefix="stepper-update-")).resolve()
    feed = tmp / "feed"
    feed.mkdir()
    http.server.SimpleHTTPRequestHandler.log_message = lambda *a: None
    handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(feed))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}"

    (tmp / "make").mkdir()
    make(exe, tmp / "make" / APP, "99.0.0")
    name = "Stepper-99.0.0-" + ("macOS.zip" if MAC else "Windows-x64.zip")
    if MAC:
        subprocess.run(["ditto", "-c", "-k", "--keepParent", tmp / "make" / APP, feed / name], check=True)
    else:
        with zipfile.ZipFile(feed / name, "w", zipfile.ZIP_DEFLATED) as z:
            z.write(tmp / "make" / APP, APP)
    data = (feed / name).read_bytes()
    for file, digest in [("good", hashlib.sha256(data).hexdigest()), ("bad", "0" * 64)]:
        asset = {"name": name, "size": len(data), "digest": "sha256:" + digest, "browser_download_url": f"{url}/{name}"}
        (feed / f"{file}.json").write_text(json.dumps({"tag_name": "v99.0.0", "assets": [asset]}))

    problems = []
    for kind in ["bad", "good"]:
        dir = tmp / kind
        dir.mkdir()
        app, old, log = update(exe, dir, url, kind)
        time.sleep(4)  # the new version clears away the old one
        left = sorted(p.name for p in dir.iterdir() if p.name not in (APP, "log.txt"))
        if kind == "bad":
            ok = old.poll() is None and not is_new(app) and "checksum is wrong" in log and not left
        else:
            ok = old.poll() == 0 and is_new(app) and "update: HandedOver" in log and not left
        print(f"{kind} download: {'ok' if ok else 'FAILED'}")
        if not ok:
            problems.append(kind)
            print(f"exit {old.poll()}, new {is_new(app)}, left over {left}\n{log}")
        stop(app)
        time.sleep(1)
    if MAC:
        reg = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister"
        for d in ["make", "good", "bad"]:
            subprocess.run([reg, "-u", tmp / d / APP], capture_output=True)
    shutil.rmtree(tmp, ignore_errors=True)
    sys.exit(bool(problems))


main()
