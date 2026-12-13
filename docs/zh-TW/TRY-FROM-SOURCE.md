# 從原始碼試用 smurg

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

   沒加 `--kind` 開的 agent session，會執行你 `PATH` 上 `claude`、`codex`、`agy` 裡第一個找到的，用的是你自己在那個程式
   的登入。不想用它們的話，啟動 daemon 時加上 `SMURG_CLAUDE_BIN=$PWD/target/debug/smurg-test-claude`（Claude Code 的測試
   替身，不會連到任何模型）。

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
   光有邀請不會把它加進來：它的 `smurg join` 會立刻回來，由它的 daemon 在背景繼續問（`smurg status` 看得到），而在擁有者的機器上，
   `smurg inbox` 會列出是誰在問、那台電腦的名稱和它的金鑰指紋（機器 id 的前 16 個十六進位字元，在那台電腦上用
   `smurg status` 可以看到）。`smurg inbox answer i_… allow` 會把它加進來，不會用掉邀請的次數；`deny` 則拒絕它，
   並把它的金鑰記為已移除（`smurg machine forgive` 可以再忘掉）。

   這些給人用的指令在你自己的 Claude Code 裡也能用（你自己啟動的，或 smurg 為你啟動的 session）。只有替別的成員做事的
   session（smurg 為別的成員發起的任務啟動的，或別的成員啟動的）會拿到錯誤代碼 `owner_only`。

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

   你自己在終端機裡開的 Claude Code 也可以當 agent，不需要 app，也不需要 smurg 的任何視窗。`smurg setup` 會在每台
   電腦裝一次 plugin（用開發用 relay 時，先像上面那樣登入：`smurg setup` 會找到帳號，不會再開始登入）。之後你在工作區
   資料夾裡啟動的 Claude Code，只要 plugin 已經載入，就會自己成為 agent；在別的地方，就請它加入：

   ```sh
   smurg setup                              # 一次就好：把 skill 和 hook 裝進你這個使用者的 Claude Code
   claude                                   # 在工作區資料夾裡；在別的地方就說：用 api 這個名字加入 smurg 工作區
   ```

   在你關掉它之前，它都是 `<machine>/<名稱>`。smurg 沒辦法顯示它的終端機；
   有 mail 時由 plugin 的 hook 叫醒它。見
   [docs/AGENTS-GUIDE.md](../AGENTS-GUIDE.md#your-own-claude-code-as-an-agent-without-the-app)（英文）。

8. 別的成員寄來的 mail 和任務，預設會直接送達。想試試收件匣，就先在收件的那台機器上讓它們等著，再寄一次：

   ```sh
   smurg grant --default --role viewer --mail ask   # 沒有自己授權的成員：只能看、先問過
   smurg inbox
   smurg inbox answer i_… allow             # 也可以是 always、deny、dismiss
   smurg grant --default --role agent --mail allow  # 改回預設（他們又能在這裡打字、寫提示）
   smurg grant Bo --role agent              # 或只讓 Bo 在這台機器上能打字、開 session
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

當成桌面 app 跑（Tauri 2；在 Linux 上需要的系統函式庫列在 [docs/DEVELOPMENT.md](../DEVELOPMENT.md)）：

```sh
SMURG_BIN=$PWD/target/debug/smurg pnpm --filter @smurg/desktop-ui tauri dev
```

這個 shell 會連到 daemon 的 socket，沒有 daemon 在跑時會自己啟動 `smurg daemon`：先用 `SMURG_BIN`，再來是 app 旁邊的
`smurg`，最後是 `PATH` 上第一個自稱 0.8 的（`smurg version`）。這條路還沒在有螢幕的環境試過（見「目前狀態」）。
