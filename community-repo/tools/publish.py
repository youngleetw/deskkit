"""上傳 Release 檔案，再把簽好的索引推到 index 分支。

- 先檔案、後索引：索引上線時它指到的檔案一定已經在。
- 從不覆寫：Release 已經存在時，內容相同就略過，不同就停下來。
- index 分支只往前加提交，不強制推送；有人同時發布時會失敗，重跑即可。

用法: python tools/publish.py --repo <擁有者/倉庫> --commit <提交> --dir <build_index 的輸出>
"""

from __future__ import annotations

import argparse
import subprocess
import tempfile
from pathlib import Path

import store_format as fmt
from store_format import StoreError

ROOT = Path(__file__).resolve().parent.parent
BRANCH = "index"


def expected_files(index: dict) -> dict[str, tuple[str, int]]:
    """網址 → 雜湊與大小。"""
    files = {}
    for widget in index["widgets"]:
        for key in ("package", "previews"):
            entry = widget["latest"][key]
            files[entry["url"]] = (entry["sha256"], entry["size"])
    return files


def check_assets(repo: str, index: dict, releases: Path) -> list[tuple[str, list[Path]]]:
    """每個要上傳的檔案都必須與簽過的索引相符。"""
    expected = expected_files(index)
    result = []
    for folder in sorted(releases.iterdir()) if releases.is_dir() else []:
        files = sorted(folder.iterdir())
        for path in files:
            url = f"https://github.com/{repo}/releases/download/{folder.name}/{path.name}"
            data = path.read_bytes()
            if expected.get(url) != (fmt.sha256(data), len(data)):
                raise StoreError(f"{folder.name}/{path.name} 與簽過的索引不符")
        if len(files) != 2:
            raise StoreError(f"{folder.name} 應該剛好有兩個檔案")
        result.append((folder.name, files))
    return result


def gh(*args: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(["gh", *args], capture_output=True, check=False)


def upload(repo: str, commit: str, tag: str, files: list[Path]) -> None:
    if gh("release", "view", tag, "--repo", repo).returncode == 0:
        with tempfile.TemporaryDirectory() as folder:
            result = gh("release", "download", tag, "--repo", repo, "--dir", folder)
            same = result.returncode == 0 and all(
                (Path(folder) / path.name).is_file()
                and (Path(folder) / path.name).read_bytes() == path.read_bytes()
                for path in files
            )
        if not same:
            raise StoreError(
                f"Release {tag} 已經存在而且內容不同；不覆寫。確認它沒有出現在已發布的索引後，手動刪除再重跑"
            )
        print(f"[略過] {tag} 已經上傳過")
        return
    result = gh(
        "release", "create", tag, "--repo", repo, "--target", commit, "--title", tag,
        "--notes", "由倉庫的發布流程從審查過的原始碼建置。", "--latest=false", *map(str, files),
    )
    if result.returncode != 0:
        raise StoreError(f"無法建立 Release {tag}: {result.stderr.decode('utf-8', 'replace').strip()}")
    print(f"[OK] {tag}")


def git(root: Path, *args: str, data: bytes | None = None) -> str:
    result = subprocess.run(["git", *args], cwd=root, input=data, capture_output=True, check=False)
    if result.returncode != 0:
        raise StoreError(f"git {args[0]} 失敗: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result.stdout.decode("utf-8").strip()


def push_index(root: Path, remote: str, data: bytes, signature: bytes, sequence: int) -> str:
    """在 index 分支加一個只有 v1/ 兩個檔案的提交並推送；不動工作目錄。"""
    listed = git(root, "ls-remote", remote, f"refs/heads/{BRANCH}")
    parent = listed.split()[0] if listed else None
    if parent:
        git(root, "fetch", "--quiet", "--depth", "1", remote, f"refs/heads/{BRANCH}")
    blobs = [git(root, "hash-object", "-w", "--stdin", data=content) for content in (data, signature)]
    entries = f"100644 blob {blobs[0]}\tindex.json\n100644 blob {blobs[1]}\tindex.json.sig\n"
    v1 = git(root, "mktree", data=entries.encode())
    tree = git(root, "mktree", data=f"040000 tree {v1}\tv1\n".encode())
    identity = ["-c", "user.name=deskkit-widgets", "-c", "user.email=noreply@github.com"]
    commit = git(
        root, *identity, "commit-tree", tree, *(["-p", parent] if parent else []), "-m", f"index {sequence}"
    )
    git(root, "push", "--quiet", remote, f"{commit}:refs/heads/{BRANCH}")
    return commit


def main() -> None:
    parser = argparse.ArgumentParser(description="上傳檔案並發布索引")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--dir", type=Path, required=True)
    parser.add_argument("--remote", default="origin")
    args = parser.parse_args()
    data = (args.dir / "index.json").read_bytes()
    signature = (args.dir / "index.json.sig").read_bytes()
    fmt.verify_signature(data, signature, fmt.read_public_key(ROOT / "keys" / "index.pub"))
    index = fmt.validate_index(data, args.repo)
    if not fmt.full(fmt.COMMIT, args.commit):
        raise StoreError("提交雜湊必須是 40 個十六進位字元")
    for tag, files in check_assets(args.repo, index, args.dir / "releases"):
        upload(args.repo, args.commit, tag, files)
    commit = push_index(ROOT, args.remote, data, signature, index["sequence"])
    print(f"[OK] 索引 {index['sequence']} 已推到 {BRANCH} 分支（{commit}）")


if __name__ == "__main__":
    fmt.run_tool(main)
