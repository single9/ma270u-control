# 開發規範

## Rust

Rust 規範沿用 ertangle 專案的 `docs/agents/rust-conventions.md`，重點如下：

- **不可 panic：** production 程式碼不使用 `unwrap`、`expect`、`panic!`、`unreachable!` 或索引存取。確定不會失敗的情況才用 `#[expect(clippy::<lint>, reason = "...")]`，不用 `#[allow]`。
- **不用 `unsafe`：** `Cargo.toml` 已設為 `forbid`，需要系統呼叫時使用 `rustix`、`i2cdev` 或標準函式庫。
- **錯誤處理：** 使用 `anyhow`，並以 `.context()` 說明在做什麼時失敗。不要用 `let _ =` 丟棄 `Result`，除非註解說明原因。
- **函式：** 只做一件事，不超過約 40 行；公開項目要有 Rustdoc，註解說明「為什麼」。
- **測試：** 行為修改要補單元測試，包含錯誤路徑。不用 `sleep` 決定先後順序；路徑等環境資訊用參數傳入。
- **相依性：** 新增時在 commit 說明原因。

## 中文

文件、註解與介面文字沿用 ertangle 專案的 `.agents/skills/taiwanese-tech-writing/SKILL.md`，重點如下：

- **括號：** 一律使用半形 `(` 與 `)`，左括號前留一個半形空格，內側不留空格。
- **標點：** 中文句子使用全形逗號、句號、冒號與分號，引號使用「」與『』。
- **間距：** 中文與英文、數字、行內程式碼之間留一個半形空格，標點旁不留。
- **用語：** 使用台灣慣用的技術詞彙，例如程式碼、執行緒、預設、支援、相依性、介面、佇列、逾時。
- **反引號：** 文件與註解中的檔名、路徑、指令和識別字以反引號包裹。

「項目」只用來指設定項 (item)；指 project 時寫「專案」。螢幕的設定編號稱為「VCP 碼」。

## 提交前檢查

依序執行：

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

commit message 使用英文的 Conventional Commits 格式。
