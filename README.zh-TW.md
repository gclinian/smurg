<h1 align="center">
  <img src=".github/assets/smurg-mark.svg" width="64" height="64" alt="">
  <br>
  smurg
</h1>

<p align="center"><b>每個人的 Claude Code agent 都在自己的電腦上跑，彼此可以互寄訊息、互派任務。</b></p>

<p align="center">
  <a href="https://smurg.ai/zh-TW/">smurg.ai</a> ·
  <a href="docs/zh-TW/HOW-IT-WORKS.md">運作方式</a> ·
  <a href="docs/zh-TW/SECURITY-MODEL.md">安全模型</a> ·
  <a href="docs/AGENTS-GUIDE.md">Agents guide（英文）</a> ·
  <a href="docs/DEVELOPMENT.md">開發（英文）</a> ·
  <a href="README.md">English</a>
</p>

## smurg 是什麼

smurg 是給用 Claude Code 工作的小團隊用的工作區。

- 每個人在自己的電腦上跑自己的 Claude Code session。操作介面就是真正的 Claude Code CLI（`claude`），開在終端機裡。
- 這些 session 裡的 agent 可以透過 smurg 互寄訊息（mail）、互派任務（task），同一台電腦或跨電腦都行。smurg
  會給每個 session 一個 skill，agent 從裡面學會怎麼做。
- 隊友可以看彼此的 Claude Code session。要在別人的 session 裡打字，必須先拿到那台電腦主人給的授權（grant）。
- 每台電腦另外提供 git worktree、個人收件匣（inbox），以及檔案樹和共用編輯器：好幾個人可以同時編輯同一個檔案。

電腦之間靠一個小小的 relay 連線。relay 只轉送加密過的位元組，看不到內容。

## 目前狀態

**0.8.3 版。** 0.8 是用 Rust 重寫的版本：0.7.0 的任何資料都不會讀取、升級，也不保持相容。它還很新。
0.8.1 是第一個有人實際操作過桌面視窗的版本。那次測試找到 18 個問題；0.8.2 修了其中 15 個，以及後來兩輪視窗測試找到的問題
（[CHANGELOG.md](CHANGELOG.md)，英文）。如果你裝的是 0.8.0 或 0.8.1，請換成 0.8.2：0.8.1 的 app 裡，需要確認的按鈕按了沒反應
（結束 session、撤銷邀請、移除成員）。0.8.3 新增：你自己啟動的 Claude Code 也能當 agent、一行指令安裝 `smurg`、
以及任何發行版都能跑的 Linux 指令。共用的 relay `https://relay.smurg.ai` 已經在運作。
以下是 `main` 上的程式驗證過和沒驗證過的部分：

驗證過

- Rust workspace（`cargo test --workspace`）：286 個測試通過、0 個失敗、1 個略過（對一個已經在跑的 relay 做的 relay
  smoke test）。其中 34 個是網站（smurg.ai：下載連結、頁面產生器和指令的安裝腳本）的測試。這些測試在單機上，以及在同一個測試裡跑一個 relay 加兩到三個 daemon（包含一個惡意的對端），測
  `smurg` 執行檔、daemon 和開發用 relay，也測檔案樹和共用編輯器的單機和跨機器情況（Yjs 文件也和 JavaScript 版 yjs
  產生的位元組比對過）。測試用的是代替 Claude Code 的替身程式（`smurg-test-claude`）和開發用 relay 的 dev login。
  其中一個測試（`check_acknowledges_only_after_the_output_was_written`）只在 Linux 上跑。
- 同一批 Rust 測試在 macOS 上：在一台 Apple silicon 的 Mac（macOS 27）把 0.8.2 的 247 個測試跑一次，245 個通過（兩個只在
  Linux 上跑的測試不會在那裡編譯；網站的測試是之後才加的），另外每次發行也在 GitHub 的 `macos-15` runner 上的 CI 跑過。
