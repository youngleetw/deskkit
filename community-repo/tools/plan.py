"""合併後決定要做什麼：哪些小工具要建置、它們經過哪個 PR 審查。

- 讀上一份索引並驗證簽章；第一次發布沒有上一份，必須明確加上 --initial，避免把「讀不到」當成「沒有」。
- 只建置版本與索引不同的小工具；已撤銷的版本不再建置。
- 再核對一次合併的 PR 是由擁有者或維護者送出的，不只依賴 PR 當時的檢查。

用法: python tools/plan.py --repo <擁有者/倉庫> --previous <資料夾> --out plan.json [--initial]
"""

from __future__ import annotations

import argparse
import json
import subprocess
import tomllib
from pathlib import Path
from typing import Callable

import store_format as fmt
from store_format import StoreError

ROOT = Path(__file__).resolve().parent.parent


def load_previous(folder: Path, repo: str, public_key: bytes, initial: bool) -> dict | None:
    """上一份索引；簽章與內容都要正確。"""
    index, signature = folder / "index.json", folder / "index.json.sig"
    if not index.exists() and not signature.exists():
        if not initial:
            raise StoreError("找不到上一份索引；確定是第一次發布時，手動執行並勾選 initial")
        return None
    if initial:
        raise StoreError("已經有索引了，不能再當成第一次發布")
    if not index.exists() or not signature.exists():
        raise StoreError("上一份索引或它的簽章不見了")
    data = index.read_bytes()
    fmt.verify_signature(data, signature.read_bytes(), public_key)
    return fmt.validate_index(data, repo)


def repo_versions(root: Path) -> dict[str, str]:
    """倉庫裡每個小工具的版本。"""
    result = {}
    for folder in sorted((root / "widgets").iterdir()):
        if not folder.is_dir():
            continue
        if not fmt.WIDGET_ID.fullmatch(folder.name):
            raise StoreError(f"widgets/{folder.name} 不是正確的 ID")
        widget = tomllib.loads((folder / "manifest.toml").read_text("utf-8"))["widget"]
        if widget["id"] != folder.name:
            raise StoreError(f"widgets/{folder.name} 的 manifest.toml 寫的是 {widget['id']!r}")
        fmt.version_key(widget["version"])
        result[folder.name] = widget["version"]
    return result


def widgets_to_build(versions: dict[str, str], previous: dict | None, revoked: set[tuple[str, str]]) -> list[str]:
    published = {w["id"]: w["latest"]["version"] for w in (previous or {"widgets": []})["widgets"]}
    build = []
    for widget_id, version in versions.items():
        if (widget_id, version) in revoked:
            continue
        old = published.get(widget_id)
        if old is not None and fmt.version_key(version) < fmt.version_key(old):
            raise StoreError(f"{widget_id} 的版本 {version} 比已發布的 {old} 低")
        if old != version:
            build.append(widget_id)
    return build


def last_commit(root: Path, widget_id: str) -> str:
    result = subprocess.run(
        ["git", "log", "-1", "--format=%H", "--", f"widgets/{widget_id}"],
        cwd=root, capture_output=True, check=True, text=True,
    )
    commit = result.stdout.strip()
    if not fmt.full(fmt.COMMIT, commit):
        raise StoreError(f"找不到最後改到 {widget_id} 的提交")
    return commit


def github_pulls(repo: str, commit: str) -> list[dict]:
    """包含某個提交的 PR（`gh` 讀 GH_TOKEN）。"""
    result = subprocess.run(
        ["gh", "api", f"repos/{repo}/commits/{commit}/pulls"], capture_output=True, check=False
    )
    if result.returncode != 0:
        raise StoreError(f"問不到 {commit} 屬於哪個 PR")
    pulls = fmt.parse_json(result.stdout)
    return pulls if isinstance(pulls, list) else []


def merged_pull(pulls: list[dict], commit: str, base: str) -> tuple[int, str]:
    """合併到 main 的那個 PR：號碼與送出的人。"""
    merged = [p for p in pulls if p.get("merged_at") and p.get("base", {}).get("ref") == base]
    if len(merged) != 1:
        raise StoreError(f"提交 {commit} 不是經由剛好一個合併的 PR 進來的，不發布")
    number, login = merged[0].get("number"), (merged[0].get("user") or {}).get("login")
    if type(number) is not int or not isinstance(login, str):
        raise StoreError(f"提交 {commit} 的 PR 資料不完整")
    return number, login


def make_plan(
    root: Path, repo: str, previous: dict | None, pulls: Callable[[str, str], list[dict]], base: str = "main"
) -> dict:
    owners = fmt.read_owners((root / "owners.json").read_bytes())
    entries, withdrawn, revoked = fmt.read_revoked_file((root / "revoked.json").read_bytes())
    versions = repo_versions(root)
    build = widgets_to_build(versions, previous, revoked)
    reviews = {}
    for widget_id in build:
        if widget_id not in owners["widgets"]:
            raise StoreError(f"owners.json 沒有 {widget_id}")
        commit = last_commit(root, widget_id)
        number, login = merged_pull(pulls(repo, commit), commit, base)
        if not fmt.may_publish(owners, widget_id, login):
            raise StoreError(f"{widget_id} 的 PR #{number} 是 {login} 送的，不是擁有者")
        reviews[widget_id] = number
    old = previous or {"widgets": [], "revoked": [], "revocations_withdrawn": []}
    changed = (
        bool(build)
        or previous is None
        or old["revoked"] != entries
        or old.get("revocations_withdrawn", []) != withdrawn
        or any(w["id"] not in versions for w in old["widgets"])
        or any((w["id"], w["latest"]["version"]) in revoked for w in old["widgets"])
    )
    return {"build": build, "reviews": reviews, "changed": changed}


def main() -> None:
    parser = argparse.ArgumentParser(description="決定要建置與發布什麼")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--initial", action="store_true")
    args = parser.parse_args()
    key = fmt.read_public_key(ROOT / "keys" / "index.pub")
    previous = load_previous(args.previous, args.repo, key, args.initial)
    plan = make_plan(ROOT, args.repo, previous, github_pulls)
    args.out.write_bytes(fmt.encode(plan))
    fmt.write_output("widgets", json.dumps(plan["build"]))
    fmt.write_output("changed", "true" if plan["changed"] else "false")


if __name__ == "__main__":
    fmt.run_tool(main)
