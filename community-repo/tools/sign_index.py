"""簽索引。只在受保護的環境執行；私鑰從環境變數 STORE_SIGNING_KEY 讀（PKCS#8 PEM，Ed25519）。

簽之前再驗證一次：內容合規、編號剛好比上一份大一。簽完用 keys/index.pub 驗證，
私鑰與公鑰不是一對時不會留下簽章。

用法: python tools/sign_index.py --repo <擁有者/倉庫> --index <index.json> --previous <資料夾> [--initial]
"""

from __future__ import annotations

import argparse
import os
import tempfile
from pathlib import Path

import plan as planner
import store_format as fmt
from store_format import StoreError

ROOT = Path(__file__).resolve().parent.parent
KEY_VARIABLE = "STORE_SIGNING_KEY"


def sign(data: bytes, private_key_pem: str, public_key: bytes) -> bytes:
    """以私鑰簽章並用公鑰核對。私鑰只寫進權限受限的暫存檔，離開時刪除。"""
    with tempfile.TemporaryDirectory() as folder:
        key, content = Path(folder) / "key.pem", Path(folder) / "data"
        descriptor = os.open(key, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, "w", encoding="ascii", newline="\n") as file:
            file.write(private_key_pem.strip() + "\n")
        content.write_bytes(data)
        signature = fmt.openssl("pkeyutl", "-sign", "-rawin", "-inkey", str(key), "-in", str(content))
    try:
        fmt.verify_signature(data, signature, public_key)
    except StoreError as error:
        raise StoreError("簽出來的結果與 keys/index.pub 不符：私鑰不是這一把") from error
    return signature


def check_next(data: bytes, repo: str, previous: dict | None) -> None:
    index = fmt.validate_index(data, repo)
    expected = (previous or {"sequence": 0})["sequence"] + 1
    if index["sequence"] != expected:
        raise StoreError(f"編號應該是 {expected}，不是 {index['sequence']}")


def main() -> None:
    parser = argparse.ArgumentParser(description="簽索引")
    parser.add_argument("--repo", required=True)
    parser.add_argument("--index", type=Path, required=True)
    parser.add_argument("--previous", type=Path, required=True)
    parser.add_argument("--initial", action="store_true")
    args = parser.parse_args()
    # 先拿走，之後啟動的程式都看不到
    private_key = os.environ.pop(KEY_VARIABLE, "")
    if not private_key.strip():
        raise StoreError(f"沒有 {KEY_VARIABLE}")
    public_key = fmt.read_public_key(ROOT / "keys" / "index.pub")
    data = args.index.read_bytes()
    check_next(data, args.repo, planner.load_previous(args.previous, args.repo, public_key, args.initial))
    args.index.with_name("index.json.sig").write_bytes(sign(data, private_key, public_key))
    print(f"[OK] 已簽 {args.index.name}，SHA-256 {fmt.sha256(data)}")


if __name__ == "__main__":
    fmt.run_tool(main)
