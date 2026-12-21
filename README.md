# MA270U 控制

在 Linux 上調整 BenQ MA270U 的圖形介面與命令列工具。官方 Display Pilot 2 的 Linux 版不支援這台螢幕。

程式直接透過 `/dev/i2c-*` 與螢幕溝通（DDC/CI），不需要 `ddcutil` 或 Python。

## 安裝

執行時需要 GTK 4.12 以上和 libadwaita 1.7 以上，編譯時另外需要 Rust 與開發套件：

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev
./install.sh
```

會安裝到 `~/.local/bin/ma270u`，並加入應用程式選單。

### 裝置權限

系統若裝有 `ddcutil` 套件，權限已經設定好。沒有的話：

```bash
sudo install -m644 data/60-ma270u-i2c.rules /etc/udev/rules.d/
echo i2c-dev | sudo tee /etc/modules-load.d/i2c-dev.conf
sudo modprobe i2c-dev
sudo udevadm control --reload && sudo udevadm trigger --subsystem-match=i2c-dev
```

## 使用

不帶參數會開啟圖形介面。命令列：

```bash
ma270u get                      # 讀取全部設定
ma270u set brightness +5
ma270u set mode coding
ma270u set colorweak red3
ma270u profile save 夜間
ma270u profile apply 夜間
ma270u --help                   # 所有項目與可用的值
```

設定環境變數 `MA270U_DRY_RUN=1` 時只印出要寫入的值，不會更動螢幕。

情境存在 `~/.config/ma270u/profiles.json`。

## 已知限制

- HDR 模式會被螢幕拒絕，推測需要 HDR 訊號。
- 輸入源 `usbc`（`0x15`）是推測的，尚未驗證。
- 智慧調光開啟時，螢幕可能自行改變亮度。
- 切換畫面縮放後要等約 3 秒，螢幕在這段時間不接受其他設定。
- MA270U 沒有 PBP 和 KVM，所以不提供。

## 程式結構

| 檔案 | 用途 |
|---|---|
| `src/ddc.rs` | DDC/CI 封包與尋找螢幕 |
| `src/controls.rs` | 所有項目、代碼與可用的值；新增項目從這裡開始 |
| `src/monitor.rs` | 讀寫螢幕，寫入後驗證 |
| `src/profiles.rs` | 情境檔 |
| `src/cli.rs`、`src/gui.rs` | 命令列與圖形介面 |

測試：`cargo test`（不會碰到螢幕）
