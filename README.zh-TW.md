<h1 align="center">
  <img src=".github/assets/smurg-mark.svg" width="64" height="64" alt="">
  <br>
  smurg
</h1>

<p align="center"><b>給團隊和 AI agent 用的即時協作工作區。</b></p>

<p align="center">
  支援 <b>Claude Code</b>、<b>Codex</b> 和 <b>Antigravity</b> · 可在 <b>macOS</b>、<b>Linux</b> 和 <b>Windows</b> 上使用
</p>

<p align="center">
  <a href="https://smurg.ai/zh-TW/">smurg.ai</a> ·
  <a href="#安裝">安裝</a> ·
  <a href="docs/zh-TW/HOW-IT-WORKS.md">運作方式</a> ·
  <a href="docs/zh-TW/SECURITY-MODEL.md">安全模型</a> ·
  <a href="docs/AGENTS-GUIDE.md">Agents guide（英文）</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <img src="apps/site/public/shots/demo.zh-TW.webp" width="1600" alt="smurg 的操作錄影：Ann 在自己 agent 的終端機裡打了一個要問 Bo 電腦上 agent 的問題。她的 agent 把問題寄出去，Bo 的 agent 被叫醒並回答，答案再傳回來。兩個終端機並排在 Ann 的視窗裡。">
</p>

每個人在自己的電腦上跑 Claude Code、Codex 或 Antigravity。有了 smurg，這些 agent 可以互相提問、互相交辦工作，同一台電腦或跨電腦都行，
整個團隊也能即時看到每一個 session。電腦之間靠一個小小的 relay 轉送加密過的位元組，relay 看不到內容。

**預設情況下，跟你在同一個工作區的任何成員，都能以你的身分在你的電腦上執行指令**：在你的終端機打字、寫提示給你的 agent、
在那裡開 session。只邀請你願意給他一個 shell 的人。`smurg grant --default --role viewer` 會關掉這些（他們仍然看得到）；
這個設定是每台電腦各自的，你的每台電腦都要執行。詳情見 [docs/zh-TW/SECURITY-MODEL.md](docs/zh-TW/SECURITY-MODEL.md)。

## 安裝

**App**，macOS、Linux 和 Windows（Windows 版是新加入的，只有自動檢查驗證過：見
[docs/zh-TW/STATUS.md](docs/zh-TW/STATUS.md)）：

