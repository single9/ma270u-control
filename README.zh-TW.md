[English](README.md) | 繁體中文

# MA270U 控制

在 Linux 上調整 BenQ MA270U 的圖形介面與命令列工具。官方 Display Pilot 2 的 Linux 版不支援這台螢幕。

![主視窗與系統匣小面板](docs/screenshot-zh-TW.png)

目前只支援 MA270U。其他機型的同一個 VCP 碼可能是不同功能；如果你有其他機型並願意實機測試，歡迎開 issue。

程式直接透過 `/dev/i2c-*` 與螢幕溝通 (DDC/CI)，不需要 `ddcutil` 或 Python。

## 安裝

需要 GTK 4.12 以上和 libadwaita 1.7 以上 (Debian 13、Ubuntu 25.04、Fedora 42 或更新版本)。安裝最新的發行版本 (x86_64)：

```bash
curl -fsSL https://raw.githubusercontent.com/single9/ma270u-control/main/install.sh | sh
```

會驗證下載檔案的檢查碼，安裝到 `~/.local/bin/ma270u`，並加入應用程式選單。再執行一次即可更新。也可以從 [Releases](https://github.com/single9/ma270u-control/releases) 下載壓縮檔，執行裡面的 `install.sh`。

### 從原始碼編譯

需要 Rust 與開發套件。在 clone 下來的專案裡，`install.sh` 會編譯程式並安裝到相同位置：

```bash
sudo apt install libgtk-4-dev libadwaita-1-dev
./install.sh
```

### 裝置權限

系統若裝有 `ddcutil` 套件，權限已經設定好。沒有的話，安裝時加上 `--udev`，會用 `sudo` 安裝 `data/60-ma270u-i2c.rules`，並在現在和每次開機時載入 `i2c-dev` 模組：

```bash
curl -fsSL https://raw.githubusercontent.com/single9/ma270u-control/main/install.sh | sh -s -- --udev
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

### 介面語言

介面、命令列與錯誤訊息支援英文與繁體中文。預設 (`auto`) 依序由 `LANGUAGE`、`LC_ALL`、`LC_MESSAGES`、`LANG` 決定。`zh_TW`、`zh_HK`、`zh_Hant` 顯示繁體中文，其他語系一律顯示英文。`LANGUAGE` 是以冒號分隔的偏好清單，先出現的繁體中文或英文生效。

要手動選擇語言，可在介面的「系統」分頁設定「介面語言」(重新開啟應用程式後套用)，或使用命令列。設定存在 `~/.config/ma270u/settings.json`。`--lang` 放在子指令之前，優先於儲存的設定，且只影響該次執行。

```bash
ma270u lang                      # 顯示儲存的設定
ma270u lang zh-TW                # 儲存設定：auto、en 或 zh-TW
ma270u --lang en get             # 只有這次使用英文
LANGUAGE=en ma270u get           # 儲存的設定是 auto 時生效
```

### 自動化

`ma270u tray` 是背景程式：在系統匣顯示圖示，並執行自動切換規則。點一下圖示會開啟小面板，可調整亮度、低藍光與音量，切換色彩模式與情境，或暫停自動切換；滾輪可直接調整亮度，右鍵開啟選單。可在介面的「自動化」分頁開關，或設定登入時自動啟動。

```bash
ma270u schedule add 22:00 夜間  # 每天 22:00 套用「夜間」
ma270u windows                  # 列出開啟中的程式名稱
ma270u app add mpv cinema       # 使用 mpv 時切到電影模式，離開後切回
```

- 定時項目只在時間到時套用一次，之後可手動調整。有兩筆以上時，背景程式啟動時會套用目前時段的情境。
- 依程式切換只支援 X11，Wayland 不允許程式偵測使用中的視窗。程式規則生效期間，定時切換會延後到離開該程式之後。
- 規則存在 `~/.config/ma270u/automation.json`，修改後立即生效。

## 已知限制

- HDR 模式會被螢幕拒絕，推測需要 HDR 訊號。
- 輸入源 `usbc` (`0x15`) 是推測的，尚未驗證。
- 智慧調光開啟時，螢幕可能自行改變亮度。
- USB-C 設定 (`usbc-config`) 的寫入尚未實測；切換可能讓接在螢幕上的 USB 裝置短暫斷線。
- 切換畫面縮放後要等約 3 秒，螢幕在這段時間不接受其他設定。
- MA270U 沒有 PBP 和 KVM，所以不提供。
- 霧玻璃背景需要 X11 和合成器 (compositor)。主視窗只會顯示開啟視窗當時的模糊桌面背景，不含其他視窗；其他環境和高對比模式下不會繪製。

## 程式結構

| 檔案 | 用途 |
|---|---|
| `src/ddc.rs` | DDC/CI 封包與尋找螢幕 |
| `src/controls.rs` | 所有項目、VCP 碼與可用的值；新增項目從這裡開始 |
| `src/monitor.rs` | 讀寫螢幕，寫入後驗證 |
| `src/profiles.rs` | 情境檔 |
| `src/automation.rs` | 自動化規則與切換判斷 |
| `src/daemon.rs` | 系統匣與背景程式 |
| `src/panel.rs` | 系統匣的小面板 |
| `src/worker.rs` | 介面使用的背景讀寫執行緒 |
| `src/windows.rs` | 偵測使用中的視窗、放置小面板、擷取畫面 (X11) |
| `src/backdrop.rs` | 霧玻璃背景 |
| `src/widgets.rs`、`src/style.css` | 圖形介面與小面板共用的元件和樣式 |
| `src/config.rs` | 設定檔、自動啟動與單一執行 |
| `src/cli.rs`、`src/gui.rs` | 命令列與圖形介面 |
| `src/i18n.rs` | 語系偵測與 `.po` 解析 |
| `po/zh_TW.po` | 繁體中文翻譯；`po/ma270u.pot` 是範本 |

測試：`cargo test` (不會碰到螢幕)。開發規範見 `AGENTS.md`。

## 授權

MIT，見 [LICENSE](LICENSE)。

本專案為非官方工具，與 BenQ 無關；文中提及之商標均歸原權利人所有。
