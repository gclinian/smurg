# `smurg` 的指令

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
