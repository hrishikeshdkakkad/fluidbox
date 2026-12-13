"""Verify a local fixture run through public APIs and the actual CLI."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from uuid import UUID


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("session", type=UUID)
parser.add_argument("--git-failed", action="store_true")
parser.add_argument("--other-session", type=UUID)
args = parser.parse_args()
url = os.environ["FLUIDBOX_API_URL"]
assert url.startswith("http://127.0.0.1:")
base = f"{url}/v1/sessions/{args.session}"
cli = Path(os.environ.get("FLUIDBOX_CLI", "target/debug/fluidbox")).resolve()
expected = (bytes(range(251)) * 40000)[:9437191]
digest = hashlib.sha256(expected).hexdigest()


def get(path, code=200, byte_range=None, auth=True):
    headers = {}
    if auth:
        headers["Authorization"] = "Bearer " + os.environ["FLUIDBOX_ADMIN_TOKEN"]
    if byte_range:
        headers["Range"] = "bytes=" + byte_range
    try:
        response = urlopen(Request(path, headers=headers), timeout=20)
    except HTTPError as error:
        response = error
    with response:
        assert response.status == code, (path, response.status, code)
        if code == 206:
            assert response.headers["X-Content-SHA256"] == digest
            assert response.headers["Content-Disposition"] == "attachment"
            assert "no-store" in response.headers["Cache-Control"]
        return response.read()


def download(key, dest, *flags, fail=False):
    command = [cli, "download", str(args.session), key, "--to", dest, *flags]
    result = subprocess.run(command, capture_output=True, timeout=30)
    assert (result.returncode != 0) == fail, (dest, result.stderr)


outputs = base + "/outputs"
get(outputs, 401, auth=False)
get(outputs + "?after=../bad", 400)
items = {}
after = []
while True:
    page = json.loads(subprocess.check_output(
        [cli, "outputs", str(args.session), "--limit", "5", *after], timeout=20))
    views = {v["representation"]: v for v in page["views"]}
    assert views["capture"]["status"] == "complete", views
    assert 0 < len(page["entries"]) <= 5
    for entry in page["entries"]:
        assert not {"content", "output", "start_byte"} & entry.keys()
        assert entry["id"] not in items
        items[entry["id"]] = entry
    if not page["next"]:
        break
    assert page["next"] == page["entries"][-1]["id"]
    after = ["--after", page["next"]]


def child(name, parent=""):
    entry, = (v for v in items.values()
              if v["parent"] == parent and v.get("name") == name)
    return entry


def content(entry):
    return outputs + "/" + entry["id"] + "/content"


assert child("old")["change"] == "deleted"
assert child("ignored.txt")["change"] == "modified"
assert child("code")["change"] == "modified"
assert get(content(child("code"))) == b"after\n"
assert get(content(child("ignored.txt"))) == b"changed"
assert child("tool")["mode"] & 0o111
assert child("empty-dir")["kind"] == "directory"
assert child("pipe")["kind"] == "fifo"
assert bytes.fromhex(child("link")["target_hex"]) == b"/outside"
for no_body in ["pipe", "link", "old", "empty-dir"]:
    get(content(child(no_body)), 404)
gitdir = child(".git", child("nested")["id"])
assert get(content(child("config", gitdir["id"]))) == b"inert\n"
binary = child("ignored.unknown")
assert binary["sha256"] == digest and binary["size"] == len(expected)
file_url = content(binary)
get(file_url, 401, "0-", auth=False)
if args.other_session:
    get(file_url.replace(str(args.session), str(args.other_session)), 404)
assert get(file_url, 206, "1048570-1048580") == expected[1048570:1048581]
assert get(file_url, 206, "-11") == expected[-11:]
for invalid in ["-0", "0-1,2-3", "10-1", f"{len(expected)}-"]:
    get(file_url, 416, invalid)

patch = views["patch"]
artifacts = json.loads(get(base + "/artifacts"))["artifacts"]
diff, = (a["content"] for a in artifacts if a["kind"] == "diff")
with tempfile.TemporaryDirectory(dir=".") as tmp:
    folder = Path(tmp)
    key = binary["id"]
    full = folder / "full"
    download(key, full)
    assert full.read_bytes() == expected
    download(key, full, fail=True)
    download(child("empty")["id"], folder / "empty")
    assert (folder / "empty").read_bytes() == b""
    partial = folder / f".fluidbox-{digest}.part"
    partial.write_bytes(expected[:1511477])
    download(key, folder / "resumed", "--resume")
    assert (folder / "resumed").read_bytes() == expected
    partial.symlink_to("full")
    download(key, folder / "bad", "--resume", fail=True)
    partial.unlink()
    (folder / "link").symlink_to(".")
    download(key, folder / "link/bad", fail=True)
    partial.write_bytes(b"wrong")
    download(key, folder / "bad", "--resume", fail=True)
    assert not (folder / "bad").exists() and full.read_bytes() == expected
    if args.git_failed:
        assert patch["status"] == "failed" and "diff unavailable" in diff
        get(content(patch), 404)
    else:
        assert patch["status"] == "complete"
        download(patch["id"], folder / "changes.patch")
        assert (folder / "changes.patch").read_bytes() == diff.encode()
        review = folder / "review"
        review.mkdir()
        (review / "code").write_bytes(b"before\n")
        (review / "old").write_bytes(b"remove\n")
        for command in [["init", "-q"], ["apply", "--check", "../changes.patch"],
                        ["apply", "../changes.patch"]]:
            subprocess.run(["git", *command], cwd=review, check=True)
        assert (review / "code").read_bytes() == b"after\n"
        assert not (review / "old").exists()
print(f"{len(items)} entries verified, SHA-256 {digest}, patch {patch['status']}")
