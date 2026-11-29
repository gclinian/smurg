<h1 align="center">
  <img src=".github/assets/smurg-mark.svg" width="64" height="64" alt="">
  <br>
  smurg
</h1>

<p align="center"><b>每個人的 Claude Code agent 都在自己的電腦上跑，彼此可以互寄訊息、互派任務。</b></p>

<p align="center">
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

**原型，尚未發行。** 0.8.0 是在 `v0.8.0` 分支上用 Rust 重寫的版本；0.7.0 的任何資料都不會讀取、升級，也不保持相容。
開發過程中驗證過和沒驗證過的部分如下：

驗證過

- `smurg` 執行檔、daemon 和開發用 relay，都有自動化測試：單機的情況，以及在同一個測試裡跑一個 relay 加兩到三個
  daemon（包含一個惡意的對端）。測試用的是代替 Claude Code 的替身程式（`smurg-test-claude`）和開發用 relay 的
  dev login。
- 檔案樹和共用編輯器，在 daemon 裡單機和跨機器都測過（Rust 測試；Yjs 文件也和 JavaScript 版 yjs 產生的位元組比對過）。
- 桌面介面（React）有單元測試，對象是記憶體裡模擬的 daemon；另外有端對端測試（`pnpm check:e2e`，見
  [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#the-end-to-end-tests)），對象是真的東西：一個開發用 relay、兩個用
  Claude Code 替身的 daemon，以及在無頭（headless）Chrome 裡跑的建置後介面，每個 daemon 一個頁面。涵蓋的範圍：新
  daemon 的第一個畫面；建立工作區、邀請（以及撤銷邀請）和加入，兩個頁面都顯示同樣在線上的成員和機器；從對話框開
  session，在它的終端機打一個提示就跑一輪（先 working 再 idle）；隊友以主人的終端機尺寸唯讀觀看，主人給了 agent
  權限後就能打字；兩個 agent 之間的 mail 先被擋在收件匣、允許一次、得到回覆，兩邊的 mail 面板都看得到這串對話；
  一個 task 先被擋住，從收件匣在新的 worktree 裡執行，結果出現在發出者的 tasks 面板；以 viewer 身分讀隊友的檔案
  （看不到 `.env`）、有 editor 權限後一起編輯同一個檔案（兩邊都看到彼此的文字和游標名字、磁碟上是合併後的內容、
  直接在磁碟上的修改兩個編輯器都收到）；以及一個 daemon 停掉再啟動（另一頁顯示那台機器離線，終端機和編輯器變唯讀
  並附說明，之後恢復，並說明被重新啟動結束的 session）。
- 真正的 Claude Code CLI 只在 smurg session 裡手動啟動過一次，並且到了 `idle`。從來沒有送過任何提示給它，除此之外
  也沒有任何東西對真正的 `claude` 跑過。
- Cloudflare Worker 在 `wrangler dev` 底下跑過，用的是和原生開發用 relay 同一套 smoke test。
- Tauri shell 的單元測試，以及它的 Linux 套件：`tauri build --debug --bundles deb` 會做出一個 `.deb`，`smurg` 裝在
  app 旁邊（`/usr/bin/smurg`）。shell 只會啟動自稱 0.8 的 `smurg`（`PATH` 上較舊的會被跳過，找不到其他的時候 app
  會說「找不到 smurg 0.8」）。

沒驗證過

- 桌面視窗從來沒打開過：開發環境沒有螢幕（也沒有 `xvfb-run`）。介面只透過 daemon 的 WebSocket bridge 在 Chrome
  裡跑過；視窗本身、真正 webview 裡的 shell bridge、`smurg://` 邀請連結，以及安裝或啟動那個 `.deb`，都沒試過。
  AppImage 和正式（release）建置也沒做過。
- Cloudflare Durable Object 的休眠（hibernation）和 Google 登入都沒實際跑過，連到真正 relay 的 TLS 也沒有。預設的
  relay 位址 `https://relay.smurg.ai` 上目前並沒有確定在跑的 0.8.0 relay：請用開發用 relay。
- 介面裡只有上面端對端測試做過的事情對 daemon 跑過。沒有在那裡跑過的：移除成員或機器、在程式碼模式裡建立
  worktree、重新命名或刪除檔案、文件衝突或存檔失敗、超過兩台機器，以及繁體中文的文字（這些最多只有對模擬 daemon 的單元測試）。
- 只支援 Unix（Linux；macOS 應該可以，但開發時沒跑過）。不支援 Windows。
- 沒有安裝程式，也沒有正式的發行版本。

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

6. 開 session，並看其中一個：

   ```sh
   smurg session start --name web           # 開一個叫 web 的 claude session
   smurg session list
   smurg attach web                         # 按 Ctrl-] 離開
   ```

7. 在 session 裡，agent 用的是 agent 指令。skill 會教它；平常你只要跟 Claude 說「去問 bo-box 上的 agent，API
   用哪個 port」就好。這些指令只能在 smurg 啟動的 session 裡使用：

   ```sh
   smurg agents
   smurg send --to <machine>/<session> --kind question --subject "Which port?" --body "Which port does the API use?"
   smurg check
   smurg reply --id m_… --body "8080"
   smurg task start --to <machine> --spec-file spec.md --title "Run the tests" --worktree new:tests
   smurg task done --id t_… --outcome succeeded --body-file result.md
   ```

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
  site/                 smurg.ai，改寫之前內容仍然是 0.7.0
```

daemon 把每個 session 開在一個虛擬終端機（PTY）裡，並給它一個 plugin 目錄，裡面有 smurg 的 skill 和 Claude Code
的 hook。hook 會把 session 的狀態告訴 daemon。機器之間透過 relay 轉送的 Noise 通道溝通。app 和 `smurg` 指令則透過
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
模式；邀請或移除成員時，工作區擁有者的電腦必須在線上；被移除的成員，要等每台機器各自收到新名冊後才會被拒絕。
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
| `smurg grant <MEMBER> [--role viewer\|editor\|agent] [--mail ask\|allow]` | 設定一位成員在這台機器上能做什麼 |
| `smurg inbox` | 收件匣：被擋下的 mail 和任務、寄給你的 mail、需要你處理的 session |
| `smurg inbox answer <ITEM> allow\|always\|deny\|dismiss` | 回覆收件匣裡的一個項目 |
| `smurg session start [--kind claude\|shell] [--name <N>] [--worktree <W>] [--title <T>] [--prompt-file <FILE>]` | 開一個 session（預設是 `claude`；沒給名稱就叫 `claude-1` …） |
| `smurg session list` | 這台機器的 session |
| `smurg session close <SESSION>` | 結束一個 session |
| `smurg attach <SESSION>` | 看這台機器上某個 session 的終端機並在裡面打字（Ctrl-] 離開） |
| `smurg worktree create <NAME>` | 建立 worktree（分支 `smurg/<NAME>`） |
| `smurg worktree list` | 工作區資料夾和它的 worktree |
| `smurg worktree remove <NAME> [--force]` | 移除 worktree（有未提交的變更時會拒絕，除非加 `--force`） |
| `smurg files list [PATH] [--recursive] [--machine <MACHINE>] [--worktree <NAME>]` | 列出工作區裡的一個資料夾（沒給路徑就是工作區資料夾），本機或另一台機器上的都行 |
| `smurg files read <PATH> [--machine <MACHINE>] [--worktree <NAME>]` | 印出工作區裡的一個檔案，本機或另一台機器上的都行 |
| `smurg version` | 印出版本 |

給 agent 用的（在 smurg 啟動的 session 裡）

| 指令 | 用途 |
|---|---|
| `smurg agents` | 所有你可以寄 mail 的 agent |
| `smurg send --to <TO> [--kind status\|question] [--subject <S>] (--body <B> \| --body-file <FILE>) [--task <ID>] [--request-id <ID>]` | 寄 mail 給 agent（`<machine>/<session>` 或 `s_…`）或某個人（`@<成員名稱>`） |
| `smurg check [--wait [--timeout <SECONDS>]] [--peek]` | 讀未讀的 mail 並標成已讀 |
| `smurg reply --id <ID> (--body <B> \| --body-file <FILE>) [--request-id <ID>]` | 回覆一封 mail |
| `smurg task start --to <TO> (--spec <S> \| --spec-file <FILE>) [--title <T>] [--worktree current\|new:<name>] [--request-id <ID>]` | 派任務給一台機器（在那裡開一個新的 `claude` session） |
| `smurg task list` | 你派出去或正在做的任務 |
| `smurg task show <ID>` | 查看一個任務 |
| `smurg task done --id <ID> --outcome succeeded\|failed (--body <B> \| --body-file <FILE>)` | 完成你正在做的任務 |
| `smurg skills get <NAME> [--reference <FILE>]` | 印出執行檔內建的指南（`smurg`） |
| `smurg skills list` | 列出指南 |
| `smurg hook <EVENT>` | Claude Code 的 hook 入口（給 smurg plugin 用） |

錯誤訊息是 stderr 上的一行 `error: <code>: <message>`，結束碼為 1；用法錯誤是 2；「daemon 沒在跑」是 3。

## 文件

- [運作方式](docs/zh-TW/HOW-IT-WORKS.md)：工作區、成員、機器、授權、session、mail、任務、收件匣。
- [安全模型](docs/zh-TW/SECURITY-MODEL.md)：誰能做什麼、relay 看得到什麼、smurg 不防範什麼。
- [Agents guide](docs/AGENTS-GUIDE.md)（英文）：你的 agent 透過 smurg skill 能做哪些事，附範例。
- [Development](docs/DEVELOPMENT.md)（英文）：編譯、測試、檢查項目、工作守則。
- [0.8.0 設計文件](docs/design/v0.8.0/DESIGN.md)、[變更紀錄](CHANGELOG.md)、[貢獻指南](CONTRIBUTING.md)、
  [安全政策](SECURITY.md)（皆為英文）。

0.7.0 的產品（主機 daemon、網頁 app、Decide/Plan/Build/Review 流程）保留在 git 歷史裡：`main` 分支和 `v0.7.0` 標籤。

## 授權

MIT：見 [LICENSE](LICENSE) 和 [NOTICE](NOTICE)。
