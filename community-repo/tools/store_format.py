"""社群倉庫的索引格式：驗證規則與共用的小工具。

規格是 DeskKit 儲存庫的 docs/WIDGET_STORE_DESIGN.md 3.2。這裡的檢查與 DeskKit 端相同或更嚴；
產生、簽章、發布三個步驟各自呼叫一次 validate_index，不相信前一步的結果。
只用 Python 標準函式庫，不必安裝任何套件。
"""

from __future__ import annotations

import datetime
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import unicodedata
from pathlib import Path

SCHEMA = 1
MAX_INDEX_BYTES = 2 * 1024 * 1024
MAX_FILE_BYTES = 2 * 1024 * 1024
MAX_WIDGETS = 2000
MAX_STYLES = 16
SIGNATURE_BYTES = 64
INDEX_PATH = "v1/index.json"
SIGNATURE_PATH = "v1/index.json.sig"

SIZES = {
    "narrow_1x2", "short_2x1", "small_2x2", "medium_4x2", "tall_2x4", "large_4x4", "xlarge_6x4",
}
CATEGORIES = {
    "system", "storage", "power", "time", "focus", "media", "life", "finance", "ai", "tools",
}
HOST_ACTIONS = {"media.control", "audio.control"}

ACCOUNT = re.compile(r"[a-z0-9](?:-?[a-z0-9])*")
WIDGET_ID = re.compile(r"io\.github\.([a-z0-9](?:-?[a-z0-9])*)\.([a-z0-9](?:[a-z0-9_-]*[a-z0-9])?)")
VERSION = re.compile(r"(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})\.(0|[1-9]\d{0,8})")
SHA256 = re.compile(r"[0-9a-f]{64}")
COMMIT = re.compile(r"[0-9a-f]{40}")
REPO = re.compile(r"[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9._-]+")
LICENSE = re.compile(r"[A-Za-z0-9.+ -]{1,64}")
STYLE = re.compile(r"[A-Za-z0-9_-]{1,64}")
CHANNEL = re.compile(r"[a-z0-9_.]{1,64}")
DOMAIN = re.compile(r"(?:\*\.)?(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z](?:[a-z0-9-]*[a-z0-9])?")


class StoreError(Exception):
    """給人看的錯誤；工具印出訊息後以失敗結束。"""


def full(pattern: re.Pattern[str], text: object) -> bool:
    return isinstance(text, str) and pattern.fullmatch(text) is not None


def version_key(text: str) -> tuple[int, int, int]:
    match = VERSION.fullmatch(text)
    if not match:
        raise StoreError(f"版本 {text!r} 不是三個數字")
    return (int(match[1]), int(match[2]), int(match[3]))


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def fold_name(name: str) -> str:
    """比對名稱：不看空白、大小寫與全半形。"""
    return "".join(unicodedata.normalize("NFKC", name).casefold().split())


def tag_name(widget_id: str, version: str) -> str:
    return f"{widget_id}-{version}"


def package_name(widget_id: str, version: str) -> str:
    return f"{widget_id.rsplit('.', 1)[1]}-{version}.dkwidget"


def asset_url(repo: str, widget_id: str, version: str, name: str) -> str:
    return f"https://github.com/{repo}/releases/download/{tag_name(widget_id, version)}/{name}"


def read_json(path: Path) -> object:
    try:
        return parse_json(path.read_bytes())
    except OSError as error:
        raise StoreError(f"讀不到 {path}: {error}") from error


def parse_json(data: bytes) -> object:
    def unique(pairs: list[tuple[str, object]]) -> dict[str, object]:
        result = dict(pairs)
        if len(result) != len(pairs):
            raise StoreError("JSON 裡有重複的鍵")
        return result

    try:
        return json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    except (ValueError, RecursionError) as error:
        raise StoreError(f"不是正確的 JSON: {error}") from error


def encode(value: object) -> bytes:
    return (json.dumps(value, ensure_ascii=False, indent=2) + "\n").encode("utf-8")


# ---- 索引驗證 ----


