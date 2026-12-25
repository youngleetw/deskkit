"""下載 toolchain.toml 釘住的 DeskKit 發行版，核對雜湊後取出 wgt 與 deskkit-app。

用法: python tools/install_deskkit.py --out <資料夾> [--zip <已下載的檔案>]
"""

from __future__ import annotations

import argparse
import io
import tomllib
import urllib.request
import zipfile
from pathlib import Path

import store_format as fmt
from store_format import StoreError

MAX_ZIP_BYTES = 200 * 1024 * 1024
PROGRAMS = ("wgt.exe", "deskkit-app.exe")
ROOT = Path(__file__).resolve().parent.parent


def pinned(root: Path = ROOT) -> dict:
    return tomllib.loads((root / "toolchain.toml").read_text("utf-8"))["deskkit"]


def download_url(pin: dict) -> str:
    if not fmt.full(fmt.VERSION, pin["version"]) or not fmt.full(fmt.SHA256, pin["sha256"]):
        raise StoreError("toolchain.toml 還沒有填 [deskkit] version 與 sha256，見 SETUP.md")
    if not fmt.full(fmt.REPO, pin["repo"]):
        raise StoreError("toolchain.toml 的 [deskkit] repo 不正確")
    version = pin["version"]
    return f"https://github.com/{pin['repo']}/releases/download/v{version}/DeskKit-{version}-windows-x64.zip"


def install(data: bytes, expected: str, out: Path) -> None:
    if fmt.sha256(data) != expected:
        raise StoreError("下載的 DeskKit 與 toolchain.toml 的雜湊不符")
    out.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        for program in PROGRAMS:
            found = [n for n in archive.namelist() if n.replace("\\", "/").rsplit("/", 1)[-1] == program]
            if len(found) != 1:
                raise StoreError(f"DeskKit 的壓縮檔裡應該剛好有一個 {program}")
            (out / program).write_bytes(archive.read(found[0]))


def main() -> None:
    parser = argparse.ArgumentParser(description="安裝釘住版本的 DeskKit 工具")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--zip", type=Path)
    args = parser.parse_args()
    pin = pinned()
    url = download_url(pin)
    if args.zip:
        data = args.zip.read_bytes()
    else:
        with urllib.request.urlopen(url, timeout=120) as response:
            data = response.read(MAX_ZIP_BYTES + 1)
    install(data, pin["sha256"], args.out)
    print(f"[OK] DeskKit {pin['version']} 的 {'、'.join(PROGRAMS)} -> {args.out}")


if __name__ == "__main__":
    fmt.run_tool(main)
