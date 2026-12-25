# 帳號待辦修改回寫：交接

目標：在待辦卡片上修改 Google 工作與 Microsoft To Do 項目的文字和到期日，存回帳號。
分支：`p11-todo-sync`（從 `5423f6d` 分出）。最後一個 commit：`e1c4f09`（wip）。沒有推送、沒有合併。

## 已寫完的程式
- `crates/deskkit-connect/src/todo/outbox.rs`：還沒存回的修改。DPAPI 加密保存、失敗重試、登入登出處理。
- `crates/deskkit-connect/src/todo/write_back.rs`：先讀取比對，再只送改過的欄位（帶 ETag）；日期換算。
- `crates/deskkit-connect/src/todo.rs`：新動作 `todo/edit`、`todo/resolve`；修正 Microsoft 取消勾選送錯狀態值。
- `crates/deskkit-common/src/todo_wire.rs`、`widget_config.rs`：狀態格式；修改內容不寫入設定檔。
- `widgets/widget-focus/src/modes/todo/cloud.rs`、`edit.rs`：卡片上的編輯、狀態與選擇畫面。
- `crates/deskkit-render/src/manager_center/accounts.rs`：登出前提示還有幾項沒存。
- 稽核樣本、玻璃預覽、CHANGELOG、ROADMAP（未打勾）已更新。

## 權限
**不需要重新授權。** 沿用現有的 Google `auth/tasks` 與 Microsoft `Tasks.ReadWrite`，兩者本來就能寫入；沒有增加範圍。

## 離線與衝突時
- 離線或服務忙碌：卡片保留你的內容並標示「未存好」。隔 1、2、4 分鐘……最長 1 小時，在原本的同步時機重試；也可以按重試。重新啟動後仍在。沒有新的計時器。
- 同一欄在別處也改過：不送出，顯示兩份內容，選「用我改的」或「用帳號的」。改的是不同欄位時兩邊都保留。
- 項目已不在帳號裡：選「留在本機」或「捨棄」。
- 登出：未存的修改捨棄，登出前先提示。沒登出就重新登入：改為等使用者確認，不自動送到新帳號。
- iCloud 只能查看。Microsoft 重複工作只能改文字。帳號項目不能刪除。

## 檢查
已跑：`cargo test` 的 deskkit-common、deskkit-sdk 通過；deskkit-connect 212 過 1 敗，widget-focus 53 過 1 敗。
兩個失敗（一個是測試本身的起始內容寫錯，一個是 2×1 沒寫出原因）已修改，**還沒重跑**。
還沒跑：app、render、desktop 的編譯與測試，clippy、wasm32、嚴格版面稽核、深淺色與透明玻璃圖片。

## 已知問題與未確認
- Microsoft 文件沒寫 todoTask 是否接受 `If-Match`；不接受時，讀取與寫入之間的極短時間仍可能蓋掉別人的修改。
- Google 不提供重複規則，程式分辨不出重複工作，改日期的影響未知。
- 同步取回的待辦標題（`todo_state`）本來就以明文存在設定檔，這次沒有改。

## 需要使用者決定
1. 帳號項目要不要能刪除（從這裡刪了救不回來）。
2. Microsoft 重複工作的日期維持不能改，或實測後放開。

## 真實帳號試用步驟（請用測試清單，不要用重要的待辦）
1. 在手機或網頁的 Google 工作、To Do 各建一個測試清單，各加一項，填備註與到期日；To Do 另加提醒，再加一項每週重複。
2. 用這個分支建置的版本，開啟已連結帳號的待辦卡片，等它同步。
3. 點文字，改名稱。卡片應先顯示「儲存中」再變「已存好」；手機上名稱相同，備註、提醒、清單不變。
4. 依序設定、改、清除到期日，每次確認手機與網頁是同一天。Windows 時區改成 UTC-8、UTC+13 各再試一次，試完改回。
5. 斷網後改一項：應顯示「未存好」。關閉再開啟 DeskKit，內容仍在；連網後按重試，應存好。
6. 斷網，在卡片與手機把同一項改成不同名稱，再連網重試：應出現兩份內容。兩種選擇各試一次。
7. 斷網改一項，在手機刪掉它，再連網重試：應顯示帳號裡沒有了。
8. To Do 重複工作：改日期應被擋下；改文字後重複規則仍在。
9. 留一項未存的修改再登出：提示應寫出項數；重新登入後不應自動送出舊修改。
10. 結果記到 `docs/ROADMAP_AND_PROGRESS.md` §4.12 的兩項，通過才打勾。

## 接手的下一步（在分支的工作目錄執行）
```
cargo test -p deskkit-common -p deskkit-sdk -p deskkit-connect -p widget-focus -p deskkit-desktop -p deskkit-render -p deskkit-app -j 2
cargo clippy --workspace --all-targets -j 2 -- -D warnings
RUSTFLAGS="-D warnings" cargo check -p deskkit-common -p deskkit-sdk -p widget-focus --target wasm32-unknown-unknown
powershell -File scripts/build-widgets-aot.ps1
deskkit-app.exe --audit-layout <輸出資料夾> --audit-strict --packages-dir <套件資料夾>
```
