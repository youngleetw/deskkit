"""產生 tests/golden/：給 DeskKit 端測試用的索引樣本。

金鑰是這次執行才產生的，只存在記憶體與暫存檔；留下來的只有公鑰，所以每次重做全部簽章都會換掉。
格式改變時才需要重做：

    wgt check widgets/io.github.deskkit-widgets.water --store --skip-tests --out <資料夾>
    python tests/make_golden.py --built <資料夾> --wgt <wgt.exe>
"""

from __future__ import annotations

import argparse
import copy
import datetime
import shutil
import tempfile
from pathlib import Path

from support import REPO, ROOT, make_key

import build_index
import sign_index
import store_format as fmt

GOLDEN = ROOT / "tests" / "golden"
WATER = "io.github.deskkit-widgets.water"
COMMIT = "0123456789abcdef0123456789abcdef01234567"
HOST, WIT = "0.12.0", "0.6.0"
NOW = datetime.datetime(2026, 12, 25, 2, 12, tzinfo=datetime.timezone.utc)
SEEN = 4
REVOKED_HASH = fmt.sha256("被撤銷的舊版".encode())
OTHER_HASH = fmt.sha256("另一個檔案".encode())


def main() -> None:
    parser = argparse.ArgumentParser(description="產生樣本")
    parser.add_argument("--built", type=Path, required=True)
    parser.add_argument("--wgt", type=Path, required=True)
    args = parser.parse_args()
    if GOLDEN.exists():
        shutil.rmtree(GOLDEN)
    GOLDEN.mkdir()
    with tempfile.TemporaryDirectory() as folder:
        private, public = make_key(Path(folder))
    entry, files = build_index.widget_entry(
        ROOT, REPO, COMMIT, WATER, "deskkit-widgets", 12, args.built, "2026-12-24",
        build_index.describe_with(args.wgt.resolve()),
    )
    entry["latest"]["min_host_version"] = HOST
    revocation = {
        "id": "io.github.sample-dev.example", "wasm_sha256": [REVOKED_HASH],
        "reason": "樣本：會把使用者帶到誤導的網站", "date": "2026-12-20",
    }
    good = {
        "schema": 1, "sequence": SEEN + 1, "generated": NOW.strftime("%Y-%m-%dT%H:%M:%SZ"),
        "widgets": [entry], "revoked": [revocation],
    }
    for name, data in files.items():
        (GOLDEN / "files").mkdir(exist_ok=True)
        (GOLDEN / "files" / name).write_bytes(data)
    cases = []

    def case(name: str, expect: str, why: str, change=None, *, revoked=(REVOKED_HASH,), installable=(WATER,),
             tamper=None, generator_accepts: bool | None = None) -> None:
        """`expect`：accept 整份接受；reject_list 只拒絕小工具清單；reject 整份不採用（含撤銷）。"""
        index = copy.deepcopy(good)
        if change:
            change(index, index["widgets"][0], index["widgets"][0]["latest"])
        data = fmt.encode(index)
        signature = sign_index.sign(data, private, public)
        if tamper:
            data, signature = tamper(data, signature)
        out = GOLDEN / name
        out.mkdir()
        (out / "index.json").write_bytes(data)
        (out / "index.json.sig").write_bytes(signature)
        cases.append({
            "name": name, "expect": expect, "why": why,
            "revoked": [] if expect == "reject" else sorted(revoked),
            "installable": sorted(installable) if expect == "accept" else [],
            "generator_accepts": (expect == "accept") if generator_accepts is None else generator_accepts,
        })

    def put(target: str, key: str, value: object):
        def change(index: dict, widget: dict, latest: dict) -> None:
            {"index": index, "widget": widget, "latest": latest, "permissions": latest["permissions"]}[target][key] = value
        return change

    def unknown_channel(min_host: str):
        def change(_index: dict, _widget: dict, latest: dict) -> None:
            latest["permissions"]["telemetry"] = ["future.sensor"]
            latest["min_host_version"] = min_host
        return change

    case("valid", "accept", "正確的索引；files/ 裡的兩個檔案與它的雜湊相符")
    case("bad-signature", "reject", "內容在簽章之後改過一個字", tamper=lambda d, s: (d.replace(b"MIT", b"mit").replace(b"Apache", b"apache"), s))
    case("short-signature", "reject", "簽章不是 64 個位元組", tamper=lambda d, s: (d, s[:-1]))
    case("newer-schema", "reject", "看不懂的 schema", put("index", "schema", 2))
    case("old-sequence", "reject", f"sequence 比看過的 {SEEN} 小（重放舊索引）", put("index", "sequence", SEEN - 1),
         generator_accepts=True)
    case("no-widgets", "accept", "清單是空的，撤銷仍然有效", lambda i, _w, _l: i["widgets"].clear(), installable=())
    case("other-repo-url", "reject_list", "套件的網址在別的倉庫",
         lambda _i, _w, l: l["package"].update(url=l["package"]["url"].replace(REPO, "someone-else/widgets")))
    case("source-without-commit", "reject_list", "source 指到分支而不是完整的提交雜湊",
         put("widget", "source", f"https://github.com/{REPO}/tree/main/widgets/{WATER}"))
    case("prerelease-version", "reject_list", "版本帶有後綴", put("latest", "version", "1.0.0-rc.1"))
    case("uppercase-hash", "reject_list", "雜湊用了大寫", lambda _i, _w, l: l.update(wasm_sha256=l["wasm_sha256"].upper()))
    case("official-id", "reject_list", "用了官方保留的 ID 前綴", put("widget", "id", "com.deskkit.water"))
    case("hidden-character", "reject_list", "名稱裡有改變文字方向的字元", put("widget", "name", "喝水\u202e紀錄"))
    case("duplicate-widget", "reject_list", "同一個 ID 出現兩次",
         lambda i, w, _l: i["widgets"].append(copy.deepcopy(w)))
    case("clashing-styles", "reject_list", "兩個樣式的 value 只差大小寫",
         lambda _i, _w, l: l["styles"].append({**l["styles"][0], "value": l["styles"][0]["value"].upper()}))
    case("network-permission", "reject_list", "permissions 有不認得的欄位（連網）", put("permissions", "network_http", ["example.com"]))
    case("large-package", "reject_list", "套件超過 2 MiB", lambda _i, _w, l: l["package"].update(size=fmt.MAX_FILE_BYTES + 1))
    # 產生器不認識頻道名稱（那是 `wgt` 解析清單時檢查的），所以格式檢查會放行
    case("unknown-channel-newer-host", "accept", "這一版不認識的頻道，但小工具本來就要更新的 DeskKit：列出，不能安裝",
         unknown_channel("99.0.0"), installable=(), generator_accepts=True)
    case("unknown-channel-same-host", "reject_list", "這一版不認識的頻道，min_host_version 卻說裝得上；撤銷仍然要套用",
         unknown_channel(HOST), generator_accepts=True)
    case("withdrawn", "accept", "明確取消撤銷", lambda i, _w, _l: i.update(revoked=[], revocations_withdrawn=[OTHER_HASH]), revoked=())
    case("revoked-and-withdrawn", "accept", "同一個雜湊同時撤銷與取消：以撤銷為準（產生器不會產生這種索引）",
         put("index", "revocations_withdrawn", [REVOKED_HASH]), generator_accepts=False)
    (GOLDEN / "golden.json").write_bytes(fmt.encode({
        "repo": REPO, "public_key": public.hex(), "host_version": HOST, "wit_version": WIT, "seen_sequence": SEEN,
        "files": {"package": f"files/{fmt.package_name(WATER, entry['latest']['version'])}", "previews": "files/previews.zip"},
        "cases": cases,
    }))
    (GOLDEN / "README.md").write_text(
        "# 索引樣本\n\n由 `tests/make_golden.py` 產生，不要手動修改。`golden.json` 列出倉庫名稱、公鑰、假設的 DeskKit 與 WIT\n"
        "版本、已看過的 `sequence`，以及每個樣本的預期結果：\n\n"
        "- `accept`：整份接受；`installable` 是可以安裝的小工具。\n"
        "- `reject_list`：不採用小工具清單，但 `revoked` 仍然要套用。\n"
        "- `reject`：整份不採用。\n\n"
        "`generator_accepts` 是倉庫自己的格式檢查（`tools/store_format.py`）是否放行。\n"
        "簽章用的私鑰在產生後就丟掉了，不在任何地方。\n",
        "utf-8", newline="\n",
    )
    print(f"[OK] {len(cases)} 個樣本 -> {GOLDEN}")


if __name__ == "__main__":
    fmt.run_tool(main)
