# ma270u-control

BenQ MA270U 的 Linux 控制工具。程式結構與已知限制見 `README.md`。

## 實機安全

`cargo test` 不會碰到螢幕；`ma270u set`、`profile apply` 和 `tray` 會直接改變使用者正在看的畫面。

- 測介面或指令流程時，設定 `MA270U_DRY_RUN=1`，只印出要寫入的值。
- 需要實機寫入時，先用 `ma270u get` 存下所有值，測完逐項還原，再比對前後輸出。智慧調光 (`bi`) 開啟時亮度會自行漂移，亮度不同不代表還原失敗。
- `input` 和 `usbc-config` 可能讓畫面消失或 USB 裝置斷線，寫入前先徵得使用者同意。
- 把 `XDG_CONFIG_HOME` 指到暫存目錄，保護使用者的情境與自動化規則。`tray` 只能執行一份，先確認使用者沒有正在使用。

介面流程測試需要桌面與螢幕，預設略過。修改 `src/gui.rs` 後執行：

```bash
XDG_CONFIG_HOME=$(mktemp -d) MA270U_DRY_RUN=1 cargo test gui_flow -- --ignored --nocapture
```

## 新增螢幕設定

VCP 碼必須有來源 (硬體實機驗證或 DDC/CI 規格)，推測的值要在標籤和 `README.md` 標明。螢幕會默默丟棄不接受的寫入，所以一律透過 `Monitor::write` 寫入並讀回確認。

## Rust

lint 已強制不用 `unsafe` 和不可 panic。lint 管不到的部分：

- 例外用 `#[expect(clippy::<lint>, reason = "...")]`，限縮到單一函式。
- 錯誤用 `anyhow`，以 `.context()` 說明在做什麼時失敗。刻意忽略的 `Result` 要註解原因。
- 函式約 40 行以內；公開項目寫 Rustdoc。
- 行為修改要補單元測試，包含錯誤路徑。等待明確的條件而不是固定時間；路徑等環境資訊用參數傳入。
- 新增相依套件時，在 commit 說明原因。

審查程式碼或遇到上面沒涵蓋的情況時，依照 Rust API Guidelines 與周邊程式的既有寫法。

## 中文

程式註解、Rustdoc 與 `README.md` 使用英文；`README.zh-TW.md` 與 `po/zh_TW.po` 使用台灣正體中文。兩份 README 修改其中一份時同步另一份。

Rust 程式裡使用者看得到的介面、命令列與錯誤字串，一律寫成英文 `msgid` 並經過 `tr` 或 `tf`，繁體中文翻譯放在 `po/zh_TW.po`。新增或修改字串時，同時更新 `po/ma270u.pot` 與 `po/zh_TW.po`。

中文內容 (包含翻譯) 的排版規則：

- 括號用半形，左括號前留一個空格，內側不留：`背光控制 (HDR)`。
- 中文與英文、數字、行內程式碼之間留一個空格；標點用全形，引號用「」。
- 檔名、路徑、指令和識別字以反引號包裹。
- 「項目」指設定項 (item)，project 寫「專案」；螢幕的設定編號稱為「VCP 碼」。

撰寫整段文件或不確定用語時，使用台灣慣用的技術詞彙，避免中國大陸用語。

## 提交

以下全部通過才提交；commit message 使用英文的 Conventional Commits 格式。

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

## 發行

推送到 `main` 就可能公開發行，推送前先徵得使用者同意。`release.yml` 在檢查通過後，由 git-cliff 依照上次標籤之後的 commit 決定版號，更新 `Cargo.toml`、`Cargo.lock` 與 `CHANGELOG.md`，提交回 `main` 並建立標籤和 GitHub Release。這些檔案的版號與變更記錄不要手動修改；發行後先 `git pull` 再繼續開發。

commit 類型決定是否發行，標題會直接成為變更記錄：

- `feat`：升次版號 (0.2.0 → 0.3.0)。
- `fix`、`perf`、`revert`：升修訂號 (0.2.0 → 0.2.1)。
- 破壞性變更 (`!` 或 `BREAKING CHANGE`)：任何類型都會發行，升次版號。
- 其他類型 (`docs`、`ci`、`chore`、`refactor` 等)：不發行，也不列入變更記錄。只影響開發者的修正不要用 `fix`。

壓縮檔名稱 `ma270u-x86_64-linux` 同時寫在 `release.yml` 和 `install.sh`，修改時要一起改。