class _Checker:
    def __init__(self, repo: str) -> None:
        if not full(REPO, repo):
            raise StoreError(f"倉庫名稱 {repo!r} 不正確")
        self.repo = repo

    @staticmethod
    def require(ok: bool, where: str, what: str) -> None:
        if not ok:
            raise StoreError(f"{where}: {what}")

    def keys(self, value: object, where: str, names: set[str], optional: set[str] = frozenset()) -> dict:
        self.require(isinstance(value, dict), where, "必須是物件")
        assert isinstance(value, dict)
        missing, extra = names - value.keys(), value.keys() - names - optional
        self.require(not missing, where, f"缺少 {sorted(missing)}")
        self.require(not extra, where, f"多了 {sorted(extra)}")
        return value

    def text(self, value: object, where: str, limit: int) -> None:
        self.require(isinstance(value, str), where, "必須是文字")
        assert isinstance(value, str)
        self.require(0 < len(value.strip()) and len(value) <= limit, where, f"要有 1 到 {limit} 字")
        # Cc 控制、Cf 格式（零寬、雙向控制）、Co 私用、Cs 代理、Cn 未指定、Zl/Zp 換行
        hidden = {"Cc", "Cf", "Co", "Cs", "Cn", "Zl", "Zp"}
        self.require(
            not any(unicodedata.category(c) in hidden for c in value), where, "含有看不見的字元"
        )

    def matches(self, value: object, where: str, pattern: re.Pattern[str]) -> None:
        self.require(full(pattern, value), where, f"格式不正確: {value!r}")

    def date(self, value: object, where: str) -> None:
        self.matches(value, where, re.compile(r"\d{4}-\d{2}-\d{2}"))
        try:
            datetime.date.fromisoformat(str(value))
        except ValueError as error:
            raise StoreError(f"{where}: 沒有這一天 {value!r}") from error

    def names(self, value: object, where: str, pattern: re.Pattern[str], known: set[str] | None = None) -> list:
        self.require(isinstance(value, list), where, "必須是陣列")
        assert isinstance(value, list)
        self.require(len(value) <= 32, where, "超過 32 項")
        for item in value:
            self.matches(item, where, pattern)
            self.require(known is None or item in known, where, f"不認識 {item!r}")
        self.require(len(set(value)) == len(value), where, "有重複")
        return value

    def hashes(self, value: object) -> set[str]:
        self.require(isinstance(value, list) and len(value) <= MAX_WIDGETS, "雜湊", "必須是陣列，最多 2000 項")
        assert isinstance(value, list)
        for item in value:
            self.matches(item, "雜湊", SHA256)
        self.require(len(set(value)) == len(value), "雜湊", "有重複")
        return set(value)

    def file(self, value: object, where: str, url: str) -> None:
        entry = self.keys(value, where, {"url", "size", "sha256"})
        self.require(entry["url"] == url, where, f"網址應該是 {url}")
        size = entry["size"]
        self.require(
            type(size) is int and 0 < size <= MAX_FILE_BYTES, where, f"大小 {size!r} 超出範圍"
        )
        self.matches(entry["sha256"], where, SHA256)

    def styles(self, value: object, where: str) -> None:
        self.require(isinstance(value, list), where, "必須是陣列")
        assert isinstance(value, list)
        self.require(1 <= len(value) <= MAX_STYLES, where, f"要有 1 到 {MAX_STYLES} 種")
        seen: dict[str, str] = {}
        for style in value:
            self.keys(style, where, {"value", "label", "sizes"})
            self.matches(style["value"], where, STYLE)
            self.text(style["label"], where, 32)
            sizes = self.names(style["sizes"], where, STYLE, SIZES)
            self.require(bool(sizes), where, f"樣式「{style['label']}」沒有尺寸")
            other = seen.setdefault(style["value"].lower(), style["label"])
            self.require(
                other is style["label"],
                where,
                f"樣式「{other}」與「{style['label']}」的值都是 {style['value']!r}（不分大小寫）",
            )

    def widget(self, value: object) -> None:
        names = {"id", "name", "description", "category", "owner", "license", "source", "review", "latest"}
        widget = self.keys(value, "小工具", names)
        widget_id = widget["id"]
        self.matches(widget_id, "id", WIDGET_ID)
        where = str(widget_id)
        self.require(len(where) <= 100, where, "ID 太長")
        self.text(widget["name"], f"{where} name", 64)
        self.text(widget["description"], f"{where} description", 200)
        self.require(widget["category"] in CATEGORIES, where, f"不認識類別 {widget['category']!r}")
        self.matches(widget["owner"], f"{where} owner", re.compile(r"(?i:%s)" % ACCOUNT.pattern))
        self.matches(widget["license"], f"{where} license", LICENSE)
        prefix, suffix = f"https://github.com/{self.repo}/tree/", f"/widgets/{where}"
        source = widget["source"]
        self.require(
            isinstance(source, str)
            and source.startswith(prefix)
            and source.endswith(suffix)
            and full(COMMIT, source[len(prefix) : -len(suffix)]),
            where,
            f"source 應該是 {prefix}<完整提交雜湊>{suffix}",
        )
        review = re.compile(re.escape(f"https://github.com/{self.repo}/pull/") + r"[1-9]\d{0,9}")
        self.matches(widget["review"], f"{where} review", review)
        self.latest(widget["latest"], where)

    def latest(self, value: object, where: str) -> None:
        latest = self.keys(
            value,
            f"{where} latest",
            {
                "version", "published", "min_host_version", "wit_version", "package",
                "manifest_sha256", "wasm_sha256", "permissions", "styles", "previews",
            },
        )
        for key in ("version", "min_host_version", "wit_version"):
            self.matches(latest[key], f"{where} {key}", VERSION)
        self.date(latest["published"], f"{where} published")
        version = latest["version"]
        package = asset_url(self.repo, where, version, package_name(where, version))
        self.file(latest["package"], f"{where} package", package)
        self.file(latest["previews"], f"{where} previews", asset_url(self.repo, where, version, "previews.zip"))
        for key in ("manifest_sha256", "wasm_sha256"):
            self.matches(latest[key], f"{where} {key}", SHA256)
        permissions = self.keys(
            latest["permissions"],
            f"{where} permissions",
            {"telemetry", "filesystem", "clipboard_write", "open_uri_domains", "host_actions"},
        )
        # 頻道名稱由釘住版本的 `wgt` 解析清單時檢查，這裡只看格式
        self.names(permissions["telemetry"], f"{where} telemetry", CHANNEL)
        self.require(
            permissions["filesystem"] in ("none", "isolated_data"), where, "filesystem 不正確"
        )
        self.require(type(permissions["clipboard_write"]) is bool, where, "clipboard_write 不正確")
        self.names(permissions["open_uri_domains"], f"{where} open_uri_domains", DOMAIN)
        self.names(permissions["host_actions"], f"{where} host_actions", CHANNEL, HOST_ACTIONS)
        self.styles(latest["styles"], f"{where} styles")


