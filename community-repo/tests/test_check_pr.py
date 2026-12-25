"""PR 範圍檢查：每條規則一個通過與一個不通過的例子。"""

from __future__ import annotations

import contextlib
import io
import os
import tempfile
import unittest
from pathlib import Path

from support import WATER, add_widget, commit, git, make_repo, manifest, write, write_json

import check_pr
from store_format import StoreError


class CheckPr(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.root = make_repo(Path(self.temp.name))
        self.before = os.getcwd()
        os.chdir(self.root)
        self.base = git(self.root, "rev-parse", "HEAD")
        git(self.root, "checkout", "-q", "-b", "pr")

    def tearDown(self) -> None:
        os.chdir(self.before)
        self.temp.cleanup()

    def check(self, author: str = "Mochi") -> list[str]:
        head = commit(self.root, "pr")
        with contextlib.redirect_stdout(io.StringIO()):
            return check_pr.check(self.base, head, author)

    def rejects(self, word: str, author: str = "Mochi") -> None:
        with self.assertRaises(StoreError) as caught:
            self.check(author)
        self.assertIn(word, str(caught.exception))

    def merged(self) -> None:
        """把目前的小工具當成已經合併。"""
        self.base = commit(self.root, "merged")

    def test_a_new_widget_by_its_owner_passes(self) -> None:
        add_widget(self.root, owner="mochi")
        self.assertEqual(self.check(), [WATER])

    def test_the_id_must_carry_the_authors_account(self) -> None:
        add_widget(self.root, owner="mochi")
        self.rejects("送出 PR 的是 mallory", author="mallory")

    def test_owners_json_only_gains_the_new_entry(self) -> None:
        add_widget(self.root)
        self.rejects("owners.json 只能加一行")
        add_widget(self.root, owner="mochi")
        write_json(self.root, "owners.json", {"maintainers": ["keeper", "mochi"], "widgets": {WATER: {"owner": "mochi"}}})
        self.rejects("owners.json 只能加一行")

    def test_updates_need_the_owner_and_a_higher_version(self) -> None:
        add_widget(self.root, version="1.9.0", owner="mochi")
        self.merged()
        add_widget(self.root, version="1.10.0")
        self.assertEqual(self.check(), [WATER])
        self.rejects("擁有者不是 mallory", author="mallory")
        add_widget(self.root, version="1.9.0")
        write(self.root, f"widgets/{WATER}/src/lib.rs", "// 改了")
        self.rejects("版本要比現在的高")

    def test_editors_may_update_but_not_change_owners(self) -> None:
        add_widget(self.root, owner="mochi")
        write_json(self.root, "owners.json", {"maintainers": ["keeper"], "widgets": {WATER: {"owner": "mochi", "editors": ["friend"]}}})
        self.merged()
        add_widget(self.root, version="1.1.0")
        self.assertEqual(self.check("friend"), [WATER])
        add_widget(self.root, version="1.1.0", owner="friend")
        self.rejects("不能改 owners.json", author="friend")

    def test_files_outside_the_own_folder_are_refused(self) -> None:
        for path in (".github/workflows/check.yml", "tools/check_pr.py", "widgets/other/x.rs", "README.md", "widgets/x"):
            with self.subTest(path):
                add_widget(self.root, owner="mochi")
                write(self.root, path, "x")
                self.rejects("自己資料夾以外")
                git(self.root, "reset", "-q", "--hard", self.base)

    def test_only_one_widget_per_pr(self) -> None:
        add_widget(self.root, owner="mochi")
        add_widget(self.root, "io.github.mochi.tea", owner="mochi")
        self.rejects("只能放一個小工具")

    def test_unexpected_files_are_refused_even_in_ignored_folders(self) -> None:
        for path in ("build.rs", ".cargo/config.toml", "target/x.rs", "dist/a.txt", "src/a b.rs", "src/x.exe", "src/../x"):
            with self.subTest(path):
                add_widget(self.root, owner="mochi")
                if ".." in path:
                    continue
                write(self.root, f"widgets/{WATER}/{path}", "x")
                self.rejects("不是小工具專案需要的檔案")
                git(self.root, "reset", "-q", "--hard", self.base)

    def test_links_and_large_files_are_refused(self) -> None:
        add_widget(self.root, owner="mochi")
        blob = git(self.root, "hash-object", "-w", "owners.json")
        git(self.root, "add", "-A")
        git(self.root, "update-index", "--add", "--cacheinfo", f"120000,{blob},widgets/{WATER}/src/link.rs")
        git(self.root, "commit", "-q", "-m", "link")
        with self.assertRaisesRegex(StoreError, "不是一般檔案"):
            check_pr.check(self.base, git(self.root, "rev-parse", "HEAD"), "mochi")
        git(self.root, "reset", "-q", "--hard", self.base)
        add_widget(self.root, owner="mochi")
        write(self.root, f"widgets/{WATER}/src/big.txt", "x" * (check_pr.MAX_BLOB_BYTES + 1))
        self.rejects("KiB")

    def test_the_manifest_must_match_the_folder(self) -> None:
        add_widget(self.root, owner="mochi")
        write(self.root, f"widgets/{WATER}/manifest.toml", manifest("io.github.mochi.other", "1.0.0"))
        self.rejects("與資料夾")
        write(self.root, f"widgets/{WATER}/manifest.toml", "not toml [")
        self.rejects("讀不出")
        write(self.root, f"widgets/{WATER}/manifest.toml", manifest(WATER, "1.0.0-rc.1"))
        self.rejects("三個數字")

    def test_removal_and_other_files_need_a_maintainer(self) -> None:
        add_widget(self.root, owner="mochi")
        self.merged()
        git(self.root, "rm", "-rq", f"widgets/{WATER}")
        self.rejects("要下架請開 issue")
        self.assertEqual(self.check("Keeper"), [])
        write(self.root, "tools/x.py", "x")
        self.assertEqual(self.check("keeper"), [])
        write(self.root, "revoked.json", "{}")
        self.rejects("缺少", author="keeper")

    def test_changes_on_main_after_the_branch_point_do_not_count(self) -> None:
        add_widget(self.root, owner="mochi")
        head = commit(self.root, "pr")
        git(self.root, "checkout", "-q", "main")
        write(self.root, "README.md", "main 上的新內容")
        base = commit(self.root, "main moved")
        self.assertEqual(check_pr.check(base, head, "mochi"), [WATER])

    def test_an_empty_pr_is_refused(self) -> None:
        self.rejects("沒有改到任何檔案")


if __name__ == "__main__":
    unittest.main()
