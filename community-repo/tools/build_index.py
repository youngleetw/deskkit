"""產生下一份 index.json（尚未簽章）與要上傳的檔案清單。

- 沒有重新建置的小工具沿用上一份索引的內容；重新建置的由 `wgt describe` 讀出清單內容，加上檔案的雜湊。
- 套件裡的 manifest.toml 必須與倉庫裡的逐位元組相同，而且套件只能有 manifest.toml 與 widget.wasm。
- 被撤銷的版本不列在清單裡。

用法: python tools/build_index.py --repo <擁有者/倉庫> --commit <提交> --plan plan.json
        --previous <資料夾> --built <資料夾> --wgt <wgt.exe> --out <資料夾> [--initial]
"""

from __future__ import annotations

import argparse
import datetime
import io
import shutil
import subprocess
import zipfile
from pathlib import Path
from typing import Callable

import plan as planner
import store_format as fmt
from store_format import StoreError

ROOT = Path(__file__).resolve().parent.parent
PACKAGE_FILES = {"manifest.toml": 256 * 1024, "widget.wasm": fmt.MAX_FILE_BYTES}


def describe_with(wgt: Path) -> Callable[[Path], dict]:
    def describe(project: Path) -> dict:
        result = subprocess.run([str(wgt), "describe", str(project)], capture_output=True, check=False)
        if result.returncode != 0:
            raise StoreError(f"wgt 讀不懂 {project.name} 的 manifest.toml")
        facts = fmt.parse_json(result.stdout)
        if not isinstance(facts, dict):
            raise StoreError("wgt describe 的輸出不正確")
        return facts

    return describe


def read_file(path: Path) -> bytes:
    if not path.is_file() or path.is_symlink():
        raise StoreError(f"找不到 {path}")
    if not 0 < path.stat().st_size <= fmt.MAX_FILE_BYTES:
        raise StoreError(f"{path.name} 的大小超出範圍")
    return path.read_bytes()


def package_contents(data: bytes) -> dict[str, bytes]:
    """`.dkwidget` 裡的兩個檔案。"""
    try:
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            infos = archive.infolist()
            if sorted(info.filename for info in infos) != sorted(PACKAGE_FILES):
                raise StoreError("套件只能有 manifest.toml 與 widget.wasm")
            contents = {}
            for info in infos:
                limit = PACKAGE_FILES[info.filename]
                with archive.open(info) as file:
                    contents[info.filename] = file.read(limit + 1)
                if len(contents[info.filename]) > limit:
                    raise StoreError(f"套件裡的 {info.filename} 太大")
            return contents
    except (zipfile.BadZipFile, NotImplementedError, RuntimeError, EOFError) as error:
        raise StoreError("套件不是正確的 zip") from error


def check_previews(data: bytes, styles: list[dict]) -> None:
    """預覽圖的檔名要剛好是每種樣式 × 尺寸 × 主題，大小不超過 DeskKit 端的上限。"""
    expected = {
        f"{style['value']}_{size}_{theme}.png"
        for style in styles
        for size in style["sizes"]
        for theme in ("dark", "light")
    }
    try:
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            infos = archive.infolist()
    except zipfile.BadZipFile as error:
        raise StoreError("previews.zip 不是正確的 zip") from error
    names = [info.filename for info in infos]
    if len(names) > 224 or len(set(names)) != len(names) or set(names) != expected:
        raise StoreError("previews.zip 的檔名與樣式不符")
    if any(i.file_size > 1024 * 1024 for i in infos) or sum(i.file_size for i in infos) > 4 * 1024 * 1024:
        raise StoreError("previews.zip 解開後太大")


def widget_entry(
    root: Path, repo: str, commit: str, widget_id: str, owner: str, review: int,
    built: Path, today: str, describe: Callable[[Path], dict],
) -> tuple[dict, dict[str, bytes]]:
    """索引裡的一筆，以及要上傳到 Release 的檔案。"""
    project = root / "widgets" / widget_id
    facts = describe(project)
    if facts.get("id") != widget_id:
        raise StoreError(f"{widget_id} 的 manifest.toml 寫的是 {facts.get('id')!r}")
    version = facts["version"]
    fmt.version_key(version)
    name = fmt.package_name(widget_id, version)
    package, previews = read_file(built / name), read_file(built / "previews.zip")
    contents = package_contents(package)
    if contents["manifest.toml"] != (project / "manifest.toml").read_bytes():
        raise StoreError(f"{widget_id} 套件裡的 manifest.toml 與倉庫不同")
    check_previews(previews, facts["styles"])

    def file(asset: str, data: bytes) -> dict:
        return {"url": fmt.asset_url(repo, widget_id, version, asset), "size": len(data), "sha256": fmt.sha256(data)}

    entry = {
        "id": widget_id,
        **{key: facts[key] for key in ("name", "description", "category")},
        "owner": owner,
        "license": facts["license"],
        "source": f"https://github.com/{repo}/tree/{commit}/widgets/{widget_id}",
        "review": f"https://github.com/{repo}/pull/{review}",
        "latest": {
            "version": version,
            "published": today,
            "min_host_version": facts["min_host_version"],
            "wit_version": facts["wit_version"],
            "package": file(name, package),
            "manifest_sha256": fmt.sha256(contents["manifest.toml"]),
            "wasm_sha256": fmt.sha256(contents["widget.wasm"]),
            "permissions": facts["permissions"],
            "styles": facts["styles"],
            "previews": file("previews.zip", previews),
        },
    }
    return entry, {name: package, "previews.zip": previews}