def validate_index(data: bytes, repo: str) -> dict:
    """驗證索引的原始位元組；回傳解析後的內容。任何一項不合都丟出 StoreError。"""
    if len(data) > MAX_INDEX_BYTES:
        raise StoreError(f"索引有 {len(data)} 位元組，超過 {MAX_INDEX_BYTES}")
    check = _Checker(repo)
    index = parse_json(data)
    index = check.keys(
        index,
        "索引",
        {"schema", "sequence", "generated", "widgets", "revoked"},
        {"revocations_withdrawn"},
    )
    check.require(type(index["schema"]) is int and index["schema"] == SCHEMA, "schema", "只支援 1")
    sequence = index["sequence"]
    check.require(type(sequence) is int and 1 <= sequence < 2**53, "sequence", "必須是正整數")
    check.matches(index["generated"], "generated", re.compile(r"\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ"))
    try:
        datetime.datetime.strptime(str(index["generated"]), "%Y-%m-%dT%H:%M:%SZ")
    except ValueError as error:
        raise StoreError(f"generated: {error}") from error
    widgets, revoked = index["widgets"], index["revoked"]
    check.require(isinstance(widgets, list) and len(widgets) <= MAX_WIDGETS, "widgets", "必須是陣列，最多 2000 項")
    ids: set[str] = set()
    names: dict[str, str] = {}
    for widget in widgets:
        check.widget(widget)
        check.require(widget["id"] not in ids, widget["id"], "重複")
        ids.add(widget["id"])
        other = names.setdefault(fold_name(widget["name"]), widget["id"])
        check.require(other == widget["id"], widget["id"], f"名稱與 {other} 相同")
    hashes = validate_revoked(revoked)
    withdrawn = check.hashes(index.get("revocations_withdrawn", []))
    both = hashes & withdrawn
    check.require(not both, "revocations_withdrawn", f"{sorted(both)} 同時在撤銷清單裡")
    for widget in widgets:
        check.require(
            widget["latest"]["wasm_sha256"] not in hashes, widget["id"], "最新版已被撤銷，不能列在清單裡"
        )
    return index


def validate_revoked(entries: object) -> set[str]:
    """驗證撤銷清單；回傳全部被撤銷的 widget.wasm 雜湊。"""
    check = _Checker("owner/repo")
    check.require(isinstance(entries, list) and len(entries) <= MAX_WIDGETS, "revoked", "必須是陣列，最多 2000 項")
    assert isinstance(entries, list)
    hashes: set[str] = set()
    for entry in entries:
        check.keys(entry, "revoked", {"id", "wasm_sha256", "reason", "date"})
        check.matches(entry["id"], "revoked id", WIDGET_ID)
        listed = check.hashes(entry["wasm_sha256"])
        check.require(bool(listed), entry["id"], "沒有列出 wasm_sha256")
        check.require(not listed & hashes, entry["id"], "同一個雜湊撤銷了兩次")
        hashes |= listed
        check.text(entry["reason"], f"{entry['id']} reason", 120)
        check.date(entry["date"], f"{entry['id']} date")
    return hashes


# ---- 倉庫自己的檔案 ----


