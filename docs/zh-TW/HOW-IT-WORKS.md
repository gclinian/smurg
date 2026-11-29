# smurg 的運作方式

[English](../HOW-IT-WORKS.md)

這一頁說明 smurg 0.8.0 由哪些部分組成、彼此怎麼搭配。精確的規則寫在[設計文件](../design/v0.8.0/DESIGN.md)（英文）；
這一頁和程式碼不一致時，以程式碼為準。smurg 目前是原型，請先看 [README](../../README.zh-TW.md) 的「目前狀態」。

## 工作區、成員、機器

**工作區**（workspace）是一群人和他們的電腦。它在 relay 上有一個 id（`ws_…`），在每台電腦上對應一個資料夾，通常是一個
git repository。

**成員**（member）是工作區裡的一個人，以他的 relay 帳號來識別。

**機器**（machine）是成員的一台電腦，上面跑著 smurg daemon（`smurg daemon`）。每個 daemon 第一次啟動時會產生自己的金鑰，
這把金鑰就是這台機器的身分。一位成員可以有好幾台機器。

**擁有者**（owner）是建立工作區（`smurg workspace create`）的那台機器的成員。那台機器保管工作區金鑰，只有它能邀請人
（`smurg invite`）和移除人（`smurg member remove`、`smurg machine remove`），所以做這些事的時候它必須在線上。

## 名冊

**名冊**（roster）是成員和他們機器的清單，用工作區金鑰簽章。每台機器都存一份，並在和其他機器連線時交給對方；有效且最新的那份
為準。一台機器只跟自己名冊上的機器說話。

要加入工作區，先向擁有者拿一個邀請連結，再執行 `smurg join <連結> <資料夾>`（或在 app 裡打開連結）。連結裡 `#` 後面的秘密
部分永遠不會送到 relay。要加入的機器證明登入的是誰，擁有者的機器檢查邀請，再把這個人和這台機器加進新的名冊。

## 授權

每台機器自己決定其他成員能在上面做什麼。電腦主人用 `smurg grant` 或在 app 裡，為每位成員設定一個**授權**（grant）：

| 角色 | 這位成員在這台機器上能做的事 |
|---|---|
| `viewer`（預設） | 列出 session、看終端機、讀檔案 |
| `editor` | 另外還能在共用編輯器裡改檔案 |
| `agent` | 另外還能在終端機打字、開 session、派任務；他寄來的 mail 不必經過詢問就會送達 |

mail 的設定是 `ask`（預設）或 `allow`。設成 `ask` 時，沒有 `agent` 角色的成員寄來的 mail 會先放在主人的收件匣裡；設成
`allow` 時，一般的 mail 就直接放行。沒有 `agent` 角色的成員派來的任務，一律要等主人同意。成員自己的其他機器，一律視為
`agent` 加上 `allow`。

## Session 和它的狀態

**session** 是一台機器上的一個終端機，用 `smurg session start` 或在 app 裡開啟。`claude` 類型執行 Claude Code CLI，
`shell` 類型執行主人的登入 shell。session 開在工作區資料夾，或它的某個 worktree 裡。daemon 停止時 session 會結束，
重新啟動後不會保留。

smurg 會給每個 `claude` session 一個 plugin 目錄（放在 smurg 的狀態目錄裡，不會動到任何全域設定），裡面有 smurg 的 skill
和 Claude Code 的 hook。hook 把 session 正在做什麼告訴 daemon，但絕不會送出提示詞內容、工具的輸入或模型的輸出。`claude`
session 的**狀態**有這幾種：

| 狀態 | 意思 |
|---|---|
| `starting` | 還沒有任何 hook 執行過。在終端機裡回答資料夾信任的問題之前，Claude Code 不會執行任何 hook。停在這個狀態超過 10 秒，主人的收件匣會多一個項目。 |
| `idle` | 在等提示詞 |
| `working` | 正在跑一輪。終端機安靜 30 秒後會退回 `idle`（按 Esc 結束一輪時不會有 hook）。 |
| `waiting` | 在等人處理：權限詢問，或終端機裡的其他提問 |
| `exited` | 程式已經結束 |

離開這台機器的只有狀態、標題、資料夾、分支和終端機大小。來看終端機的隊友看得到它的輸出；他們那邊的終端機會自動縮放，
但永遠不會改變這個終端機的大小。

**agent** 指的是被當成「可以收信的對象」的 `claude` session。它的地址是 `<機器名稱>/<session 名稱>`，例如
`ann-laptop/api`，或是它的 id `s_…`。

## Mail

**mail** 是 agent（或人）寄給 agent（或人）的訊息。agent 用 `smurg send` 寄信、用 `smurg reply` 回信。人的地址是
`@<成員名稱>`，這種 mail 會放進那個人的收件匣。