def build(
    root: Path, repo: str, commit: str, plan: dict, previous: dict | None, built: Path,
    now: datetime.datetime, describe: Callable[[Path], dict],
) -> tuple[bytes, dict[str, dict[str, bytes]]]:
    """回傳索引的位元組，以及每個 Release 標籤要上傳的檔案。"""
    if not fmt.full(fmt.COMMIT, commit):
        raise StoreError("提交雜湊必須是 40 個十六進位字元")
    owners = fmt.read_owners((root / "owners.json").read_bytes())["widgets"]
    entries, withdrawn, revoked_versions = fmt.read_revoked_file((root / "revoked.json").read_bytes())
    versions = planner.repo_versions(root)
    old = {w["id"]: w for w in (previous or {"widgets": []})["widgets"]}
    # 計畫由前一個工作交來：重算一次，不照單全收
    if plan["build"] != planner.widgets_to_build(versions, previous, revoked_versions):
        raise StoreError("建置計畫與倉庫內容不符")
    widgets, releases = [], {}
    for widget_id, version in versions.items():
        if (widget_id, version) in revoked_versions:
            continue
        if widget_id in plan["build"]:
            entry, files = widget_entry(
                root, repo, commit, widget_id, owners[widget_id]["owner"], plan["reviews"][widget_id],
                built / f"widget-{widget_id}", now.strftime("%Y-%m-%d"), describe,
            )
            releases[fmt.tag_name(widget_id, version)] = files
        else:
            # 轉讓後顯示新的擁有者；其餘沿用
            entry = {**old[widget_id], "owner": owners[widget_id]["owner"]}
        widgets.append(entry)
    index = {
        "schema": fmt.SCHEMA,
        "sequence": (previous or {"sequence": 0})["sequence"] + 1,
        "generated": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "widgets": widgets,
        "revoked": entries,
    }
    if withdrawn:
        index["revocations_withdrawn"] = withdrawn
    # 消失的撤銷要明確取消，否則使用者那邊仍然有效
    before = {h for e in (previous or {"revoked": []})["revoked"] for h in e["wasm_sha256"]}
    gone = before - {h for e in entries for h in e["wasm_sha256"]} - set(withdrawn)
    if gone:
        raise StoreError(f"{sorted(gone)} 從 revoked.json 消失了；要取消撤銷請放進 withdrawn")
    data = fmt.encode(index)
    fmt.validate_index(data, repo)
    return data, releases


def summary(previous: dict | None, data: bytes) -> str:
    """給核准簽章的人看的差異。"""
    index = fmt.parse_json(data)
    old = {w["id"]: w["latest"] for w in (previous or {"widgets": []})["widgets"]}
    new = {w["id"]: w["latest"] for w in index["widgets"]}
    lines = [f"索引 {(previous or {'sequence': 0})['sequence']} -> {index['sequence']}"]
    for widget_id, latest in new.items():
        before = old.get(widget_id)
        if before is None:
            lines.append(f"新增 {widget_id} {latest['version']}")
        elif before["version"] != latest["version"]:
            lines.append(f"更新 {widget_id} {before['version']} -> {latest['version']}")
            if before["permissions"] != latest["permissions"]:
                lines.append(f"  權限改變: {before['permissions']} -> {latest['permissions']}")
    lines += [f"移除 {widget_id}" for widget_id in old if widget_id not in new]
    lines += [f"撤銷中 {e['id']}: {len(e['wasm_sha256'])} 個檔案" for e in index["revoked"]]
    lines += [f"取消撤銷 {h}" for h in index.get("revocations_withdrawn", [])]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description="產生索引")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--built", type=Path, required=True)
    parser.add_argument("--wgt", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--summary", type=Path)
    parser.add_argument("--initial", action="store_true")
    args = parser.parse_args()
    key = fmt.read_public_key(ROOT / "keys" / "index.pub")
    previous = planner.load_previous(args.previous, args.repo, key, args.initial)
    data, releases = build(
        ROOT, args.repo, args.commit, fmt.read_json(args.plan), previous, args.built,
        datetime.datetime.now(datetime.timezone.utc), describe_with(args.wgt.resolve()),
    )
    if args.out.exists():
        shutil.rmtree(args.out)
    args.out.mkdir(parents=True)
    (args.out / "index.json").write_bytes(data)
    for tag, files in releases.items():
        folder = args.out / "releases" / tag
        folder.mkdir(parents=True)
        for name, content in files.items():
            (folder / name).write_bytes(content)
    text = summary(previous, data)
    print(text)
    if args.summary:
        with args.summary.open("a", encoding="utf-8", newline="\n") as file:
            file.write(f"```text\n{text}\n```\n")


if __name__ == "__main__":
    fmt.run_tool(main)