def read_owners(data: bytes) -> dict:
    """owners.json：{"maintainers": [...], "widgets": {id: {"owner": …, "editors": […]}}}。"""
    check = _Checker("owner/repo")
    owners = check.keys(parse_json(data), "owners.json", {"maintainers", "widgets"})
    login = re.compile(r"(?i:%s)" % ACCOUNT.pattern)
    check.names(owners["maintainers"], "maintainers", login)
    check.require(isinstance(owners["widgets"], dict), "owners.json", "widgets 必須是物件")
    for widget_id, entry in owners["widgets"].items():
        check.matches(widget_id, "owners.json", WIDGET_ID)
        check.keys(entry, widget_id, {"owner"}, {"editors"})
        check.matches(entry["owner"], widget_id, login)
        check.names(entry.get("editors", []), widget_id, login)
    return owners


def may_publish(owners: dict, widget_id: str, login: str) -> bool:
    """這個帳號能不能提交這個小工具（擁有者、共同編輯者或維護者）。"""
    entry = owners["widgets"].get(widget_id)
    if entry is None:
        return False
    allowed = [entry["owner"], *entry.get("editors", []), *owners["maintainers"]]
    return login.lower() in {name.lower() for name in allowed}


def read_revoked_file(data: bytes) -> tuple[list[dict], list[str], set[tuple[str, str]]]:
    """revoked.json → 索引用的撤銷清單、取消撤銷的雜湊、不再建置的 (id, 版本)。"""
    check = _Checker("owner/repo")
    content = check.keys(parse_json(data), "revoked.json", {"revoked", "withdrawn"})
    check.require(isinstance(content["revoked"], list), "revoked.json", "revoked 必須是陣列")
    entries, versions = [], set()
    for entry in content["revoked"]:
        entry = check.keys(entry, "revoked.json", {"id", "versions", "wasm_sha256", "reason", "date"})
        for version in check.names(entry["versions"], "revoked.json versions", VERSION):
            versions.add((entry["id"], version))
        entries.append({key: entry[key] for key in ("id", "wasm_sha256", "reason", "date")})
    hashes = validate_revoked(entries)
    withdrawn = check.hashes(content["withdrawn"])
    check.require(not hashes & withdrawn, "revoked.json", "同一個雜湊同時在 revoked 與 withdrawn")
    return entries, sorted(withdrawn), versions


# ---- 簽章（openssl 命令列） ----

# Ed25519 SubjectPublicKeyInfo 的固定開頭，後面接 32 位元組公鑰
_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")


def openssl(*args: str, data: bytes | None = None) -> bytes:
    result = subprocess.run(["openssl", *args], input=data, capture_output=True, check=False)
    if result.returncode != 0:
        # 只回報做了什麼，不附輸出：避免任何金鑰內容進到日誌
        raise StoreError(f"openssl {args[0]} 失敗")
    return result.stdout


def read_public_key(path: Path) -> bytes:
    """讀 keys/index.pub：64 個十六進位字元，# 開頭的行是註解。"""
    lines = [line.strip() for line in path.read_text("utf-8").splitlines()]
    content = [line for line in lines if line and not line.startswith("#")]
    if len(content) != 1 or not full(SHA256, content[0]):
        raise StoreError(f"{path} 還沒有填公鑰（64 個小寫十六進位字元），見 keys/README.md")
    return bytes.fromhex(content[0])


def verify_signature(data: bytes, signature: bytes, public_key: bytes) -> None:
    if len(signature) != SIGNATURE_BYTES or len(public_key) != 32:
        raise StoreError("簽章或公鑰的長度不正確")
    with tempfile.TemporaryDirectory() as folder:
        base = Path(folder)
        (base / "key.der").write_bytes(_SPKI_PREFIX + public_key)
        (base / "data").write_bytes(data)
        (base / "sig").write_bytes(signature)
        try:
            openssl(
                "pkeyutl", "-verify", "-rawin", "-pubin", "-keyform", "DER",
                "-inkey", str(base / "key.der"), "-in", str(base / "data"),
                "-sigfile", str(base / "sig"),
            )
        except StoreError as error:
            raise StoreError("簽章不正確") from error


# ---- 命令列 ----


def write_output(name: str, value: str) -> None:
    """寫入 GitHub Actions 的步驟輸出；值不可以有換行（換行能偽造其他輸出）。"""
    if "\n" in value or "\r" in value:
        raise StoreError(f"輸出 {name} 含有換行")
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a", encoding="utf-8", newline="\n") as file:
            file.write(f"{name}={value}\n")
    print(f"{name}={value}")


def run_tool(main) -> None:
    """工具的進入點：錯誤以一段中文說明結束。"""
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding="utf-8")
    try:
        main()
    except StoreError as error:
        print(f"[失敗] {error}", file=sys.stderr)
        sys.exit(1)
