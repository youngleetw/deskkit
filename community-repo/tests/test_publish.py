"""從合併到發布的整條流程，用丟棄的金鑰與本機的 git 倉庫，不連網。"""

from __future__ import annotations

import copy
import datetime
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from support import (
    REPO, ROOT, STYLES, WATER, add_widget, commit, describe, git, make_built, make_key, make_repo, write, write_json, zip_of,
)

import build_index
import fetch_index
import plan as planner
import publish
import sign_index
import store_format as fmt
from store_format import StoreError

NOW = datetime.datetime(2026, 12, 25, 2, 12, tzinfo=datetime.timezone.utc)


def pulls(login: str = "mochi", number: int = 7):
    return lambda _repo, _commit: [
        {"number": number, "merged_at": "2026-12-25T00:00:00Z", "base": {"ref": "main"}, "user": {"login": login}}
    ]


class Flow(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.keys = tempfile.TemporaryDirectory()
        cls.private, cls.public = make_key(Path(cls.keys.name))
        cls.other_private, _ = make_key(Path(cls.keys.name))

    @classmethod
    def tearDownClass(cls) -> None:
        cls.keys.cleanup()

    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.folder = Path(self.temp.name)
        self.root = make_repo(self.folder, self.public)
        self.remote = self.folder / "remote.git"
        git(self.folder, "init", "-q", "--bare", str(self.remote))
        self.round = 0
        self.releases: dict[str, dict[str, bytes]] = {}

    def tearDown(self) -> None:
        self.temp.cleanup()

    def previous(self, initial: bool = False) -> dict | None:
        self.round += 1
        folder = self.folder / f"previous-{self.round}"
        fetch_index.fetch(self.root, str(self.remote), folder)
        return planner.load_previous(folder, REPO, self.public, initial)

    def publish(self, initial: bool = False, login: str = "mochi") -> dict:
        """合併之後的五個工作依序執行一次。"""
        head = commit(self.root, "merge")
        previous = self.previous(initial)
        plan = planner.make_plan(self.root, REPO, previous, pulls(login))
        built = self.folder / f"built-{self.round}"
        for widget_id in plan["build"]:
            make_built(built, self.root, widget_id)
        data, releases = build_index.build(self.root, REPO, head, plan, previous, built, NOW, describe)
        sign_index.check_next(data, REPO, previous)
        signature = sign_index.sign(data, self.private, self.public)
        fmt.verify_signature(data, signature, self.public)
        index = fmt.validate_index(data, REPO)
        out = self.folder / f"out-{self.round}"
        for tag, files in releases.items():
            for name, content in files.items():
                write(out, f"{tag}/{name}", content)
        for tag, files in publish.check_assets(REPO, index, out):
            self.assertNotIn(tag, self.releases)
            self.releases[tag] = {path.name: path.read_bytes() for path in files}
        publish.push_index(self.root, str(self.remote), data, signature, index["sequence"])
        return index

    def wasm_hash(self, index: dict) -> str:
        return index["widgets"][0]["latest"]["wasm_sha256"]

    def test_submit_merge_publish_update_revoke_and_withdraw(self) -> None:
        add_widget(self.root, owner="mochi")
        first = self.publish(initial=True)
        self.assertEqual(first["sequence"], 1)
        entry = first["widgets"][0]
        self.assertEqual(entry["review"], f"https://github.com/{REPO}/pull/7")
        self.assertIn(git(self.root, "rev-parse", "HEAD"), entry["source"])
        self.assertEqual(set(self.releases), {f"{WATER}-1.0.0"})

        # 沒有改變就不必發布
        plan = planner.make_plan(self.root, REPO, self.previous(), pulls())
        self.assertEqual((plan["build"], plan["changed"]), ([], False))

        # 第二個小工具：第一個沿用原來的內容
        add_widget(self.root, "io.github.tea.log", owner="tea", name="喝茶紀錄")
        second = self.publish(login="tea")
        self.assertEqual(second["sequence"], 2)
        self.assertEqual(len(second["widgets"]), 2)
        self.assertIn(entry, second["widgets"])

        # 更新與撤銷舊版
        old_hash = next(w for w in second["widgets"] if w["id"] == WATER)["latest"]["wasm_sha256"]
        add_widget(self.root, version="1.1.0")
        entry = {"id": WATER, "versions": ["1.0.0"], "wasm_sha256": [old_hash], "reason": "測試", "date": "2026-12-20"}
        write_json(self.root, "revoked.json", {"revoked": [entry], "withdrawn": []})
        third = self.publish()
        self.assertEqual(third["revoked"][0]["wasm_sha256"], [old_hash])
        self.assertNotIn("versions", third["revoked"][0])

        # 撤銷不能只是拿掉
        write_json(self.root, "revoked.json", {"revoked": [], "withdrawn": []})
        with self.assertRaisesRegex(StoreError, "withdrawn"):
            self.publish()
        write_json(self.root, "revoked.json", {"revoked": [], "withdrawn": [old_hash]})
        self.assertEqual(self.publish()["revocations_withdrawn"], [old_hash])

        # index 分支每次加一個提交，內容只有兩個檔案
        self.assertEqual(git(self.remote, "rev-list", "--count", "index"), "4")
        self.assertEqual(git(self.remote, "ls-tree", "-r", "--name-only", "index"), "v1/index.json\nv1/index.json.sig")

    def test_a_revoked_latest_version_leaves_the_list_and_is_not_rebuilt(self) -> None:
        add_widget(self.root, owner="mochi")
        index = self.publish(initial=True)
        write_json(self.root, "revoked.json", {"revoked": [{
            "id": WATER, "versions": ["1.0.0"], "wasm_sha256": [self.wasm_hash(index)], "reason": "測試", "date": "2026-12-20",
        }], "withdrawn": []})
        index = self.publish()
        self.assertEqual(index["widgets"], [])
        plan = planner.make_plan(self.root, REPO, self.previous(), pulls())
        self.assertEqual((plan["build"], plan["changed"]), ([], False))
        add_widget(self.root, version="1.0.1")
        self.assertEqual(len(self.publish()["widgets"]), 1)

    def test_the_merged_pull_request_must_come_from_the_owner(self) -> None:
        add_widget(self.root, owner="mochi")
        with self.assertRaisesRegex(StoreError, "不是擁有者"):
            self.publish(initial=True, login="mallory")
        commit(self.root, "merge")
        for found in ([], pulls()("", "") * 2, [{**pulls()("", "")[0], "merged_at": None}]):
            with self.assertRaisesRegex(StoreError, "剛好一個合併的 PR"):
                planner.make_plan(self.root, REPO, None, lambda _r, _c, found=found: found)

    def test_first_publication_must_be_explicit(self) -> None:
        add_widget(self.root, owner="mochi")
        with self.assertRaisesRegex(StoreError, "initial"):
            self.publish()
        self.publish(initial=True)
        with self.assertRaisesRegex(StoreError, "已經有索引"):
            self.previous(initial=True)

    def test_an_unreachable_remote_is_not_a_first_publication(self) -> None:
        with self.assertRaisesRegex(StoreError, "讀不到已發布的索引"):
            fetch_index.fetch(self.root, str(self.folder / "missing.git"), self.folder / "x")

    def test_a_tampered_published_index_stops_everything(self) -> None:
        add_widget(self.root, owner="mochi")
        self.publish(initial=True)
        folder = self.folder / "tampered"
        fetch_index.fetch(self.root, str(self.remote), folder)
        data = (folder / "index.json").read_bytes()
        (folder / "index.json").write_bytes(data.replace(b'"sequence": 1', b'"sequence": 9'))
        with self.assertRaisesRegex(StoreError, "簽章不正確"):
            planner.load_previous(folder, REPO, self.public, False)
        (folder / "index.json.sig").unlink()
        with self.assertRaisesRegex(StoreError, "不見了"):
            planner.load_previous(folder, REPO, self.public, False)

    def test_versions_never_go_down(self) -> None:
        add_widget(self.root, version="1.1.0", owner="mochi")
        self.publish(initial=True)
        add_widget(self.root, version="1.0.9")
        with self.assertRaisesRegex(StoreError, "比已發布的"):
            self.publish()

    def built(self) -> tuple[str, dict, Path]:
        add_widget(self.root, owner="mochi")
        head = commit(self.root, "merge")
        plan = planner.make_plan(self.root, REPO, None, pulls())
        return head, plan, make_built(self.folder / "built", self.root)

    def build(self, head: str, plan: dict, built: Path):
        return build_index.build(self.root, REPO, head, plan, None, built, NOW, describe)

    def test_build_output_is_not_trusted(self) -> None:
        head, plan, built = self.built()
        folder = built / f"widget-{WATER}"
        package, previews = folder / "water-1.0.0.dkwidget", folder / "previews.zip"
        good_package, good_previews = package.read_bytes(), previews.read_bytes()
        manifest = (self.root / f"widgets/{WATER}/manifest.toml").read_bytes()
        cases = [
            (package, zip_of({"manifest.toml": manifest + b"\n# x", "widget.wasm": b"x"}), "與倉庫不同"),
            (package, zip_of({"manifest.toml": manifest, "widget.wasm": b"x", "evil.exe": b"x"}), "套件只能有"),
            (package, zip_of({"manifest.toml": manifest}), "套件只能有"),
            (package, b"not a zip", "不是正確的 zip"),
            (package, b"x" * (fmt.MAX_FILE_BYTES + 1), "大小超出範圍"),
            (previews, zip_of({"ring_small_2x2_dark.png": b"x"}), "檔名與樣式不符"),
            (previews, zip_of({"../evil.png": b"x"}), "檔名與樣式不符"),
        ]
        for path, content, word in cases:
            with self.subTest(word):
                path.write_bytes(content)
                with self.assertRaisesRegex(StoreError, word):
                    self.build(head, plan, built)
                package.write_bytes(good_package)
                previews.write_bytes(good_previews)
        self.build(head, plan, built)
        with self.assertRaisesRegex(StoreError, "建置計畫"):
            self.build(head, {**plan, "build": []}, built)

    def test_only_the_matching_key_can_sign_the_next_number(self) -> None:
        head, plan, built = self.built()
        data, _ = self.build(head, plan, built)
        with self.assertRaisesRegex(StoreError, "私鑰不是這一把"):
            sign_index.sign(data, self.other_private, self.public)
        with self.assertRaisesRegex(StoreError, "openssl"):
            sign_index.sign(data, "not a key", self.public)
        with self.assertRaisesRegex(StoreError, "編號應該是 5"):
            sign_index.check_next(data, REPO, {"sequence": 4})
        signature = sign_index.sign(data, self.private, self.public)
        self.assertEqual(len(signature), 64)
        with self.assertRaisesRegex(StoreError, "簽章不正確"):
            fmt.verify_signature(data + b" ", signature, self.public)

    def test_uploaded_files_must_match_the_signed_index(self) -> None:
        head, plan, built = self.built()
        data, releases = self.build(head, plan, built)
        index = fmt.validate_index(data, REPO)
        out = self.folder / "out"
        tag, files = next(iter(releases.items()))
        for name, content in files.items():
            write(out, f"{tag}/{name}", content)
        self.assertEqual(len(publish.check_assets(REPO, index, out)), 1)
        write(out, f"{tag}/previews.zip", b"swapped")
        with self.assertRaisesRegex(StoreError, "與簽過的索引不符"):
            publish.check_assets(REPO, index, out)

    def test_existing_releases_are_never_overwritten(self) -> None:
        path = self.folder / "a.zip"
        path.write_bytes(b"same")
        calls = []

        def gh(stored: bytes):
            def run(*args: str) -> subprocess.CompletedProcess[bytes]:
                calls.append(args[1])
                if args[1] == "download":
                    (Path(args[args.index("--dir") + 1]) / "a.zip").write_bytes(stored)
                return subprocess.CompletedProcess(args, 0, b"", b"")
            return run

        with mock.patch.object(publish, "gh", gh(b"same")):
            publish.upload(REPO, "0" * 40, "tag", [path])
        with mock.patch.object(publish, "gh", gh(b"other")), self.assertRaisesRegex(StoreError, "不覆寫"):
            publish.upload(REPO, "0" * 40, "tag", [path])
        self.assertNotIn("create", calls)

    def test_a_concurrent_publication_is_not_overwritten(self) -> None:
        """推送前有人先推了：遠端拒絕，不強制覆寫。"""
        add_widget(self.root, owner="mochi")
        self.publish(initial=True)
        before = git(self.remote, "rev-parse", "index")
        original = publish.git

        def racing(root: Path, *args: str, data: bytes | None = None) -> str:
            if args[0] == "push":
                other = original(root, "-c", "user.name=x", "-c", "user.email=x@example.invalid",
                                 "commit-tree", f"{before}^{{tree}}", "-p", before, "-m", "other")
                original(root, "push", "--quiet", str(self.remote), f"{other}:refs/heads/index")
            return original(root, *args, data=data)

        with mock.patch.object(publish, "git", racing), self.assertRaisesRegex(StoreError, "push"):
            publish.push_index(self.root, str(self.remote), b"{}", b"s", 2)

    def test_the_command_line_never_prints_the_private_key(self) -> None:
        head, plan, built = self.built()
        data, _ = self.build(head, plan, built)
        # 複製工具，讓它們讀這個測試倉庫的 keys/index.pub
        for path in (ROOT / "tools").glob("*.py"):
            write(self.root, f"tools/{path.name}", path.read_bytes())
        write(self.folder, "store/index.json", data)
        (self.folder / "empty").mkdir()
        for key, code in ((self.private, 0), (self.other_private, 1), ("", 1)):
            result = subprocess.run(
                [sys.executable, str(self.root / "tools/sign_index.py"), "--repo", REPO, "--index",
                 str(self.folder / "store/index.json"), "--previous", str(self.folder / "empty"), "--initial"],
                env={**os.environ, "STORE_SIGNING_KEY": key}, capture_output=True, check=False,
            )
            output = (result.stdout + result.stderr).decode("utf-8")
            self.assertEqual(result.returncode, code, output)
            self.assertNotIn("PRIVATE KEY", output)
            for line in key.splitlines()[1:-1]:
                self.assertNotIn(line, output)
        self.assertEqual(sorted(p.name for p in (self.folder / "store").iterdir()), ["index.json", "index.json.sig"])


class Format(unittest.TestCase):
    """索引規則：從一份正確的索引改壞一個地方。"""

    def setUp(self) -> None:
        url = f"https://github.com/{REPO}/releases/download/{WATER}-1.0.0"
        self.index = {
            "schema": 1, "sequence": 3, "generated": "2026-12-25T02:12:00Z", "revoked": [],
            "widgets": [{
                "id": WATER, "name": "喝水紀錄", "description": "點一下記一杯", "category": "life", "owner": "Mochi",
                "license": "MIT", "source": f"https://github.com/{REPO}/tree/{'a' * 40}/widgets/{WATER}",
                "review": f"https://github.com/{REPO}/pull/7",
                "latest": {
                    "version": "1.0.0", "published": "2026-12-18", "min_host_version": "0.12.0", "wit_version": "0.6.0",
                    "package": {"url": f"{url}/water-1.0.0.dkwidget", "size": 10, "sha256": "b" * 64},
                    "manifest_sha256": "c" * 64, "wasm_sha256": "d" * 64,
                    "permissions": {"telemetry": ["cpu.utility"], "filesystem": "isolated_data", "clipboard_write": True,
                                    "open_uri_domains": ["*.example.com"], "host_actions": ["media.control"]},
                    "styles": copy.deepcopy(STYLES),
                    "previews": {"url": f"{url}/previews.zip", "size": 10, "sha256": "e" * 64},
                },
            }],
        }

    def rejects(self, word: str, change) -> None:
        index = copy.deepcopy(self.index)
        change(index, index["widgets"][0], index["widgets"][0]["latest"])
        with self.subTest(word), self.assertRaisesRegex(StoreError, word):
            fmt.validate_index(fmt.encode(index), REPO)

    def test_a_good_index_passes(self) -> None:
        self.assertEqual(fmt.validate_index(fmt.encode(self.index), REPO), self.index)

    def test_every_field_is_checked(self) -> None:
        def put(path: str, value: object):
            def change(i: dict, _w: dict, _l: dict) -> None:
                target: object = {"i": i, "w": _w, "l": _l}
                *parents, last = path.split(".")
                for key in parents:
                    target = target[int(key) if key.isdigit() else key]
                target[last] = value
            return change

        for word, path, value in [
            ("schema", "i.schema", 2),
            ("sequence", "i.sequence", 0),
            ("sequence", "i.sequence", True),
            ("generated", "i.generated", "2026-12-25 02:12:00"),
            ("generated", "i.generated", "2026-13-25T02:12:00Z"),
            ("多了", "i.extra", 1),
            ("格式不正確", "w.id", "com.example.water"),
            ("看不見", "w.name", "喝水\u200b"),
            ("看不見", "w.description", "a\u202eb"),
            ("字", "w.description", "x" * 201),
            ("類別", "w.category", "games"),
            ("source", "w.source", f"https://github.com/evil/repo/tree/{'a' * 40}/widgets/{WATER}"),
            ("source", "w.source", f"https://github.com/{REPO}/tree/main/widgets/{WATER}"),
            ("review", "w.review", "https://example.com/pull/7"),
            ("license", "w.license", "MIT/X11"),
            ("version", "l.version", "1.0.0-rc.1"),
            ("published", "l.published", "2026-02-30"),
            ("網址", "l.package.url", "https://example.com/water-1.0.0.dkwidget"),
            ("大小", "l.package.size", fmt.MAX_FILE_BYTES + 1),
            ("sha256|格式", "l.package.sha256", "B" * 64),
            ("網址", "l.previews.url", "http://github.com/x"),
            ("filesystem", "l.permissions.filesystem", "full"),
            ("多了", "l.permissions.network_http", []),
            ("不認識", "l.permissions.host_actions", ["power.lock"]),
            ("格式", "l.permissions.open_uri_domains", ["https://example.com"]),
            ("1 到 16", "l.styles", []),
            ("不認識", "l.styles.0.sizes", ["huge"]),
            ("沒有尺寸", "l.styles.0.sizes", []),
        ]:
            self.rejects(word, put(path, value))

    def test_rules_across_entries(self) -> None:
        clash = {"value": "RING", "label": "大圓環", "sizes": ["small_2x2"]}
        self.rejects("「圓環」與「大圓環」", lambda _i, _w, latest: latest["styles"].append(clash))
        self.rejects("重複", lambda index, widget, _l: index["widgets"].append(copy.deepcopy(widget)))

        def same_name(index: dict, widget: dict, _latest: dict) -> None:
            text = json.dumps(widget, ensure_ascii=False).replace(WATER, "io.github.tea.water").replace("喝水紀錄", "喝 水紀錄")
            index["widgets"].append(json.loads(text))

        self.rejects("名稱與", same_name)
        revoked = {"id": WATER, "wasm_sha256": ["d" * 64], "reason": "x", "date": "2026-12-20"}
        self.rejects("已被撤銷", lambda index, _w, _l: index["revoked"].append(revoked))

        def both(index: dict, _w: dict, _l: dict) -> None:
            index["revoked"].append({**revoked, "wasm_sha256": ["f" * 64]})
            index["revocations_withdrawn"] = ["f" * 64]

        self.rejects("同時", both)

    def test_duplicate_keys_and_large_files_are_refused(self) -> None:
        with self.assertRaisesRegex(StoreError, "重複的鍵"):
            fmt.parse_json(b'{"a": 1, "a": 2}')
        with self.assertRaisesRegex(StoreError, "超過"):
            fmt.validate_index(b" " * (fmt.MAX_INDEX_BYTES + 1), REPO)

    def test_step_outputs_cannot_be_forged(self) -> None:
        with self.assertRaisesRegex(StoreError, "換行"):
            fmt.write_output("widgets", "[]\nchanged=true")


if __name__ == "__main__":
    unittest.main()