- GitHub 上的 CI（`.github/workflows/ci.yml`）：每次發行（0.8.0、0.8.1、0.8.2）的那個 commit，五個工作全部通過。
- 你自己啟動的 Claude Code 當 agent，不用 app、不用視窗（0.8.3 新增）：在 Linux 上用真的 Claude Code 2.1.333，
  兩個終端機（tmux）裡的兩個 session 聽到白話請求後自己註冊，一個問另一個問題，閒置的那個由 plugin 的 hook 叫醒；
  也試了 daemon 重新啟動、`/clear`、關掉 Claude Code，以及一次 `claude -p`。macOS 上沒有試過。
- 桌面介面的單元測試（vitest、jsdom，對象是記憶體裡模擬的 daemon）：27 個檔案、181 個測試通過。
- Tauri shell（在 `apps/desktop/src-tauri` 裡跑 `cargo test`）：29 個測試通過，clippy 沒有警告。沒有打開過視窗。
- 端對端（`pnpm check:e2e`，見 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#the-end-to-end-tests)）：11 個情境，對象是
  一個開發用 relay 和真的 daemon（先兩個，後來三個，都用 Claude Code 替身），以及在無頭（headless）系統 Chrome 裡跑的
  建置後介面，每個 daemon 一個頁面。全部通過：
  1. 初次設定：新的 daemon 顯示歡迎畫面；建立工作區、邀請、加入之後，兩個頁面顯示同樣的成員和機器，都在線上；
  2. Claude session：從對話框開啟，打一個提示就跑一輪；B 先唯讀觀看，拿到 agent 權限後就能打字；
  3. mail：B 的 agent 問 A 的 agent；A 在收件匣允許一次；A 的 agent 回覆；兩邊的 mail 面板都看得到這串對話；
  4. 任務：B 的 agent 派給 A 的機器一個在新 worktree 裡做的任務；A 從收件匣執行；結果出現在 B 的 tasks 面板；
  5. 程式碼模式：B 以 viewer 身分讀 A 的檔案；有 editor 權限後兩人一起打字、看得到彼此，磁碟上的檔案是合併後的內容；
     直接在磁碟上的修改兩邊都收到；
  6. A 的 daemon 停掉：B 顯示 A 離線，它的終端機和編輯器變唯讀；重新啟動後恢復，並說明被結束的 session；
  7. 既有成員的第二台電腦：加入表單會等擁有者核准；擁有者在收件匣看到是誰、哪台電腦和它的金鑰，然後允許；不會用掉
     邀請的次數；
  8. 程式碼模式：editor 可以改一般檔案，但不能改工具設定（`.claude/settings.json`）；頁面會說明原因；
  9. 被擋下的 mail：沒有 agent 權限的成員最多只能有 16 封信在等；第 17 封會被拒絕，B 的頁面會說明原因；
  10. 損壞的狀態檔：A 的 daemon 重新啟動後，A 的頁面列出它已被移到一旁、什麼都沒刪除，工作區照常運作；
  11. 強化：每個頁面都在 `Object.prototype` 凍結的狀態下執行，而且沒有任何頁面出現腳本錯誤。
- Linux x64 的發行版建置，做法和 release workflow 相同：`.deb` 和 `.AppImage` 裡各有一個會回報自己版本的 `smurg`。
  沒有實際安裝這些套件，也沒有啟動裡面的 app。
- macOS（Apple silicon）的發行版建置：帶 ad hoc 簽章的 `smurg.app` 和 `.dmg`。這個 app 透過 ssh 用暫存的狀態資料夾
  啟動過一次：它持續執行、啟動了自己內含的 `smurg` daemon，`smurg status` 也有回應。沒有人看到它的視窗。

- 真的 Claude Code（2.1.332）在那台 Mac 上，兩個 daemon 加開發用 relay，從命令列操作（在 tmux 裡用 `smurg attach`）：
  session 回答了打進去的提示；一位成員的 Claude 依要求用 skill 找到另一位成員的 agent 並送出問題；問題先停在對方
  的收件匣，等對方允許；對方的 agent 被叫醒、先問了自己的使用者、再回覆；第一個 agent 被叫醒並拿到回覆。兩個喚醒的修正
  都各自看過「0.8.0 會失敗、修正後成功」。