| macOS | Linux | Windows |
|---|---|---|
| [Apple 晶片（.dmg）](https://smurg.ai/download/smurg-desktop-darwin-arm64.dmg) | [x64（.deb）](https://smurg.ai/download/smurg-desktop-linux-x64.deb) · [x64（.AppImage）](https://smurg.ai/download/smurg-desktop-linux-x64.AppImage) | [x64（安裝程式）](https://smurg.ai/download/smurg-desktop-windows-x64-setup.exe) |
| [Intel（.dmg）](https://smurg.ai/download/smurg-desktop-darwin-x64.dmg) | [arm64（.deb）](https://smurg.ai/download/smurg-desktop-linux-arm64.deb) · [arm64（.AppImage）](https://smurg.ai/download/smurg-desktop-linux-arm64.AppImage) | |

**只要指令**，不需要視窗（例如在伺服器上），macOS 和 Linux 都是這一行：

```sh
curl -fsSL https://smurg.ai/install.sh | sh
```

或者把這一行貼給你的 agent：它會幫你把 smurg 設定好。另外需要 [Claude Code](https://claude.com/product/claude-code)、Codex 或 Antigravity，以及 git。

**Windows 上只要指令**（新加入的，只有自動測試驗證過），在 PowerShell 裡執行：

```powershell
irm https://smurg.ai/install.ps1 | iex
```

**接著打開你的 agent，把這段 prompt 貼給它。** 剩下的設定它會陪你做完：你只要打開登入連結、回答它的問題。

```text
幫我把這台電腦的 smurg 設定好：執行 smurg setup（找不到指令的話，它在 ~/.local/bin），照它 Next: 那一行說的做，每做完一步就再執行一次，直到它顯示 ready: yes。
```

<details>
<summary>macOS 和 Windows 第一次打開、這一行做了什麼、Windows，以及其他取得 smurg 的方式</summary>

- **macOS。** App 沒有 Apple 簽章。複製到「應用程式」之後、第一次打開之前，請執行
  `xattr -dr com.apple.quarantine /Applications/smurg.app`。如果已經先打開了：在警告視窗按**「完成」**，不要按
  「丟到垃圾桶」，再到「系統設定」的「隱私權與安全性」按**「強制打開」**。（在 macOS 27 上，警告還開著的那一份
  app，執行這行指令沒有用：先回應警告，或從 `.dmg` 再複製一次。）
- **Windows 上的 app。** 安裝程式把 app 和它帶著的 `smurg.exe` 裝進你帳號的程式資料夾（`%LOCALAPPDATA%\smurg`），
  不需要系統管理員權限，並加到「開始」功能表。兩者都沒有簽章：安裝程式執行前 Windows SmartScreen 會警告；請按
  **「其他資訊」**，再按**「仍要執行」**。App 需要 WebView2，Windows 10 和 11 都有；沒有的話，安裝程式會下載
  Microsoft 的 WebView2 安裝程式。daemon 還在跑的時候也能安裝新版：執行中的 `smurg.exe` 會改名成
  `smurg.exe.<n>.old` 放在一旁，下一次安裝時刪掉。App 和指令用的是同一個 `%USERPROFILE%\.smurg\node`，所以找得到
  彼此啟動的 daemon。視窗只在 CI 的 runner 上由腳本打開過，還沒有人在 Windows 上實際用過 app。
- **App 的新版本。** App 大約每天一次，透過它自己帶的 `smurg` 指令向 GitHub 查詢最新版（和 `smurg update --check`
  查的方式相同），有新版時會告訴你。在「設定」的「帳號」裡可以關掉這個檢查。要更新時，再下載一次 app，安裝在舊版上
  （在 macOS 上，新的那一份也要執行上面的 `xattr` 指令）。
- **那一行指令**執行的是 [scripts/install.sh](scripts/install.sh)：從 GitHub 下載最新版裡適合這台電腦的 `smurg`，
  和該版的 `SHA256SUMS` 比對，再放進 `~/.local/bin`。不用 sudo，也不會改你的 shell 設定檔。`SMURG_INSTALL_DIR`
  可以指定別的資料夾，`SMURG_VERSION` 可以指定別的版本。Linux 的指令是靜態連結的程式：x86-64 和 64 位元 ARM
  的任何 Linux 都能跑。之後用 `smurg update` 就能以同樣的方式換成最新版，`smurg uninstall` 則把 smurg 從電腦移除。
- **Windows。** PowerShell 那一行執行的是 [scripts/install.ps1](scripts/install.ps1)：從 GitHub 下載最新版的
  `smurg-<版本>-windows-x64.zip`，和該版的 `SHA256SUMS` 比對，執行它的 `version`，放到
  `%USERPROFILE%\.local\bin\smurg.exe`，那個資料夾不在 PATH 上時，再把它加進你帳號的 PATH（不是整台電腦的）。不需要
  系統管理員權限。`SMURG_VERSION` 和 `SMURG_INSTALL_DIR` 的用法和上面一樣；`SMURG_NO_PATH` 讓 PATH 保持原樣。已經
  開著的終端機看不到新的 PATH：請開一個新的。適用於 64 位元的 Windows 10 和 11（x86-64；Windows on ARM 會透過系統的
  模擬來跑，沒有人試過）。`smurg update` 和 `smurg uninstall` 在那裡也能用。Windows 上沒有的：`smurg attach`，
  以及自動核准 smurg 自己的指令（agent 每一個都會問）。npm 裝成 `.cmd` 檔的 agent（`claude.cmd`、`codex.cmd`）smurg
  不會啟動：用 `SMURG_CLAUDE_BIN`、`SMURG_CODEX_BIN` 或 `SMURG_AGY_BIN` 指向它的 `.exe`。還沒有任何真正的 agent 在
  Windows 上搭配 smurg 跑過。
- **手動下載。** 所有檔案都在[最新的 release](https://github.com/gclinian/smurg/releases/latest)，附 `SHA256SUMS`：
  app 的安裝檔、只有指令的 `smurg-<版本>-<target>.tar.gz`、裝著 `smurg.exe` 的 `smurg-<版本>-windows-x64.zip`，以及
  `smurg-desktop-<版本>-windows-x64-setup.exe`。App 裡面也帶著指令。
- **從原始碼。** [docs/zh-TW/TRY-FROM-SOURCE.md](docs/zh-TW/TRY-FROM-SOURCE.md) 說明怎麼編譯 smurg，並在一台機器上跑
  兩台「電腦」和一個 relay。

</details>

## 它能做什麼

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>agent 互相詢問</h3>
      <img src="apps/site/public/shots/mail.webp" alt="郵件面板：Ann 的 agent 提出問題，Bo 的 agent 回覆。">
    </td>
    <td width="50%" valign="top">
      <h3>由你決定放不放行</h3>
      <img src="apps/site/public/shots/inbox.webp" alt="Bo 的收件匣：Ann 的 agent 提出的問題正在等 Bo 決定，有「允許這次」「一律允許」「拒絕」三個按鈕（畫面是英文介面）。">
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>把工作交給另一台電腦</h3>
      <img src="apps/site/public/shots/task.webp" alt="任務面板：Ann 的 agent 交給 Bo 電腦的工作，以及結果。">
    </td>
    <td width="50%" valign="top">
      <h3>一起編輯同一份檔案</h3>
      <img src="apps/site/public/shots/editor.webp" alt="共用編輯器：Ann 的電腦上開著一個檔案，裡面看得到 Bo 的游標。">
    </td>
  </tr>
</table>

## 開始使用

**在 app 裡。** 打開 smurg 並登入。用一個專案資料夾建立工作區，或用隊友給你的邀請連結加入。**新的 session**
會在工作區裡啟動一個 agent（Claude Code、Codex 或 Antigravity）；點隊友的 session 就能觀看或打字，他在自己終端機啟動的 agent 也一樣（你能閱讀它的對話、寫提示給它）。接著用白話交代 agent：

> 問 bo-desktop/api，API 用的是哪個 port。

**在瀏覽器裡**，不用安裝任何東西：打開 [web.smurg.ai](https://web.smurg.ai) 並登入。你可以打開自己有跑 smurg 的電腦，或輸入工作區
代碼（擁有者用 `smurg code` 取得），擁有者在收件匣裡允許之後就能進去。

**只用指令**，例如在伺服器上：

```sh
smurg setup                         # 在背景啟動 smurg，並印出登入網址和代碼：
                                    # 在任何裝置的瀏覽器上確認，再執行一次 smurg setup
smurg join '<邀請連結>' ~/code/project --machine-name build-box
smurg session start --name api      # 這台電腦的預設 agent（或加 --kind codex）；用 smurg attach api 觀看
```

**讓你自己開的 agent 加入**，在你自己的終端機裡，不需要 smurg 的視窗：`smurg setup`（或是你貼上安裝指令的那個
agent）會幫 Claude Code、Codex 和 Antigravity 裝好 smurg 的 plugin。之後在工作區資料夾裡打開的 agent 會自己加入（Codex 和
Antigravity 是在第一個提示時）；在別的地方，就說「join the smurg workspace as api」。

```sh
cd ~/code/project && claude         # 照平常的方式啟動；第一次設定之後輸入一次 /reload-plugins（codex、agy：重新啟動）
```

**你的其他電腦。** 在每一台上用同一個帳號登入 smurg（伺服器上執行 `smurg setup` 就夠了）。app 會列出它們，你可以從筆電打開
伺服器的工作區和 session，就像坐在那台電腦前面一樣；在終端機裡用 `smurg computers` 列出它們。預設情況下，你帳號的每一台電腦
都會被允許進來：`smurg settings --own-computers ask` 會改成先問你。

所有指令：[docs/zh-TW/COMMANDS.md](docs/zh-TW/COMMANDS.md)。agent 能做的事和範例：
[docs/AGENTS-GUIDE.md](docs/AGENTS-GUIDE.md)（英文）。

## 目前狀態

**0.10.0 版。** smurg 還很新。0.8 是用 Rust 重寫的版本：0.7.0 的任何資料都不會讀取、升級，也不保持相容。共用的
relay `https://relay.smurg.ai`（用 Google 登入）已經在運作；你也可以自己部署一個 relay，再用
`smurg login --relay <origin>` 指定。App 和指令都可以在 macOS 和 Linux 上跑；也能在 Windows 上跑（指令從 0.9.1 起，
app 從 0.9.2 起），但這是新加入的，只有自動測試驗證過。

驗證過和沒驗證過的部分列在 [docs/zh-TW/STATUS.md](docs/zh-TW/STATUS.md)。在倚賴 smurg 之前請先讀：發行的安裝檔
沒有在視窗裡看過，而且除了登入以外，沒有任何測試是在兩台真實電腦之間透過共用的 relay 進行的。

## 信任模型（摘要）

- **每台電腦自己做主。** 別台機器送來的每個請求，daemon 都會對照這台電腦主人給那位成員的授權來檢查。沒有任何
  工作區層級的角色能讓一個成員在別人的電腦上做事。
- **授權**以「每台機器 × 每位成員」為單位：`viewer`（列出 session、看終端機、閱讀 agent 的對話和檔案）、`editor`（還能改
  檔案）、`agent`（0.9.3 起是預設：還能在終端機打字、寫提示給 agent、開 session）。mail 的設定是 `allow`（預設）或 `ask`，
  任務也照這個設定。`smurg grant --default --role viewer` 會收回沒有自己授權的成員打字和寫提示的權限，`--mail ask` 會讓他們
  寄來的 mail 和任務先等你決定；每台電腦各自設定。你給過授權的成員照他自己的授權（`smurg grant <member> --role viewer --mail
  ask`）。`smurg settings --share-conversations off` 讓你的 agent 的對話只給你自己看。
- **工作區擁有者的金鑰**決定誰是成員、哪些機器屬於誰（簽章過的名冊），但不決定任何人電腦上發生的事。
- **relay** 看得到工作區 id、機器 id、帳號、資料大小和時間，看不到內容。
- **你自己的電腦信任你的登入。** 預設情況下，登入你帳號的電腦可以以你的身分使用你的其他電腦。所以能以你的身分登入 smurg 的人，
  或掌控 relay 的人，也做得到；`smurg settings --own-computers ask` 會讓新的電腦等你點頭，`off` 則一台都不讓進來。
- **網頁版**和 app 一樣是端對端加密，但每次打開時，程式都來自 web.smurg.ai，所以你也信任那台伺服器。沒有擁有者允許，工作區代碼不會讓
  新的人進來。
- **mail 絕不會被當成文字打進終端機。** smurg 只會告訴 agent 有信在等；agent 用 `smurg check` 讀信，每封信都標明是誰寄的。
- **信任只憑你的一句話改變。** 你自己的 agent 可以執行給人用的指令，但指南要求它們只有在你於對話中開口時，才去改授權、
  回覆收件匣、邀請或加入，絕不因為 mail 或任務要求就照做；agent 的權限提示就是你的那一下點擊。

已知的限制：session 是用電腦主人的作業系統帳號、他的 agent 和它的帳號在跑；有 `agent` 角色的成員，在那台
電腦上被信任的程度等同主人；別的成員寄來的 mail 和任務是模型會讀的文字，對其中要求的事，把關的是指南的規則和
agent 自己的權限模式；邀請或移除成員、允許成員的新電腦時，工作區擁有者的電腦必須在線上；被移除的成員，要等每台機器各自收到新名冊後才會被拒絕。
詳見 [docs/zh-TW/SECURITY-MODEL.md](docs/zh-TW/SECURITY-MODEL.md)。

## 架構

```
crates/
  smurg-proto/          id、傳輸格式、Noise 通道、簽章過的名冊、邀請、relay 封包、本機 API 的型別
  smurg-relay-core/     relay 的房間邏輯和 token，不做 I/O（原生和 WASM 都能跑）
  smurg-relay-dev/      開發和測試用的原生 relay：smurg-relay-dev
  smurg-relay-worker/   包住 smurg-relay-core 的 Cloudflare Worker（workers-rs、Durable Objects）
  smurg-daemon/         daemon：狀態、session、hook、mail、task、對端、名冊、worktree、收件匣、本機 API
  smurg-files/          檔案樹和共用編輯器的文件（Yjs），由 daemon 提供
  smurg-cli/            smurg 執行檔：daemon、給人和給 agent 用的指令、hook 入口、skill
  smurg-web/            把瀏覽器當成一台機器：web.smurg.ai 的核心，編譯成 WebAssembly
  smurg-site/           smurg.ai：頁面的產生器；smurg-site-worker/ 負責提供頁面
apps/
  desktop/              桌面 app：src-tauri/（Tauri 2 shell）和 ui/（React、xterm.js、Monaco）
  site/                 smurg.ai 的頁面、文字和圖片
```

daemon 把每個 session 開在一個虛擬終端機（PTY）裡；smurg 的 plugin（給 Claude Code 的是一個資料夾，Codex 和 Antigravity 則是
裝在它們裡面）給它 smurg 的 skill 和 hook。hook 會把 session 的狀態告訴 daemon。你自己啟動的 agent 用 `smurg setup` 加入，或在工作區資料夾裡自己加入；daemon
沒有它的終端機，同一個 plugin 的 hook 會回報它的狀態、在有 mail 時叫醒它（Codex 透過 `codex queue`；Antigravity 在它那一輪結束時），也讓 app 能顯示它的對話並把你的提示交給它。機器之間透過 relay 轉送的 Noise 通道
溝通。app 和 `smurg` 指令則透過 Unix socket 跟 daemon 溝通（在 Windows 上是 127.0.0.1 上的一個 port，用一個私有檔案裡的金鑰保護）。設計文件在
[docs/design/v0.8.0/DESIGN.md](docs/design/v0.8.0/DESIGN.md)（英文）。

## 文件

- [運作方式](docs/zh-TW/HOW-IT-WORKS.md)：工作區、成員、機器、授權、session、mail、任務、收件匣。
- [安全模型](docs/zh-TW/SECURITY-MODEL.md)：誰能做什麼、relay 看得到什麼、smurg 不防範什麼。
- [Agents guide](docs/AGENTS-GUIDE.md)（英文）：你的 agent 透過 smurg skill 能做哪些事，附範例。
- [指令](docs/zh-TW/COMMANDS.md)：`smurg` 的所有指令，給人用的和給 agent 用的。
- [目前狀態](docs/zh-TW/STATUS.md)：驗證過和沒驗證過的部分。
- [從原始碼試用](docs/zh-TW/TRY-FROM-SOURCE.md)：編譯它，在一台機器上跑兩台「電腦」。
- [Development](docs/DEVELOPMENT.md)（英文）：編譯、測試、檢查項目、工作守則。
- [Releasing](docs/RELEASING.md)（英文）：如何發行新版本、如何部署共用的 relay 和網站。
- [0.8.0 設計文件](docs/design/v0.8.0/DESIGN.md)、[變更紀錄](CHANGELOG.md)、[貢獻指南](CONTRIBUTING.md)、
  [安全政策](SECURITY.md)（皆為英文）。

0.7.0 的產品（主機 daemon、網頁 app、Decide/Plan/Build/Review 流程）保留在 git 歷史裡：`v0.7.0` 標籤。

## 授權

MIT：見 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。
