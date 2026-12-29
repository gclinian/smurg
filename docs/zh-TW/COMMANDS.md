# `smurg` 的指令

整理自 `smurg --help` 和各指令的 `--help`（每個指令都可以加 `--json` 和 `--workspace <ID>`）。

給人用的

| 指令 | 用途 |
|---|---|
| `smurg setup [--wait [<SECS>]] [--workspace <ID>] [--name <NAME>]` | 在這台電腦上設定 smurg：在背景啟動 daemon、在每個找得到指令的 agent（Claude Code、Codex、Antigravity）裡安裝 plugin、開始登入、讓執行它的 agent 成為工作區的 agent（`--name` 是它的 session 名稱；沒給就叫 `claude-1`、`codex-1` …），並說明還剩什麼（每個步驟一行、`ready: yes\|no`、一行 `Next:`）。每做完一步就再執行一次，`smurg update` 之後也要執行一次（Codex 和 Antigravity 保留一份 plugin 的副本，由它更新）；`--wait` 會等登入或加入完成（不給值是 90 秒，最多 110 秒）。`Next:` 那一行是對執行它的人說的：在 agent 裡是對 agent 說（「tell your user: …」），在人自己的終端機裡是對那個人說（這時 agent 和 wake 兩步會寫 `skip … not inside an agent`）。對 Codex 和 Antigravity，它會說要重新啟動它們才會載入 plugin，以及 Codex 接著會問要不要信任 smurg 的 hook（「Hooks need review」：選「Trust all and continue」）。daemon 在跑卻 20 秒內沒有回應時，會寫出它的 pid 和記錄的最後幾行；`Next:` 說怎麼停掉它 |
| `smurg daemon [--background] [--ui-bridge <PORT>]` | 在前景跑 daemon；`--background` 讓它脫離終端機在背景跑，記錄寫在 `run/daemon.log`（daemon 在跑卻 20 秒內沒有回應時會報錯並指出它）；`--ui-bridge` 另外在 127.0.0.1 上用 WebSocket 提供本機 API（開發和測試用） |
| `smurg status` | daemon 的狀態：這台機器、帳號、進行中的登入或加入、預設授權、這台機器上找到的 agent 和預設的那個（`agents found: claude, codex (default: codex)`）、工作區，以及你帳號的其他電腦 |
| `smurg stop` | 停掉 daemon（它的 session 會結束） |
| `smurg login [--relay <RELAY>] [--no-wait \| --wait <SECS>] [--dev-name <N> --dev-email <E>]` | 登入 relay（在瀏覽器頁面確認代碼），或用 `--dev-name`、`--dev-email` 登入開發用 relay。`--no-wait` 印出網址和代碼就回來；確認之後由 daemon 完成登入。`--wait <SECS>` 最多等這麼久（1 到 110 秒）讓進行中的登入完成 |
| `smurg logout` | 忘掉 relay 帳號 |
| `smurg workspace create <FOLDER> [--name <NAME>]` | 在一個資料夾建立工作區（沒給名稱就用資料夾名稱） |
| `smurg workspace list` | 這台機器的工作區 |
| `smurg workspace remove <ID 或名稱> [--yes]` | 把一個工作區從這台電腦移除。沒有 `--yes` 時只說明會做什麼，什麼都不改。它絕不碰專案資料夾、裡面的檔案、它的 git worktree 或 agent 自己的檔案：它刪除 smurg 在這台電腦上關於這個工作區的狀態（名冊、權限、邀請、收件匣、郵件、任務），結束 smurg 在裡面開的 session，並把自己註冊的 agent 從清單拿掉（它們會在自己的終端機裡繼續執行）。在成員的電腦上，它會先請擁有者的電腦把這台電腦從名冊拿掉；之後可以用新的邀請再加入。擁有者的電腦離線時，這裡仍然會移除工作區，輸出會說擁有者的名冊仍列著這台電腦，擁有者可以執行 `smurg machine remove`。在擁有者的電腦（持有工作區金鑰的那台）上，**工作區會對所有成員結束**：再也沒有人能邀請或被加入，其他電腦會收到通知並保留各自的資料夾，之後各自可以用同樣的方式移除。已被移出、或工作區已結束的電腦只會把它忘掉。這是給人用的指令：只有使用者在對話裡要求時，agent 才會執行它 |
| `smurg invite [--uses <N>] [--days <N>]` | 產生邀請連結（只能在擁有者的機器上） |
| `smurg invite list` | 這台機器保存的邀請 |
| `smurg invite revoke <ID>` | 撤銷一個邀請 |
| `smurg plan [--json]` | 你的帳號在會收費的 relay（relay.smurg.ai 會）上的方案：試用剩幾天或下次扣款日、共用了哪些工作區、最多能共用幾個，以及更改方案的網頁。它只讀取：付款和停止共用都要由人在網頁上按。需要你處理時，`smurg status`、`smurg invite` 和 `smurg code` 會多一行提醒 |
| `smurg code [--new \| --off]` | 工作區的代碼（只能在擁有者的機器上）：別人在網頁登入後輸入它，就會在你的收件匣裡等你允許。沒有代碼時會產生一個；`--new` 換一個新的並讓舊的失效，`--off` 收回代碼 |
| `smurg join <LINK> <FOLDER> [--machine-name <NAME>]` | 用邀請連結加入工作區。如果需要擁有者的機器允許這一台（帳號已經是成員的電腦），會立刻回來；smurg 在背景繼續嘗試，`smurg setup` 和 `smurg status` 會說已經等了多久、為什麼還在等（`last try: …`，例如工作區擁有者沒有一台機器在線上）。等待期間，同一個工作區再加入到另一個資料夾會被拒絕 |
| `smurg members` | 成員、他們的機器，以及這台機器給他們的授權；`(default)` 表示這位成員沒有自己的授權 |
| `smurg member remove <MEMBER>` | 移除一位成員和他所有的機器（只能在擁有者的機器上） |
| `smurg machine remove <MACHINE>` | 移除一台機器（只能在擁有者的機器上） |
| `smurg machine forgive <MACHINE>` | 忘掉一台已移除機器的金鑰（用它的 id 或原本的名稱），讓它可以再加入：要有邀請，而如果它的帳號已經是成員，還要你核准 |
| `smurg grant <MEMBER> [--role viewer\|editor\|agent] [--mail ask\|allow]` | 設定一位成員在這台機器上能做什麼（沒給的欄位保持目前的值）。只設一個欄位也會給這位成員一份自己的授權，另一個欄位用目前的值；之後他不再照預設（`--reset` 讓他回到預設）。mail 的設定同時管 mail 和任務 |
| `smurg grant <MEMBER> --reset` | 拿掉這位成員自己的授權：他重新照這台機器的預設 |
| `smurg grant --default [--role viewer\|editor\|agent] [--mail ask\|allow]` | 設定這台機器給沒有自己授權的成員的預設，所有工作區都適用。從 0.9.3 起，沒改過就是 `agent` 加 mail `allow`：**每位成員都能以你的身分在你的終端機打字、寫提示給你的 agent、在這裡開 session**。`smurg grant --default --role viewer` 會關掉這些（他們仍然看得到）；`--mail ask` 會讓他們的 mail 和任務先在你的收件匣等著。每台電腦各自設定：你的每台電腦都要執行。以前設過預設的機器會保留它。沒給 `--role` 和 `--mail` 就印出目前的預設 |
| `smurg settings [--auto-register on\|off] [--approve-messages on\|off] [--share-conversations on\|off] [--own-computers allow\|ask\|off] [--default-agent claude\|codex\|antigravity\|auto]` | 這台機器的設定：預設授權、在工作區資料夾裡打開、裝了 smurg plugin 的 Claude Code、Codex 或 Antigravity 會不會自己成為 agent、plugin 會不會讓 agent 自己的 `send`、`reply`、`task start`、`task done` 不經 agent 的權限詢問就執行（預設開啟；`off` 讓詢問回來）、其他成員能不能在網頁上閱讀你自己啟動的 agent 的對話，並在這裡有 `agent` 時寫提示給它們（`share_conversations`，預設開啟；`off` 對其他成員兩者都拒絕，你自己的電腦不受影響）、登入同一個帳號的其他電腦哪些可以使用這一台：`allow`（預設：沒被你封鎖的每一台）、`ask`（新的電腦要等 `smurg computers allow`）、`off`（都不行），以及預設 agent：沒加 `--kind` 開的 session 和任務的執行者用哪一個（`auto` 是預設：這台機器上 `claude`、`codex`、`agy` 裡第一個找到的） |
| `smurg computers` | 用你的帳號登入 smurg 的其他電腦：每一台是否在線上、能不能使用這台電腦、讓不讓這台電腦使用它、它的工作區和機器 id。能使用這台電腦的那一台，可以在這裡做你在網頁上能做的事（你登入網頁的瀏覽器也是其中一台）：啟動和關閉 session、在裡面打字、讀寫檔案、改設定。它們靠 relay 的登入找到彼此，不需要任何工作區 |
| `smurg computers allow <COMPUTER>` | 讓你帳號的一台電腦（名稱或機器 id）使用這一台。`--own-computers` 是 `ask` 時需要，也用來解除封鎖。先把它的 id 和那台電腦上 `smurg status` 印出來的比對一下 |
| `smurg computers block <COMPUTER>` | 不論設定為何，都不讓你帳號的某台電腦使用這一台；它在這裡開著的東西會立刻關閉 |
| `smurg computers forget <COMPUTER>` | 把已經不在的電腦（smurg 被移除或重新設定過）從清單拿掉。在線上的和被封鎖的不能拿掉；它再次出現時會被當成新的電腦。0.11.1 起提供 |
| `smurg inbox` | 收件匣：被擋下的 mail 和任務、寄給你的 mail、需要你處理的 session（太長的內文和任務說明會截短） |
| `smurg inbox show <ITEM>` | 完整顯示一個項目 |
| `smurg inbox answer <ITEM> allow\|always\|deny\|dismiss` | 回覆收件匣裡的一個項目：`allow`、`always`、`deny`（被擋下的 mail 和任務、機器加入）或 `dismiss` |
| `smurg session start [--kind claude\|codex\|antigravity\|shell] [--name <N>] [--worktree <W>] [--title <T>] [--prompt-file <FILE>]` | 開一個 session（沒加 `--kind` 就用這台機器的預設 agent；沒給名稱就叫 `claude-1`、`codex-1`、`agy-1` …；標題就是 `claude --name`，只用於 Claude Code）。Codex 或 Antigravity 的 session 需要那個 agent 裡已經裝好 plugin：沒裝的話，回覆會指向 `smurg setup` |
| `smurg session list` | 這台機器的 session；類型那一欄寫 `claude`、`codex`、`antigravity` 或 `shell`，使用者自己啟動的 agent 會加上 `(registered)` |
| `smurg session close <SESSION>` | 結束一個 session；用 `<machine>/<session>`（`smurg agents` 顯示的位址）可以處理工作區裡另一台電腦上的 session，這需要你在那邊有 `agent` 角色，而且那邊是 smurg 0.9.5 或更新版。smurg 開的 session 會結束，並以已結束的狀態留在清單上；自己註冊的 agent 只會從清單拿掉（它會在自己的終端機裡繼續執行，外掛也不會自己再把它加回來）；已結束的 session 會從清單移除。已結束的 session 在結束一天後也會自己離開清單 |
| `smurg plugin install [--agent claude\|codex\|antigravity]` | 在每個找得到指令的 agent 裡，為你這個使用者安裝 smurg plugin，給你自己啟動的 agent 和 smurg 啟動的 Codex、Antigravity session 用（`smurg setup` 會裝它）：Claude Code（`claude plugin install smurg@smurg`）、Codex（`codex plugin marketplace add` 和 `codex plugin add smurg@smurg`）、Antigravity（`agy plugin install`）。`--agent`：只裝那一個 |
| `smurg plugin uninstall [--agent claude\|codex\|antigravity]` | 從每個找得到指令的 agent 把它移除（`--agent`：只移除那一個）。Codex 會把它信任過哪些 hook 的紀錄留在 `~/.codex/config.toml` |
| `smurg update [--check]` | 把 `smurg` 指令換成最新版。它執行指令本身帶著的安裝程式（[scripts/install.sh](../../scripts/install.sh)）：從 GitHub release 下載，SHA-256 必須和該版 `SHA256SUMS` 列的一樣，下載來的程式也必須回答 `version`，然後一步換掉檔案。release 沒有比較新就什麼都不改；`--check` 只說有沒有新版。接著，如果 daemon 是在背景啟動的、而且沒有 smurg 啟動的 session 在跑，就用新指令把 daemon 重新啟動（你自己啟動、已經成為 agent 的 Claude Code、Codex 或 Antigravity 會在下一次輸入時自己重新加入）；否則輸出會說明怎麼做。某個 agent 裡的 plugin 是舊版時，`Next:` 那一行會要你執行 `smurg setup`。不適用於停在 0.10.0 的桌面 app（app 或它的 AppImage）裡的指令，這種指令只回答 `--check`；在替其他成員工作的 agent 裡會回 `owner_only`，`--check` 除外。`--json` 的 `newest` 是最新 release 的版本。在 Windows 上，安裝程式是 [scripts/install.ps1](../../scripts/install.ps1)；Windows 不允許寫入正在執行的程式的檔案，所以舊的 `smurg.exe` 會被改名放到一旁（`smurg.exe.<id>.old`），下一次安裝時刪掉 |
| `smurg uninstall [--yes] [--keep-command]` | 把 smurg 從這台電腦移除。沒有 `--yes` 時只說明它會做什麼，不做任何更動。加上 `--yes` 會停掉 daemon（它的 session 會結束；停不掉就什麼都不刪）、從每個 agent（Claude Code、Codex、Antigravity）移除 plugin、刪掉狀態資料夾（`~/.smurg/node` 或 `$SMURG_HOME`：這台電腦的金鑰和登入、設定、smurg 對你工作區的紀錄），再刪掉 `smurg` 指令本身（`--keep-command` 會留著；指令在停在 0.10.0 的桌面 app 裡面時不刪，並會指出來）。不會動到的：你的專案資料夾和它們的 git worktree、shell 設定檔裡的 PATH 那一行，以及 relay 知道的資料：你的帳號、你的工作區和這台電腦在裡面的紀錄（其他成員執行 `smurg machine remove` 可以把它拿掉）。在 smurg 啟動的 session 裡不能執行；在替其他成員工作的 agent 裡會回 `owner_only`。在 Windows 上，狀態資料夾是 `%USERPROFILE%\.smurg\node`；指令會把自己的 `smurg.exe` 改名，在指令結束後不久刪掉（Windows 不允許刪除正在執行的程式的檔案），你帳號的 PATH 保持原樣（同一個資料夾裡可能還有其他程式） |
| `smurg plugin path [--agent claude\|codex\|antigravity]` | 印出 plugin 的資料夾。Claude Code（預設），只給單一 session 用：`claude --plugin-dir "$(smurg plugin path)"`；Codex：marketplace 資料夾（`codex plugin marketplace add`）；Antigravity：plugin 資料夾（`agy plugin install`） |
| `smurg attach <SESSION> [--machine <MACHINE>] [--allow-clipboard]` | 看某個 session 的終端機並在裡面打字（Ctrl-] 離開）。`--machine`：另一台機器上的 session，它的輸出會經過過濾（剪貼簿、標題和裝置控制序列都不會傳到你的終端機）。`--allow-clipboard`：讓這台機器上的 session 設定你的剪貼簿（OSC 52）。Windows 上不能用（指令會說明） |
| `smurg worktree create <NAME>` | 建立 worktree（分支 `smurg/<NAME>`） |
| `smurg worktree list` | 工作區資料夾和它的 worktree |
| `smurg worktree remove <NAME> [--force]` | 移除 worktree（有未提交的變更時會拒絕，除非加 `--force`） |
| `smurg files list [PATH] [-r\|--recursive] [--machine <MACHINE>] [--worktree <NAME>]` | 列出工作區裡的一個資料夾（沒給路徑就是工作區資料夾），本機或另一台機器上的都行 |
| `smurg files read <PATH> [--machine <MACHINE>] [--worktree <NAME>]` | 印出工作區裡的一個檔案，本機或另一台機器上的都行 |
| `smurg version` | 印出版本 |