- 用 Finder 的方式（LaunchServices，`PATH=/usr/bin:/bin:/usr/sbin:/sbin`）在那台 Mac 上啟動桌面 app：0.8.0 啟動的
  daemon 找不到 `claude`；修正後 daemon 拿到登入 shell 的 `PATH`，並成功開了 Claude session。
- 桌面視窗：在另一台 Mac（macOS 26.5、Apple M3）上，由另一個 Claude Code session 用滑鼠和鍵盤實際操作，以 Finder 的方式
  啟動，搭配真的 Claude Code（2.1.332），共三輪。第一輪是發行的 0.8.1：13 個情境（終端機裡的 Claude session 和 shell
  session、編輯器、邀請第二位成員、兩位成員的 agent 之間的問答、在對方機器的新 worktree 裡執行的任務、以檢視權限讀取和以
  編輯權限修改隊友的檔案、兩種語言、關閉再重開 app）全部可用，並找到 18 個問題。第二輪是含第一批修正的版本。第三輪是在那台
  Mac 上用 0.8.2 最後的程式碼建置的版本，那個 session 也自己修正到找不到壞掉的地方為止：13 個情境再跑一次、六個確認對話框、
  對話框關閉後／重啟後／切換畫面後／點了介面之後的鍵盤、右鍵、窄窗格裡 62 欄的 Claude、問閒置 agent 問題時的收件匣項目和
  通知、取消登入，以及開著注音輸入法時的 Esc 和 Ctrl 按鍵（用系統按鍵事件送出，不是實體鍵盤）。不是每一項都在最後一個
  建置上重測過；那一輪的幾個建置之間只差一個樣式數值和一條鍵盤規則。
- Cloudflare 上的共用 relay（`https://relay.smurg.ai`，以 0.8.1 部署）：從 `smurg` 指令用 Google 登入，以及在瀏覽器已經登入
  relay 的情況下，從 app 的「登入」按鈕登入。

沒驗證過

- 0.8.2 發行的安裝檔本身沒有在視窗裡看過：最後幾輪視窗測試用的是在測試者的 Mac 上建置的版本（用的 macOS SDK 比發行版
  新，標題列在那裡看起來不一樣）。
- 桌面視窗只在一台 Mac 上用過。Linux 上沒有人看過（測試機沒有螢幕），淺色外觀也沒試過，也沒有人用輸入法實際在裡面打過字。
  這個 app 沒有 Apple 簽章，所以用瀏覽器下載後，macOS（Gatekeeper）會擋下它。在中文的 macOS 26.5.1 上，用 Chrome 下載
  發佈的 0.8.2（Apple 晶片版），再用 Finder 複製到測試資料夾，打開時出現「未打開「smurg」」的警告，按鈕是「完成」和
  「丟到垃圾桶」，後者是醒目的那一個。在 macOS 27.2 上，手動加上隔離標記、又在第一次啟動之前移除的副本則正常啟動。
  Apple 自己的做法（在「系統設定」按「強制打開」）沒有試過。
- 共用 relay 只試過登入，而且只用一個帳號：沒有讓兩台機器的工作區透過它運作，所以 Cloudflare Durable Object 的休眠
  （hibernation）和經過 TLS 的 room 都沒有實際跑過。其他人的 Google 登入也沒試過。
- 從來沒有用過兩台真的電腦：所有兩位成員的測試，都是兩邊跑在同一台電腦上，透過同一台電腦上的 relay。網路、睡眠和
  重新連線都沒試過。
- Intel 的 macOS 和 arm64 的 Linux 都沒有跑過：它們的發行版是在 GitHub 的 runner 上建置的。

另外：smurg 只能在 Unix（Linux 和 macOS）上跑，不支援 Windows。

## 安裝

