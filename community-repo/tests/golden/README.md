# 索引樣本

由 `tests/make_golden.py` 產生，不要手動修改。`golden.json` 列出倉庫名稱、公鑰、假設的 DeskKit 與 WIT
版本、已看過的 `sequence`，以及每個樣本的預期結果：

- `accept`：整份接受；`installable` 是可以安裝的小工具。
- `reject_list`：不採用小工具清單，但 `revoked` 仍然要套用。
- `reject`：整份不採用。

`generator_accepts` 是倉庫自己的格式檢查（`tools/store_format.py`）是否放行。
簽章用的私鑰在產生後就丟掉了，不在任何地方。
