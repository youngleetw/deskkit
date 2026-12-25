"""把已發布的索引（index 分支）抓到資料夾；還沒有這個分支時留下空資料夾。

連線失敗與「沒有這個分支」分得開：失敗就停下來，不會被當成第一次發布。

用法: python tools/fetch_index.py --out <資料夾>
"""

from __future__ import annotations

import argparse
import subprocess
from pathlib import Path

import store_format as fmt
from store_format import StoreError

ROOT = Path(__file__).resolve().parent.parent
REF = "refs/heads/index"


def fetch(root: Path, remote: str, out: Path) -> bool:
    out.mkdir(parents=True, exist_ok=True)

    def git(*args: str) -> subprocess.CompletedProcess[bytes]:
        return subprocess.run(["git", *args], cwd=root, capture_output=True, check=False)

    found = git("ls-remote", "--exit-code", remote, REF)
    if found.returncode == 2:
        return False
    if found.returncode != 0 or git("fetch", "--quiet", "--depth", "1", remote, REF).returncode != 0:
        raise StoreError("讀不到已發布的索引，請稍後重跑")
    for path in (fmt.INDEX_PATH, fmt.SIGNATURE_PATH):
        blob = git("cat-file", "blob", f"FETCH_HEAD:{path}")
        if blob.returncode != 0:
            raise StoreError(f"index 分支沒有 {path}")
        (out / Path(path).name).write_bytes(blob.stdout)
    return True


def main() -> None:
    parser = argparse.ArgumentParser(description="抓已發布的索引")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--remote", default="origin")
    args = parser.parse_args()
    print("[OK] 已抓到索引" if fetch(ROOT, args.remote, args.out) else "[OK] 還沒有發布過索引")


if __name__ == "__main__":
    fmt.run_tool(main)