從 <https://smurg.ai/zh-TW/> 下載（按鈕給的就是最新 release 的檔案），或直接到
[最新的 release](https://github.com/gclinian/smurg/releases/latest) 下載。另外需要 Claude Code（`claude`）和 git。

- **桌面 app** 內含 `smurg` 執行檔。Linux：`smurg-desktop-<版本>-linux-<x64|arm64>.deb`（Debian、Ubuntu）或
  `.AppImage`（任何發行版）。macOS：`smurg-desktop-<版本>-darwin-<arm64|x64>.dmg`；app 沒有 Apple 簽章，複製到
  「應用程式」之後、第一次打開之前，請執行 `xattr -dr com.apple.quarantine /Applications/smurg.app`（在 macOS 27
  上，警告還開著的那一份 app，執行這行指令沒有用：先在警告視窗按「完成」，不要按「丟到垃圾桶」，或從 `.dmg` 再複製一次）。
- **只要 `smurg` 指令**（例如沒有螢幕的伺服器），macOS 和 Linux 都只要一行：

  ```sh
  curl -fsSL https://smurg.ai/install.sh | sh
  ```

  它會下載最新版裡適合這台電腦的 `smurg`，和該版的 `SHA256SUMS` 比對，再放進 `~/.local/bin`（不用 sudo；
  `SMURG_INSTALL_DIR` 可以指定別的資料夾，`SMURG_VERSION` 可以指定別的版本）。腳本在
  [scripts/install.sh](scripts/install.sh)。也可以自己解開 `smurg-<版本>-<target>.tar.gz`，把 `smurg` 放到你的
  `PATH` 上。從 0.8.3 起，Linux 的指令是靜態連結的程式：x86-64 和 64 位元 ARM 的任何 Linux 都能跑，不管用哪個
  libc（0.8.2 的要 glibc 2.39 才不會出現警告）。
  在伺服器上接著做：讓 `smurg daemon` 一直跑著（例如放在 `tmux` 裡），執行 `smurg login`（它會印出一個網址和
  一組代碼，在任何裝置的瀏覽器上確認即可），再執行 `smurg join <連結> <資料夾>`。

release 裡的 `SHA256SUMS` 列出每個檔案的檢查碼。

電腦之間透過 relay 相連。預設是共用的 relay `https://relay.smurg.ai`（用 Google 登入），由維護者手動部署
（[docs/RELEASING.md](docs/RELEASING.md)，英文）。你也可以用下面「從原始碼試用」的開發用 relay，或自己部署一個 relay，
再用 `smurg login --relay <origin>` 指定。

## 從原始碼試用

需要 Rust（版本見 `rust-toolchain.toml`）、git 和一台 Unix 電腦。下面的步驟在同一台電腦上跑兩台「機器」，各自有
自己的狀態目錄，再加一個開發用 relay。狀態目錄的路徑請保持簡短：Unix socket 的路徑上限大約是 100 個位元組。

1. 編譯：

   ```sh
   cargo build --workspace
   export PATH="$PWD/target/debug:$PATH"
   ```

2. 啟動開發用 relay（終端機 1）。它聽在 `http://127.0.0.1:8787`，有不需要瀏覽器的 dev login：

   ```sh
   smurg-relay-dev
   ```

3. 啟動第一台機器的 daemon（終端機 2）。`SMURG_HOME` 是它的狀態目錄（預設是 `~/.smurg/node`）：

   ```sh
   SMURG_HOME=/tmp/sm-ann smurg daemon
   ```

   `claude` 類型的 session 會執行你 `PATH` 上的 `claude`，用的是你自己的 Claude Code 登入。不想用它的話，啟動
   daemon 時加上 `SMURG_CLAUDE_BIN=$PWD/target/debug/smurg-test-claude`（測試用的替身，不會連到任何模型）。

4. 登入、建立工作區、產生邀請連結（終端機 3）：

   ```sh
   export SMURG_HOME=/tmp/sm-ann
   smurg login --relay http://127.0.0.1:8787 --dev-name Ann --dev-email ann@example.com
   smurg workspace create ~/code/myproject --name demo
   smurg invite
   ```

   `smurg invite` 會印出像 `http://127.0.0.1:8787/join/ws_…#k=…&s=…` 這樣的連結。

5. 第二台機器（終端機 4 跑 daemon，終端機 5 下指令）：

   ```sh
   SMURG_HOME=/tmp/sm-bo smurg daemon
   ```

   ```sh
   export SMURG_HOME=/tmp/sm-bo
   smurg login --relay http://127.0.0.1:8787 --dev-name Bo --dev-email bo@example.com
   smurg join '<邀請連結>' ~/code/myproject-bo --machine-name bo-box
   smurg members
   ```

   兩個 daemon 都會拿電腦的主機名稱當機器名稱，所以第二台要用 `--machine-name` 取另一個名字。

   Bo 在這裡是新成員，所以邀請會直接讓他加入。如果是已經是成員的帳號的另一台電腦（Ann 自己的，或 Bo 的另一台），
   光有邀請不會把它加進來：它的 `smurg join` 會等待（每 10 秒再問一次，最多 100 秒），而在擁有者的機器上，
   `smurg inbox` 會列出是誰在問、那台電腦的名稱和它的金鑰指紋（機器 id 的前 16 個十六進位字元，在那台電腦上用
   `smurg status` 可以看到）。`smurg inbox answer i_… allow` 會把它加進來，不會用掉邀請的次數；`deny` 則拒絕它，
   並把它的金鑰記為已移除（`smurg machine forgive` 可以再忘掉）。

   這些給人用的指令請在一般的終端機裡執行。在 Claude Code session（或 smurg 啟動的 session）裡執行會被拒絕，錯誤代碼
   是 `owner_only`（「this command is for the person, not for an agent」）。

6. 開 session，並看其中一個：

   ```sh
   smurg session start --name web           # 開一個叫 web 的 claude session
   smurg session list
   smurg attach web                         # 按 Ctrl-] 離開
   ```

7. 在 session 裡，agent 用的是 agent 指令。skill 會教它；平常你只要跟 Claude 說「去問 bo-box 上的 agent，API
   用哪個 port」就好。這些指令可以在 smurg 啟動的 session 裡使用，也可以在你自己啟動、而且已經註冊的 Claude Code
   裡使用（見下方）：

   ```sh
   smurg agents
   smurg send --to <machine>/<session> --kind question --subject "Which port?" --body "Which port does the API use?"
   smurg check
   smurg reply --id m_… --body "8080"
   smurg task start --to <machine> --spec-file spec.md --title "Run the tests" --worktree new:tests
   smurg task done --id t_… --outcome succeeded --body-file result.md
   ```

   你自己在終端機裡開的 Claude Code 也可以當 agent，不需要 app，也不需要 smurg 的任何視窗。每台電腦裝一次 plugin，
   照平常的方式在工作區資料夾裡啟動 Claude Code，然後請它加入：

   ```sh
   smurg plugin install                     # 一次就好：把 skill 和 hook 裝進你這個使用者的 Claude Code
   claude                                   # 然後說：用 api 這個名字加入 smurg 工作區
   ```

   它會執行 `smurg session register --name api`，在你關掉它之前都是 `<machine>/api`。smurg 沒辦法顯示它的終端機；
   有 mail 時由 plugin 的 hook 叫醒它。見
   [docs/AGENTS-GUIDE.md](docs/AGENTS-GUIDE.md#your-own-claude-code-as-an-agent-without-the-app)（英文）。

8. 沒有授權的成員寄來的 mail，會先放在收件那台電腦主人的收件匣裡。在那台機器上：

   ```sh
   smurg inbox
   smurg inbox answer i_… allow             # 也可以是 always、deny、dismiss
   smurg grant Bo --role agent              # 讓 Bo 在這台機器上打字、開 session、派任務
   ```

9. 用 `smurg stop` 停掉 daemon（它的 session 會跟著結束），relay 則按 Ctrl-C 停止。

### 桌面介面

介面的程式在 `apps/desktop/ui`。它需要 Node.js 和 pnpm，透過 repo 自己的設定取得（不會在系統上安裝任何全域工具）：

```sh
scripts/bootstrap-tools.sh
source scripts/env.sh
pnpm install
```

在瀏覽器裡連到正在跑的 daemon：

```sh
SMURG_HOME=/tmp/sm-ann smurg daemon --ui-bridge 8790
pnpm --filter @smurg/desktop-ui dev
```

接著打開 `http://localhost:5174/?bridge=8790&token=<token>`，`<token>` 是 `$SMURG_HOME/run/owner.token` 檔案的內容。
`pnpm --filter @smurg/desktop-ui dev:mock` 則是不需要 daemon，改用內建的模擬資料。

當成桌面 app 跑（Tauri 2；在 Linux 上需要的系統函式庫列在 [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md)）：

```sh
SMURG_BIN=$PWD/target/debug/smurg pnpm --filter @smurg/desktop-ui tauri dev
```

這個 shell 會連到 daemon 的 socket，沒有 daemon 在跑時會自己啟動 `smurg daemon`：先用 `SMURG_BIN`，再來是 app 旁邊的
`smurg`，最後是 `PATH` 上第一個自稱 0.8 的（`smurg version`）。這條路還沒在有螢幕的環境試過（見「目前狀態」）。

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
apps/
  desktop/              桌面 app：src-tauri/（Tauri 2 shell）和 ui/（React、xterm.js、Monaco）
```

daemon 把每個 session 開在一個虛擬終端機（PTY）裡，並給它一個 plugin 目錄，裡面有 smurg 的 skill 和 Claude Code
的 hook。hook 會把 session 的狀態告訴 daemon。你自己啟動的 Claude Code 用 `smurg session register` 加入；daemon 沒有它的
終端機，同一個 plugin 的 hook 會回報它的狀態，並在有 mail 時叫醒它。機器之間透過 relay 轉送的 Noise 通道溝通。app 和 `smurg` 指令則透過
Unix socket 跟 daemon 溝通。設計文件在 [docs/design/v0.8.0/DESIGN.md](docs/design/v0.8.0/DESIGN.md)（英文）。

## 信任模型（摘要）

- **每台電腦自己做主。** 別台機器送來的每個請求，daemon 都會對照這台電腦主人給那位成員的授權來檢查。沒有任何
  工作區層級的角色能讓一個成員在別人的電腦上做事。
- **授權**以「每台機器 × 每位成員」為單位：`viewer`（預設：列出 session、看終端機、讀檔案）、`editor`（還能改檔案）、
  `agent`（還能在終端機打字、開 session、派任務）。mail 的設定是 `ask`（預設：先放進主人的收件匣）或 `allow`。
  沒有 `agent` 角色的成員派來的任務，一律要先問過。
- **工作區擁有者的金鑰**決定誰是成員、哪些機器屬於誰（簽章過的名冊），但不決定任何人電腦上發生的事。
- **relay** 看得到工作區 id、機器 id、帳號、資料大小和時間，看不到內容。
- **mail 絕不會被當成文字打進終端機。** smurg 只會告訴 agent 有信在等；agent 用 `smurg check` 讀信，每封信都標明是誰寄的。

已知的限制：session 是用電腦主人的作業系統帳號、他的 Claude Code 和 Claude 帳號在跑；有 `agent` 角色的成員，在那台
電腦上被信任的程度等同主人；別的 agent 寄來的 mail 是模型會讀的文字，對信裡要求的事，把關的是 Claude Code 自己的權限
模式；邀請或移除成員、允許成員的新電腦時，工作區擁有者的電腦必須在線上；被移除的成員，要等每台機器各自收到新名冊後才會被拒絕。
詳見 [docs/zh-TW/SECURITY-MODEL.md](docs/zh-TW/SECURITY-MODEL.md)。

## 指令

整理自 `smurg --help` 和各指令的 `--help`（每個指令都可以加 `--json` 和 `--workspace <ID>`）。

給人用的

| 指令 | 用途 |
|---|---|
| `smurg daemon [--ui-bridge <PORT>]` | 在前景跑 daemon；`--ui-bridge` 另外在 127.0.0.1 上用 WebSocket 提供本機 API（開發和測試用） |
| `smurg status` | daemon 的狀態：這台機器、帳號和工作區 |
| `smurg stop` | 停掉 daemon（它的 session 會結束） |
| `smurg login [--relay <RELAY>] [--dev-name <N> --dev-email <E>]` | 登入 relay（在瀏覽器頁面確認代碼），或用 `--dev-name`、`--dev-email` 登入開發用 relay |
| `smurg logout` | 忘掉 relay 帳號 |
| `smurg workspace create <FOLDER> [--name <NAME>]` | 在一個資料夾建立工作區（沒給名稱就用資料夾名稱） |
| `smurg workspace list` | 這台機器的工作區 |
| `smurg invite [--uses <N>] [--days <N>]` | 產生邀請連結（只能在擁有者的機器上） |
| `smurg invite list` | 這台機器保存的邀請 |
| `smurg invite revoke <ID>` | 撤銷一個邀請 |
| `smurg join <LINK> <FOLDER> [--machine-name <NAME>]` | 用邀請連結加入工作區 |
| `smurg members` | 成員、他們的機器，以及這台機器給他們的授權 |
| `smurg member remove <MEMBER>` | 移除一位成員和他所有的機器（只能在擁有者的機器上） |
| `smurg machine remove <MACHINE>` | 移除一台機器（只能在擁有者的機器上） |
| `smurg machine forgive <MACHINE>` | 忘掉一台已移除機器的金鑰（用它的 id 或原本的名稱），讓它可以再加入：要有邀請，而如果它的帳號已經是成員，還要你核准 |
| `smurg grant <MEMBER> [--role viewer\|editor\|agent] [--mail ask\|allow]` | 設定一位成員在這台機器上能做什麼 |
| `smurg inbox` | 收件匣：被擋下的 mail 和任務、寄給你的 mail、需要你處理的 session（太長的內文和任務說明會截短） |
| `smurg inbox show <ITEM>` | 完整顯示一個項目 |
| `smurg inbox answer <ITEM> allow\|always\|deny\|dismiss` | 回覆收件匣裡的一個項目：`allow`、`always`、`deny`（被擋下的 mail 和任務、機器加入）或 `dismiss` |
| `smurg session start [--kind claude\|shell] [--name <N>] [--worktree <W>] [--title <T>] [--prompt-file <FILE>]` | 開一個 session（預設是 `claude`；沒給名稱就叫 `claude-1` …；標題就是 `claude --name`） |
| `smurg session list` | 這台機器的 session |
| `smurg session close <SESSION>` | 結束一個 session（自己註冊的 Claude Code 只會從清單拿掉） |
| `smurg plugin install` | 把 smurg plugin 裝進你這個使用者的 Claude Code（`claude plugin install smurg@smurg`），給你自己啟動的 Claude Code 用 |
| `smurg plugin uninstall` | 把它移除 |
| `smurg plugin path` | 印出 plugin 的資料夾，只給單一 session 用：`claude --plugin-dir "$(smurg plugin path)"` |
| `smurg attach <SESSION> [--machine <MACHINE>] [--allow-clipboard]` | 看某個 session 的終端機並在裡面打字（Ctrl-] 離開）。`--machine`：另一台機器上的 session，它的輸出會經過過濾（剪貼簿、標題和裝置控制序列都不會傳到你的終端機）。`--allow-clipboard`：讓這台機器上的 session 設定你的剪貼簿（OSC 52） |
| `smurg worktree create <NAME>` | 建立 worktree（分支 `smurg/<NAME>`） |
| `smurg worktree list` | 工作區資料夾和它的 worktree |
| `smurg worktree remove <NAME> [--force]` | 移除 worktree（有未提交的變更時會拒絕，除非加 `--force`） |
| `smurg files list [PATH] [-r\|--recursive] [--machine <MACHINE>] [--worktree <NAME>]` | 列出工作區裡的一個資料夾（沒給路徑就是工作區資料夾），本機或另一台機器上的都行 |
| `smurg files read <PATH> [--machine <MACHINE>] [--worktree <NAME>]` | 印出工作區裡的一個檔案，本機或另一台機器上的都行 |
| `smurg version` | 印出版本 |

給 agent 用的（在 smurg 啟動的 session 裡，或自己註冊的 Claude Code 裡）

| 指令 | 用途 |
|---|---|
| `smurg agents` | 所有你可以寄 mail 的 agent |
| `smurg send --to <TO> [--kind status\|question] [--subject <S>] (--body <B> \| --body-file <FILE>) [--task <ID>] [--request-id <ID>]` | 寄 mail 給 agent（`<machine>/<session>` 或 session id）或某個人（`@<成員名稱>`） |
| `smurg check [--wait [--timeout <SECONDS>]] [--peek]` | 讀未讀的 mail 並標成已讀（印出來之後才標；`--peek` 什麼都不標；預設最多等 300 秒） |
| `smurg reply --id <ID> (--body <B> \| --body-file <FILE>) [--request-id <ID>]` | 回覆一封 mail |
| `smurg task start --to <TO> (--spec <S> \| --spec-file <FILE>) [--title <T>] [--worktree current\|new:<name>] [--request-id <ID>]` | 派任務給一台機器（機器名稱，或用 `<machine>/<session>` 指那個 agent 所在的機器；在那裡開一個新的 `claude` session） |
| `smurg task list` | 你派出去或正在做的任務 |
| `smurg task show <ID>` | 查看一個任務 |
| `smurg task done --id <ID> --outcome succeeded\|failed (--body <B> \| --body-file <FILE>)` | 完成你正在做的任務 |
| `smurg skills get <NAME> [--reference <FILE>]` | 印出執行檔內建的指南（`smurg`） |
| `smurg skills list` | 列出指南 |
| `smurg hook <EVENT>` | Claude Code 的 hook 入口（給 smurg plugin 用）；`smurg hook wait` 是叫醒註冊 session 的背景 hook |
| `smurg session register [--name <NAME>] [--title <TITLE>]` | 在你自己啟動的 Claude Code 裡：讓它成為工作區的 agent |
| `smurg session me` | 這個 session 的地址、工作區和狀態 |
| `smurg session leave` | 註冊的 session 不再當 agent |

錯誤訊息是 stderr 上的一行 `error: <code>: <message>`，結束碼為 1；用法錯誤是 2；「daemon 沒在跑」是 3。

## 文件

- [運作方式](docs/zh-TW/HOW-IT-WORKS.md)：工作區、成員、機器、授權、session、mail、任務、收件匣。
- [安全模型](docs/zh-TW/SECURITY-MODEL.md)：誰能做什麼、relay 看得到什麼、smurg 不防範什麼。
- [Agents guide](docs/AGENTS-GUIDE.md)（英文）：你的 agent 透過 smurg skill 能做哪些事，附範例。
- [Development](docs/DEVELOPMENT.md)（英文）：編譯、測試、檢查項目、工作守則。
- [Releasing](docs/RELEASING.md)（英文）：如何發行新版本、如何部署共用的 relay。
- [0.8.0 設計文件](docs/design/v0.8.0/DESIGN.md)、[變更紀錄](CHANGELOG.md)、[貢獻指南](CONTRIBUTING.md)、
  [安全政策](SECURITY.md)（皆為英文）。

0.7.0 的產品（主機 daemon、網頁 app、Decide/Plan/Build/Review 流程）保留在 git 歷史裡：`v0.7.0` 標籤。

## 授權

MIT：見 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。
