"""倉庫自己的內容：設定檔、工作流程的安全規則與格式說明。"""

from __future__ import annotations

import json
import re
import tempfile
import tomllib
import unittest
from pathlib import Path

from support import ROOT, zip_of

import install_deskkit
import plan as planner
import store_format as fmt
from store_format import StoreError

WORKFLOWS = sorted((ROOT / ".github" / "workflows").glob("*.yml"))


def jobs(text: str) -> dict[str, str]:
    """工作名稱 → 那一段文字（只需要分段，不必完整解析 YAML）。"""
    body = text.split("\njobs:\n", 1)[1]
    parts = re.split(r"(?m)^  ([a-z]+):\n", body)
    return dict(zip(parts[1::2], parts[2::2]))


class Workflows(unittest.TestCase):
    def test_actions_are_pinned_and_first_party(self) -> None:
        for path in WORKFLOWS:
            for action in re.findall(r"uses:\s*(\S+)", path.read_text("utf-8")):
                self.assertRegex(action, r"^actions/[a-z-]+@[0-9a-f]{40}$", path.name)

    def test_no_expression_is_expanded_inside_a_script(self) -> None:
        for path in WORKFLOWS:
            text = path.read_text("utf-8")
            for match in re.finditer(r"(?m)^( *)run: (?:\|\n((?:\1 +.*\n|\n)+)|(.*)\n)", text):
                self.assertNotIn("${{", match[2] or match[3], path.name)

    def test_permissions_are_empty_by_default_and_minimal_per_job(self) -> None:
        check, publish = ((ROOT / f".github/workflows/{n}.yml").read_text("utf-8") for n in ("check", "publish"))
        for text in (check, publish):
            self.assertIn("\npermissions: {}\n", text)
            for name, job in jobs(text).items():
                self.assertIn("    permissions:\n      contents: ", job, name)
        self.assertNotIn("write", re.sub(r"#.*", "", check))
        self.assertEqual([n for n, j in jobs(publish).items() if ": write" in j], ["release"])

    def test_pull_requests_never_meet_secrets(self) -> None:
        check = (ROOT / ".github/workflows/check.yml").read_text("utf-8")
        code = re.sub(r"#.*", "", check)
        self.assertNotIn("secrets.", code)
        self.assertNotIn("pull_request_target", code)
        self.assertNotIn("workflow_run", code)
        self.assertNotIn("github.token", code)

    def test_only_the_signing_job_sees_the_key(self) -> None:
        publish = jobs((ROOT / ".github/workflows/publish.yml").read_text("utf-8"))
        self.assertEqual([n for n, j in publish.items() if "secrets." in j], ["sign"])
        self.assertIn("environment: store-signing", publish["sign"])
        for word in ("cargo", "rustup", "install_deskkit", "wgt"):
            self.assertNotIn(word, publish["sign"])
        self.assertIn("--skip-tests", publish["build"])

    def test_credentials_stay_out_of_the_working_folder(self) -> None:
        for path in WORKFLOWS:
            for name, job in jobs(path.read_text("utf-8")).items():
                expected = "true" if name == "release" else "false"
                self.assertIn(f"persist-credentials: {expected}", job, f"{path.name} {name}")

    def test_the_rust_version_matches_the_toolchain_file(self) -> None:
        version = tomllib.loads((ROOT / "toolchain.toml").read_text("utf-8"))["rust"]["version"]
        for path in WORKFLOWS:
            self.assertIn(f'RUSTUP_TOOLCHAIN: "{version}"', path.read_text("utf-8"))


class Files(unittest.TestCase):
    def test_owners_and_revocations_are_valid(self) -> None:
        owners = fmt.read_owners((ROOT / "owners.json").read_bytes())
        fmt.read_revoked_file((ROOT / "revoked.json").read_bytes())
        self.assertEqual(set(planner.repo_versions(ROOT)), set(owners["widgets"]))

    def test_no_private_key_is_in_the_repository(self) -> None:
        for path in ROOT.rglob("*"):
            if path.is_file() and not {"target", "dist"} & set(path.relative_to(ROOT).parts):
                self.assertNotRegex(path.read_bytes(), rb"-----BEGIN [A-Z ]*PRIVATE KEY-----", str(path))

    def test_the_schema_lists_the_fields_the_validator_accepts(self) -> None:
        schema = json.loads((ROOT / "schema/index.schema.json").read_text("utf-8"))
        definitions = schema["$defs"]
        self.assertEqual(set(definitions["style"]["properties"]["sizes"]["items"]["enum"]), fmt.SIZES)
        self.assertEqual(set(definitions["widget"]["properties"]["category"]["enum"]), fmt.CATEGORIES)
        self.assertEqual(
            set(definitions["permissions"]["properties"]["host_actions"]["items"]["enum"]), fmt.HOST_ACTIONS
        )
        index = json.loads((ROOT / "tests/golden/valid/index.json").read_text("utf-8"))
        self.assertLessEqual(set(index), set(schema["properties"]))
        widget = index["widgets"][0]
        self.assertEqual(set(widget), set(definitions["widget"]["properties"]))
        self.assertEqual(set(widget["latest"]), set(definitions["release"]["properties"]))
        self.assertEqual(set(widget["latest"]["package"]), set(definitions["file"]["properties"]))


class Tools(unittest.TestCase):
    def test_deskkit_is_only_installed_with_a_pinned_hash(self) -> None:
        pin = {"repo": "a/b", "version": "0.12.0", "sha256": "a" * 64}
        self.assertTrue(install_deskkit.download_url(pin).endswith("/v0.12.0/DeskKit-0.12.0-windows-x64.zip"))
        for change in ({"version": ""}, {"sha256": ""}, {"version": "../x"}, {"repo": "https://x"}):
            with self.assertRaises(StoreError):
                install_deskkit.download_url({**pin, **change})
        data = zip_of({"DeskKit/wgt.exe": b"w", "DeskKit/deskkit-app.exe": b"d", "DeskKit/x.txt": b"x"})
        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder) / "out"
            with self.assertRaisesRegex(StoreError, "雜湊不符"):
                install_deskkit.install(data, "0" * 64, out)
            self.assertFalse(out.exists())
            install_deskkit.install(data, fmt.sha256(data), out)
            self.assertEqual(sorted(p.name for p in out.iterdir()), ["deskkit-app.exe", "wgt.exe"])
            broken = zip_of({"a/wgt.exe": b"w", "b/wgt.exe": b"w", "deskkit-app.exe": b"d"})
            with self.assertRaisesRegex(StoreError, "剛好有一個"):
                install_deskkit.install(broken, fmt.sha256(broken), out)

    def test_a_missing_public_key_stops_publishing(self) -> None:
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "index.pub"
            path.write_text("# 還沒有公鑰\n", "utf-8")
            with self.assertRaisesRegex(StoreError, "還沒有填公鑰"):
                fmt.read_public_key(path)
            path.write_text("# 註解\n" + "ab" * 32 + "\n", "utf-8")
            self.assertEqual(fmt.read_public_key(path), bytes.fromhex("ab" * 32))


if __name__ == "__main__":
    unittest.main()
