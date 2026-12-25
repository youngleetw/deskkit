"""測試共用：丟棄用的金鑰、假的倉庫與假的 `wgt describe`。金鑰只存在暫存資料夾，測試結束就刪除。"""

from __future__ import annotations

import io
import json
import subprocess
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tools"))

import store_format as fmt  # noqa: E402

REPO = "example-org/deskkit-widgets"
WATER = "io.github.mochi.water"


def make_key(folder: Path) -> tuple[str, bytes]:
    """產生一次性的測試金鑰：（PEM 私鑰, 32 位元組公鑰）。"""
    path = folder / "test-key.pem"
    fmt.openssl("genpkey", "-algorithm", "ed25519", "-out", str(path))
    public = fmt.openssl("pkey", "-in", str(path), "-pubout", "-outform", "DER")
    pem = path.read_text("ascii")
    path.unlink()
    return pem, public[-32:]


def git(folder: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", "-c", "core.autocrlf=false", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
        cwd=folder, capture_output=True, check=False,
    )
    if result.returncode != 0:
        raise AssertionError(result.stderr.decode("utf-8", "replace"))
    return result.stdout.decode("utf-8").strip()


def manifest(widget_id: str, version: str, name: str = "喝水紀錄") -> str:
    return f'[widget]\nid = "{widget_id}"\nname = "{name}"\nversion = "{version}"\n'


def write(root: Path, path: str, text: str | bytes) -> None:
    target = root / path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(text if isinstance(text, bytes) else text.encode("utf-8"))


def write_json(root: Path, path: str, value: object) -> None:
    write(root, path, json.dumps(value, ensure_ascii=False, indent=2))


def make_repo(folder: Path, public_key: bytes = bytes(32)) -> Path:
    """只有 main 分支、還沒有小工具的倉庫。"""
    root = folder / "repo"
    root.mkdir()
    git(root, "init", "-q", "-b", "main")
    write_json(root, "owners.json", {"maintainers": ["keeper"], "widgets": {}})
    write_json(root, "revoked.json", {"revoked": [], "withdrawn": []})
    write(root, "keys/index.pub", f"# 測試\n{public_key.hex()}\n")
    write(root, "widgets/.gitkeep", "")
    commit(root, "init")
    return root


def commit(root: Path, message: str) -> str:
    git(root, "add", "-A")
    git(root, "commit", "-q", "--allow-empty", "-m", message)
    return git(root, "rev-parse", "HEAD")


def add_widget(root: Path, widget_id: str = WATER, version: str = "1.0.0", owner: str | None = None, name: str = "喝水紀錄") -> None:
    folder = f"widgets/{widget_id}"
    write(root, f"{folder}/manifest.toml", manifest(widget_id, version, name))
    write(root, f"{folder}/Cargo.toml", "[package]\n")
    write(root, f"{folder}/src/lib.rs", "")
    if owner:
        owners = json.loads((root / "owners.json").read_text("utf-8"))
        owners["widgets"][widget_id] = {"owner": owner}
        write_json(root, "owners.json", owners)


STYLES = [{"value": "ring", "label": "圓環", "sizes": ["small_2x2", "medium_4x2"]}]


def describe(project: Path) -> dict:
    """代替 `wgt describe`：只讀出測試需要的欄位。"""
    widget = tomllib.loads((project / "manifest.toml").read_text("utf-8"))["widget"]
    return {
        "id": widget["id"], "name": widget["name"], "description": "點一下記一杯", "category": "life",
        "license": "MIT", "version": widget["version"], "min_host_version": "0.12.0", "wit_version": "0.6.0",
        "permissions": {
            "telemetry": [], "filesystem": "none", "clipboard_write": False,
            "open_uri_domains": [], "host_actions": [],
        },
        "styles": STYLES,
    }


def zip_of(files: dict[str, bytes]) -> bytes:
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer, "w") as archive:
        for name, data in files.items():
            archive.writestr(name, data)
    return buffer.getvalue()


def make_built(folder: Path, root: Path, widget_id: str = WATER) -> Path:
    """代替建置工作的產物：`<folder>/widget-<id>/`。"""
    manifest_bytes = (root / "widgets" / widget_id / "manifest.toml").read_bytes()
    version = tomllib.loads(manifest_bytes.decode())["widget"]["version"]
    package = zip_of({"manifest.toml": manifest_bytes, "widget.wasm": b"\0asm" + f"{widget_id} {version}".encode()})
    previews = zip_of({
        f"ring_{size}_{theme}.png": b"png" for size in ("small_2x2", "medium_4x2") for theme in ("dark", "light")
    })
    out = folder / f"widget-{widget_id}"
    write(out, fmt.package_name(widget_id, version), package)
    write(out, "previews.zip", previews)
    return folder
