"""檢查 PR 的範圍：誰、動了哪些檔案、版本有沒有變高。

在只有 main 的工作目錄執行；PR 的內容一律當成資料，用 git 指令讀出來，不會執行。
小工具本身的規則由 `wgt check --store` 檢查。

用法: python tools/check_pr.py --base <提交> --head <提交> --author <GitHub 帳號>
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import tomllib
from pathlib import Path

import store_format as fmt
from store_format import StoreError

MAX_CHANGED_FILES = 200
MAX_BLOB_BYTES = 512 * 1024
OWN_FILE = re.compile(
    r"Cargo\.toml|Cargo\.lock|manifest\.toml|README\.md|CHANGELOG\.md|\.gitignore"
    r"|LICENSE(?:\.md|\.txt|-MIT|-APACHE)?"
    r"|(?:src|tests)/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+\.(?:rs|txt|csv|json|toml)"
    r"|assets/(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+\.(?:png|md)"
)


def git(*args: str) -> bytes:
    result = subprocess.run(["git", *args], capture_output=True, check=False)
    if result.returncode != 0:
        raise StoreError(f"git {args[0]} 失敗: {result.stderr.decode('utf-8', 'replace').strip()}")
    return result.stdout


def changed_files(base: str, head: str) -> list[str]:
    """PR 改到的檔案（含刪除）；以分岔點比較，不把 main 上的新內容算進來。"""
    raw = git("diff", "--name-only", "--no-renames", "-z", f"{base}...{head}")
    return [name.decode("utf-8", "replace") for name in raw.split(b"\0") if name]


def show(commit: str, path: str) -> bytes | None:
    """某個提交裡的檔案內容；不存在時是 None。"""
    listed = git("ls-tree", "-z", commit, "--", path)
    return git("cat-file", "blob", f"{commit}:{path}") if listed else None


def check_tree(head: str, folder: str) -> None:
    """資料夾裡只能有一般檔案：沒有連結、子模組與可執行檔，而且大小合理。"""
    for entry in filter(None, git("ls-tree", "-r", "-l", "-z", head, "--", f"{folder}/").split(b"\0")):
        meta, name = entry.split(b"\t", 1)
        mode, _, _, size = meta.split()
        path = name.decode("utf-8", "replace")
        if mode != b"100644":
            raise StoreError(f"{path!r} 不是一般檔案（連結、子模組或可執行檔都不收）")
        if int(size) > MAX_BLOB_BYTES:
            raise StoreError(f"{path!r} 超過 {MAX_BLOB_BYTES // 1024} KiB")
        if not OWN_FILE.fullmatch(path[len(folder) + 1 :]):
            raise StoreError(
                f"{path!r} 不是小工具專案需要的檔案；"
                "可以有的是 Cargo.toml、Cargo.lock、manifest.toml、README.md、CHANGELOG.md、LICENSE、src/、tests/、assets/"
            )


def manifest_version(data: bytes, widget_id: str) -> tuple[int, int, int]:
    try:
        widget = tomllib.loads(data.decode("utf-8"))["widget"]
        found, version = widget["id"], widget["version"]
    except (ValueError, KeyError, TypeError) as error:
        raise StoreError(f"{widget_id} 的 manifest.toml 讀不出 [widget] id 與 version") from error
    if found != widget_id:
        raise StoreError(f"manifest.toml 的 id 是 {found!r}，與資料夾 {widget_id} 不同")
    return fmt.version_key(str(version))


def check_owners(old: dict, new: dict, widget_id: str, author: str) -> None:
    """第一次提交：owners.json 只能多出自己這一筆。"""
    expected = {
        "maintainers": old["maintainers"],
        "widgets": {**old["widgets"], widget_id: {"owner": author}},
    }
    if new["maintainers"] != expected["maintainers"] or {
        key: {**value, "owner": value["owner"].lower()} for key, value in new["widgets"].items()
    } != {key: {**value, "owner": value["owner"].lower()} for key, value in expected["widgets"].items()}:
        raise StoreError(
            f'owners.json 只能加一行 "{widget_id}": {{ "owner": "{author}" }}，不能改其他內容'
        )


def check(base: str, head: str, author: str) -> list[str]:
    """回傳要用 `wgt check --store` 檢查的小工具 ID。"""
    for commit in (base, head):
        if not fmt.full(fmt.COMMIT, commit):
            raise StoreError("提交雜湊必須是 40 個十六進位字元")
    files = changed_files(base, head)
    if not files:
        raise StoreError("這個 PR 沒有改到任何檔案")
    owners = fmt.read_owners(show(base, "owners.json") or b"")
    maintainer = author.lower() in {name.lower() for name in owners["maintainers"]}
    if len(files) > MAX_CHANGED_FILES and not maintainer:
        raise StoreError(f"改了 {len(files)} 個檔案，超過 {MAX_CHANGED_FILES} 個")

    folders, others = set(), []
    for path in files:
        match = re.match(r"widgets/([^/]+)/", path)
        if match and fmt.WIDGET_ID.fullmatch(match[1]):
            folders.add(match[1])
        else:
            others.append(path)

    if maintainer:
        sensitive = [p for p in others if p.startswith((".github/", "tools/", "keys/", "toolchain.toml", "allowed-crates.toml"))]
        if sensitive:
            print(f"[注意] 改到檢查與發布流程，請另一位維護者仔細看: {sensitive}")
        if "owners.json" in others:
            fmt.read_owners(show(head, "owners.json") or b"")
        if "revoked.json" in others:
            fmt.read_revoked_file(show(head, "revoked.json") or b"")
    else:
        extra = [path for path in others if path != "owners.json"]
        if extra:
            raise StoreError(
                f"改到自己資料夾以外的檔案: {extra[:5]}；"
                "小工具只能放在 widgets/io.github.<你的帳號>.<名稱>/，其他檔案請開 issue 給維護者"
            )
        if len(folders) != 1:
            raise StoreError("一個 PR 只能放一個小工具")

    present = []
    for widget_id in sorted(folders):
        folder = f"widgets/{widget_id}"
        new = show(head, f"{folder}/manifest.toml")
        old = show(base, f"{folder}/manifest.toml")
        if new is None:
            if not maintainer:
                raise StoreError(f"{folder} 沒有 manifest.toml；要下架請開 issue 給維護者")
            continue
        check_tree(head, folder)
        version = manifest_version(new, widget_id)
        if old is not None and version <= manifest_version(old, widget_id):
            raise StoreError(f"{widget_id} 的版本要比現在的高（manifest.toml 的 version）")
        if not maintainer:
            check_author(owners, base, head, widget_id, author, "owners.json" in others)
        elif widget_id not in fmt.read_owners(show(head, "owners.json") or b"")["widgets"]:
            raise StoreError(f"owners.json 沒有 {widget_id}")
        present.append(widget_id)
    return present


def check_author(owners: dict, base: str, head: str, widget_id: str, author: str, owners_changed: bool) -> None:
    if widget_id in owners["widgets"]:
        if not fmt.may_publish(owners, widget_id, author):
            raise StoreError(f"{widget_id} 的擁有者不是 {author}")
        if owners_changed:
            raise StoreError("更新小工具時不能改 owners.json；要加共同編輯者或轉讓，請開 issue")
        return
    account = fmt.WIDGET_ID.fullmatch(widget_id)[1]
    if account != author.lower():
        raise StoreError(f"ID 裡的帳號是 {account}，但送出 PR 的是 {author}")
    new = fmt.read_owners(show(head, "owners.json") or b"")
    check_owners(owners, new, widget_id, author)


def main() -> None:
    parser = argparse.ArgumentParser(description="檢查 PR 的範圍")
    parser.add_argument("--base", required=True)
    parser.add_argument("--head", required=True)
    parser.add_argument("--author", required=True)
    args = parser.parse_args()
    if not re.fullmatch(r"[A-Za-z0-9-]{1,39}(\[bot\])?", args.author):
        raise StoreError("GitHub 帳號格式不正確")
    widgets = check(args.base, args.head, args.author)
    fmt.write_output("widgets", json.dumps(widgets))
    print("[通過] PR 的範圍正確")


if __name__ == "__main__":
    fmt.run_tool(main)