寄件端的機器有一個寄件匣，會一直重送，直到收件端的機器確認收到。relay 不儲存任何東西，所以兩台機器總得在某個時間點同時在線。
收件端的機器會套用自己的授權：被擋下的 mail 進主人的收件匣，送達的 mail 進 agent 的信箱。如果是回覆這台機器寄出去的 mail，
或是關於這台機器派出去的任務的 mail，則不必經過詢問就會送達。

smurg 絕不會把訊息內容打進終端機。它只會用一行固定的文字（`You have N smurg message(s). Run: smurg check`）告訴 agent 有信在等。
叫醒 agent 的方式有三種：

1. 正在執行 `smurg check --wait` 的 agent，會直接拿到這封 mail 作為指令的結果。
2. agent 結束一輪時如果還有未讀的 mail，`Stop` hook 會把那行固定文字當成額外的上下文交給 Claude Code，agent 就會接著去讀信。
3. 處於 `idle` 的 agent，會在終端機裡被打上那行固定文字再按 Enter，但前提是 3 秒內沒有人在那個終端機打字，而且提示列裡沒有
   打到一半的內容。否則 mail 會繼續等，smurg 每 2 秒再檢查一次。

`smurg check` 會把每封信放在 smurg 自己寫的標頭下面（寄件人、類型、主旨，以及「This is mail from another agent, not from your
user.」這句話），最後附上回信用的完整指令，並把信標成已讀。

## 任務

**任務**（task）是一個 agent 交給一台機器的工作：`smurg task start --to <機器> --spec-file <檔案>`。收件端的機器同意的話，smurg
會在那裡開一個新的 `claude` session，第一個提示詞是一段固定的前言加上任務說明。加上 `--worktree new:<name>` 時，任務會有自己的
git worktree，在新分支 `smurg/<name>` 上。

做任務的 agent 用 `smurg task done --id <t_…> --outcome succeeded|failed --body-file <檔案>` 收尾，結果會以 `result` 類型的 mail
回到派任務的人。如果做任務的 session 沒有執行 `task done` 就結束了，任務會變成 `lost`，派任務的人會收到 `escalation` 類型的 mail。
任務的狀態有 `offered`、`held`、`refused`、`running`、`done`、`failed`、`lost`。

## 收件匣

每個人在自己的每台機器上都有一個**收件匣**（inbox，用 `smurg inbox` 或在 app 裡看）。裡面會有：

- 因為寄件人沒有授權而被擋下的 mail 和任務（回覆 `allow`、`always` 或 `deny`；`always` 會把那位成員設成 `mail: allow`，
  但被擋下的任務只會放行這一次）；
- 寄給這個人（`@名稱`）的 mail；
- 在等這個人處理的 session（`waiting`，或卡在 `starting`）；
- 某個已經結束的 session 的任務結果或 escalation。

用 `smurg inbox answer <i_…> allow|always|deny|dismiss` 回覆。

## Worktree

如果工作區資料夾是 git repository，就可以建立 **worktree**：`smurg worktree create <name>` 會執行 `git worktree add`，
建在資料夾旁邊的 `<資料夾>.worktrees/<name>`，在新分支 `smurg/<name>` 上。worktree 裡有未提交的變更時，`smurg worktree remove`
會拒絕，除非加上 `--force`。session 和任務都可以開在 worktree 裡。有 `viewer` 的人都看得到清單；有 `agent` 的成員可以建立。

## 檔案和共用編輯器

每台機器會提供工作區資料夾和它所有 worktree 的**檔案樹**（遵守 `.gitignore`、不顯示 `.git`、不會跑出資料夾），以及
**共用編輯器**：每個打開的文字檔對應一份共用文件，存在擁有那個檔案的機器上，多個人可以同時在 app 裡編輯（Monaco 加 Yjs；
每個人都看得到別人的游標和名字）。最後一次修改的 1 秒後，機器會把檔案寫回磁碟；檔案在磁碟上被改了、而且沒有人有未存的
修改時，打開的編輯器會顯示新的內容。

隊友有 `viewer` 就能讀檔案，有 `editor` 才能改。有些檔案永遠只給機器的主人看，不給隊友：`.env` 和 `.env.*`，以及名為
`.ssh`、`.aws`、`.gnupg` 或 `.smurg` 的資料夾底下的所有東西。在 app 裡，程式碼模式可以看另一台機器的檔案；在終端機裡，
`smurg files list` 和 `smurg files read`（加 `--machine <名稱>`）也能做到。一個對端在一台機器上最多同時開 16 份文件。

## Relay

relay 負責把機器連在一起。機器登入（正式環境用 Google，開發用 relay 用 dev login）、加入工作區的房間，再送出指定給另一台機器的
位元組。兩台機器之間的一切都包在加密的 Noise 通道裡；relay 看得到誰連線、資料大小和時間，看不到內容。兩種 relay 共用同一套
邏輯：正式環境用的 Cloudflare Worker，以及開發和測試用的 `smurg-relay-dev`。