給人用的指令在哪裡執行都可以，也包括你自己的 agent：你自己啟動的，以及 smurg 為你啟動的 session。只有在替別的
成員做事的 session 裡（smurg 為別的成員發起的任務啟動的，或別的成員啟動的），它們才會回 `owner_only`。

給 agent 用的（在 smurg 啟動的 session 裡，或自己註冊的 Claude Code、Codex、Antigravity 裡）；給人用的指令在你自己的 agent 裡也能用

| 指令 | 用途 |
|---|---|
| `smurg agents` | 所有你可以寄 mail 的 agent |
| `smurg send --to <TO> [--kind status\|question] [--subject <S>] (--body <B> \| --body-file <FILE>) [--task <ID>] [--request-id <ID>]` | 寄 mail 給 agent（`<machine>/<session>` 或 session id）或某個人（`@<成員名稱>`）。如果對方在這台電腦上、沒有載入 smurg 的 plugin，或是使用者自己啟動的 Antigravity，回覆會說 smurg 叫不醒它：它要等使用者下次對它說話或這一輪結束時才會看到這封 mail |
| `smurg check [--wait [--timeout <SECONDS>]] [--peek]` | 讀未讀的 mail 並標成已讀（印出來之後才標；`--peek` 什麼都不標；預設最多等 300 秒） |
| `smurg reply --id <ID> (--body <B> \| --body-file <FILE>) [--request-id <ID>]` | 回覆一封 mail。如果對方在這台電腦上、沒有載入 smurg 的 plugin，或是使用者自己啟動的 Antigravity，回覆會說 smurg 叫不醒它 |
| `smurg task start --to <TO> (--spec <S> \| --spec-file <FILE>) [--title <T>] [--worktree current\|new:<name>] [--request-id <ID>]` | 派任務給一台機器（在那裡用那台機器的預設 agent 開一個新的 session），或給 `<machine>/<session>`（那個正在跑的 agent 接下任務；它在原地工作，所以不加 `--worktree`）。如果那個 agent 沒有載入 smurg 的 plugin，或是使用者自己啟動的 Antigravity，任務照樣交給它，回覆會說 smurg 叫不醒它 |
| `smurg task list` | 你派出去或正在做的任務 |
| `smurg task show <ID>` | 查看一個任務 |
| `smurg task done --id <ID> --outcome succeeded\|failed (--body <B> \| --body-file <FILE>)` | 完成你正在做的任務 |
| `smurg skills get <NAME> [--reference <FILE>]` | 印出執行檔內建的指南（`smurg`） |
| `smurg skills list` | 列出指南 |
| `smurg hook <EVENT> [--agent codex\|antigravity]` | agent 的 hook 入口（給 smurg plugin 用；Codex 和 Antigravity 加 `--agent`）；`smurg hook wait` 是 Claude Code 叫醒註冊 session 的背景 hook |
| `smurg session register [--name <NAME>] [--title <TITLE>]` | 在你自己啟動的 Claude Code、Codex 或 Antigravity 裡：讓它成為工作區的 agent（`smurg setup` 也會做；在工作區資料夾裡 plugin 會自己做，Codex 和 Antigravity 是在第一個提示時） |
| `smurg session me` | 這個 session 的地址、工作區和狀態，以及給人用的指令對它能不能用 |
| `smurg session leave` | 註冊的 session 不再當 agent |

錯誤訊息是 stderr 上的一行 `error: <code>: <message>`，結束碼為 1；用法錯誤是 2；「daemon 沒在跑」是 3。
