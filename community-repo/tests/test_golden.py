"""樣本與產生器的規則一致。"""

from __future__ import annotations

import tomllib
import unittest

from support import ROOT

import build_index
import store_format as fmt
from store_format import StoreError

GOLDEN = ROOT / "tests" / "golden"


class Golden(unittest.TestCase):
    def setUp(self) -> None:
        self.info = fmt.read_json(GOLDEN / "golden.json")
        self.key = bytes.fromhex(self.info["public_key"])

    def test_every_case_behaves_as_described(self) -> None:
        self.assertGreaterEqual(len(self.info["cases"]), 15)
        for case in self.info["cases"]:
            with self.subTest(case["name"]):
                data, signature = (
                    (GOLDEN / case["name"] / name).read_bytes() for name in ("index.json", "index.json.sig")
                )
                try:
                    fmt.verify_signature(data, signature, self.key)
                    fmt.validate_index(data, self.info["repo"])
                    accepted = True
                except StoreError:
                    accepted = False
                self.assertEqual(accepted, case["generator_accepts"])

    def test_the_sample_files_match_the_valid_index(self) -> None:
        latest = fmt.read_json(GOLDEN / "valid" / "index.json")["widgets"][0]["latest"]
        for key, path in self.info["files"].items():
            data = (GOLDEN / path).read_bytes()
            self.assertEqual((latest[key]["sha256"], latest[key]["size"]), (fmt.sha256(data), len(data)))
            self.assertTrue(latest[key]["url"].endswith("/" + path.split("/")[1]))
        contents = build_index.package_contents((GOLDEN / self.info["files"]["package"]).read_bytes())
        self.assertEqual(latest["manifest_sha256"], fmt.sha256(contents["manifest.toml"]))
        self.assertEqual(latest["wasm_sha256"], fmt.sha256(contents["widget.wasm"]))
        # DeskKit 安裝時會逐項核對索引與套件裡的清單
        widget = tomllib.loads(contents["manifest.toml"].decode("utf-8"))["widget"]
        for key in ("version", "min_host_version", "wit_version"):
            self.assertEqual(latest[key], widget[key], key)
        build_index.check_previews((GOLDEN / self.info["files"]["previews"]).read_bytes(), latest["styles"])


if __name__ == "__main__":
    unittest.main()
