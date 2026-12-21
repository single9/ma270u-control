# 開發規範

Rust 規範沿用 ertangle 專案的 `docs/agents/rust-conventions.md`，重點如下：

- **不可 panic：** production 程式碼不使用 `unwrap`、`expect`、`panic!`、`unreachable!` 或索引存取。確定不會失敗的情況才用 `#[expect(clippy::<lint>, reason = "...")]`，不用 `#[allow]`。
- **不用 `unsafe`：** `Cargo.toml` 已設為 `forbid`，需要系統呼叫時使用 `rustix`、`i2cdev` 或標準函式庫。
- **錯誤處理：** 使用 `anyhow`，並以 `.context()` 說明在做什麼時失敗。不要用 `let _ =` 丟棄 `Result`，除非註解說明原因。
- **函式：** 只做一件事，不超過約 40 行；公開項目要有 Rustdoc，註解說明「為什麼」。
- **測試：** 行為修改要補單元測試，包含錯誤路徑。不用 `sleep` 決定先後順序；路徑等環境資訊用參數傳入。
- **相依性：** 新增時在 commit 說明原因。

提交前執行：

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

commit message 使用英文的 Conventional Commits 格式。
