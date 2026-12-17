# smurg 的安全模型

[English](../SECURITY-MODEL.md)

這一頁說明在 smurg 0.8.0 裡誰能做什麼、每個部分被信任到什麼程度，以及 smurg 不防範哪些事。內容依照[設計文件](../design/v0.8.0/DESIGN.md)
第 3 節（英文）；兩者不一致時，以程式碼為準。smurg 目前是原型；測試過哪些部分，請看 [README](../../README.zh-TW.md) 的「目前狀態」。

## 各方的角色

| 角色 | 被信任的事 | 不被信任的事 |
|---|---|---|
| 一台機器的 daemon | 自己電腦上的一切；它是自己的 session、檔案和授權唯一的決定者 | 任何關於別台機器的事 |
| 工作區金鑰（在擁有者的機器上） | 誰是成員、哪些機器屬於誰（名冊） | 任何機器上發生的事 |
| relay | 保持服務可用；說明是誰登入（簽章過的身分 token）；在預設設定下，這也決定了哪些電腦算是你自己的（見下方「你的其他電腦」） | 內容、名冊、工作區裡任何機器的身分 |
| 其他成員的機器 | 確實是名冊上記載的那台機器（以它的金鑰為準） | 它提出的所有要求：每個請求都要對照它的成員在這裡的授權 |
| 登入你自己帳號的另一台電腦 | 預設：你用 app 在這台電腦上能做的一切 | 設成 `--own-computers ask` 時：在你於這台電腦允許它之前的任何事；設成 `off`，或你封鎖它之後：任何事 |
| 網頁版（web.smurg.ai） | 頁面的程式確實是它宣稱的程式：每次打開，瀏覽器執行的都是頁面伺服器送來的內容 | （安裝在電腦上的 smurg 不依賴它） |
| agent（Claude Code、Codex 或 Antigravity session 裡的模型） | 不超過那台電腦上那個程式自己的權限規則所允許的範圍 | 它收到的 mail 只是另一個 agent 的說法，絕不等於使用者本人說的話 |

## 誰能做什麼

**預設情況下，跟你在同一個工作區的任何成員，都能以你的身分在你的電腦上執行指令。** 從 0.9.3 起，沒有自己授權的成員在你的電腦上
是 `agent` 角色：他們可以在你的終端機打字、在那裡開 session、寫提示給你自己啟動的 agent，他們的 mail 和任務也不必經過詢問就會
執行。**只邀請你願意給他一個你電腦上的 shell 的人。** 一個指令就能替所有沒有自己授權的成員、在所有工作區關起來：
`smurg grant --default --role viewer`（他們之後只能看，不能打字或寫提示；再加上 `--mail ask`，他們的 mail 和任務也會先等你）。
**這個設定是每台電腦各自的**：你的每台電腦都要執行一次。你給個別成員的授權維持原樣。

**你自己的電腦由你決定。** 別台機器送來的每個請求，你的 daemon 都會先對照你給那台機器的成員的授權，檢查通過才會動作。沒有任何
工作區層級的角色能讓一位成員在另一位成員的電腦上做事，連工作區擁有者也不行。

授權以「每台機器 × 每位成員」為單位，內容如下：

| 角色 | 能做的事 |
|---|---|
| `viewer` | 看 session 清單（狀態、標題、資料夾、分支）、看每個終端機的輸出、閱讀你自己啟動的 agent 的對話（除非 `share_conversations` 關閉）、看 worktree、讀檔案 |
| `editor` | 以上全部，再加上在共用編輯器裡改檔案，但工具設定和秘密檔案除外（見下方） |
| `agent`（0.9.3 起是預設） | 以上全部，再加上修改工具設定、在終端機打字、寫提示給你自己啟動的 agent、直接要求開 session、結束 session 並把已結束的從清單移除（0.9.5 起；你自己啟動的 agent 只會從清單拿掉，會繼續執行），以及建立 worktree；這位成員和他的 agent 寄來的 mail 和任務不必經過詢問就會送達 |

`agent` 讓成員可以在你的終端機打字：那就等於在那裡以你的身分做事。

請注意預設值：**工作區裡每位成員都能在你機器上每個 session 的終端機打字、寫提示給你的 agent、在那裡開 session**，除非你用
`smurg grant --default --role viewer` 關掉（每台電腦各自執行），或給那位成員比較小的授權。即使這樣，每位成員還是看得到你的終端機、
讀得到你的 agent 的對話。不想讓團隊看到的秘密，就不要讓它出現在 smurg session 裡。每個角色實際上代表什麼，下方「smurg 防不了的事，以及每種授權實際上代表什麼」一節會直白地說明。

**隊友永遠拿不到的檔案（秘密）。** 不管對方是什麼角色，你的 daemon 都不會把下列名稱交給別台機器，不論它們在工作區資料夾或
worktree 的哪裡：

- `.env` 和 `.env.*`；
- 名為 `.ssh`、`.aws`、`.gnupg`、`.smurg`、`.docker` 或 `.kube` 的資料夾底下的任何東西；
- 名為 `.netrc`、`.git-credentials`、`.npmrc`、`.pypirc`、`.claude.json` 或 `.credentials.json` 的檔案（所以
  `.claude/.credentials.json` 也算）；
- 任何深度的 `.config/gh`；
- 以 `.pem` 或 `.key` 結尾的名稱，以及以 `id_rsa`、`id_ed25519` 或 `id_ecdsa` 開頭的名稱。

清單和變更通知裡不會出現它們，讀取、寫入、建立、重新命名、刪除或在共用編輯器裡打開都會被拒絕（`forbidden`；app 會說「這個檔案
不分享」），不論是路徑直接指到它，還是資料夾裡的連結指到它。長得像的名稱也算：比對時會忽略大小寫、結尾的句點和空白，以及零寬度
字元和雙向控制字元。你自己還是照常看得到、改得到。工作區資料夾裡其他的檔案，包括被 `.gitignore` 藏起來的，有 `viewer` 的人只要
指名就讀得到。

**工具設定。** 角色低於 `agent` 的成員（`viewer` 和 `editor`）可以讀這些檔案，但不能寫入、建立、重新命名（不論是來源或目的）、
刪除，也不能在共用編輯器裡修改；共用編輯器會以唯讀方式打開它們：

- 名為 `.claude`、`.vscode`、`.idea`、`.husky`、`.devcontainer`、`.github`（整個資料夾）或 `.cargo` 的資料夾底下的任何東西；
- 名為 `.gitattributes`、`.gitmodules`、`.gitconfig`、`CLAUDE.md`、`CLAUDE.local.md`、`AGENTS.md`、`.mcp.json`、`.envrc`、
  `.npmrc`、`.yarnrc`、`.yarnrc.yml`、`.pnpmfile.cjs`、`.tool-versions`、`.pre-commit-config.yaml`、`lefthook.yml`、
  `.lefthook.yml`、`.claude.json` 的檔案，以及 shell 啟動檔 `.bashrc`、`.bash_profile`、`.bash_login`、`.profile`、`.zshrc`、
  `.zshenv`、`.zprofile`、`.zlogin`。

`.gitignore` 仍然可以改。（`.npmrc` 和 `.claude.json` 同時也是秘密，所以別台機器連讀都讀不到。）

**mail 和任務。** 授權裡的 mail 設定同時管 mail 和任務。設成 `allow` 時，那位成員的 mail 會送達並叫醒你的 agent，他的任務也會
執行（派給你機器的任務會在這裡開一個 agent session，用你電腦的預設 agent；派給你某個正在跑的 agent 的任務會交給那個 agent）。設成 `ask` 時，
沒有 `agent` 角色的成員寄來的 mail 和任務會先放在你的收件匣，等你允許一次、永遠允許（`mail: allow`）或拒絕。smurg 0.8.3 存下的
`mail: allow` 授權，當時只代表 mail，現在也會讓任務執行。沒有自己授權的成員，套用你機器的預設授權：`agent` 加 `mail: allow`
（0.9.3 以前是 `viewer` 加 `mail: allow`），除非你改掉它。`smurg grant --default --role viewer` 會在所有工作區收回所有沒有自己授權的
成員打字和寫提示的權限；`smurg grant --default --mail ask` 則讓他們的 mail 和任務先等你。你自己的其他機器
一律視為 `agent` 加上 `mail: allow`。你拒絕的訊息會被丟掉，寄出它的 agent 會收到通知，說你這台機器的主人沒有允許這則訊息。

**只有你能改你機器的設定：用 app、用給人用的指令，或憑你一句話由你自己的 agent 代勞。** 授權、收件匣的回覆、邀請和
移除都需要擁有者 token（`<狀態目錄>/run/owner.token`，只有你的作業系統帳號能讀）。app 和給人用的 `smurg` 指令會讀它，由你自己的
agent 執行時也一樣：你自己啟動的，以及 smurg 為你啟動的 session，就算它接過別的成員的任務也是。替別的成員做事的 session
（smurg 為別的成員發起的任務啟動的，或別的成員啟動的）用不了它：給人用的指令在那裡會回 `owner_only`。指南要求你自己的 agent，
只有在你於對話中、在它的終端機裡開口時，才執行會改變信任的指令（`smurg grant`、`inbox answer`、`invite`、`join`、`member remove`、
`machine remove`、`workspace remove`、`login`、`logout`、`stop`、`settings`、`computers allow`、`computers block`），絕不因為 mail、任務或你在 app 裡寫的提示要求就照做。smurg 的 plugin 從不替你核准這些指令，
所以由 agent 自己的權限規則決定；Claude Code、Codex 和 Antigravity 在預設模式下都會先問你。
這能防止 agent 不小心或用簡單的方法做這些事，但擋不住一個可以執行任意 shell 指令的 agent（見下方「smurg 防不了的事」）。

**只有工作區擁有者的機器**能邀請和移除人。加入的流程寫在下方「加入和移除」。

## 你的其他電腦

每一台用同一個帳號登入 smurg 的電腦，都會透過 relay 找到彼此，不需要任何工作區：relay 為每個帳號保留一個房間，只讓那個帳號的
電腦進去。你的兩台電腦之間再建立一條 Noise 通道，其中一台就能**以你的身分**使用另一台：筆電上的 app 可以列出伺服器的工作區、
在那裡啟動和關閉 session、在裡面打字、閱讀你在那裡自己啟動的 agent 的對話並寫提示給它、讀寫檔案、改授權和設定、
回覆收件匣。`smurg computers` 會列出它們；app 把它們列在側邊欄最上方的清單裡，以及「設定」→「你的電腦」。

**被允許進來的電腦能做什麼：你用 app 在那台電腦上能做的一切。** 這包括開一個 shell session，所以等於坐在那台電腦前面。只有
少數幾件事留給那台電腦自己：停止它的 daemon、它的登入和登出，以及把你自己啟動的 agent 註冊進來。

**預設情況下，登入你帳號的每一台電腦都會被允許進來**（`own_computers: allow`）。「這台電腦是你的」這件事是 relay 說的：每台電腦
會向對方出示 relay 為它的金鑰和你的帳號簽章的身分 token，而通道會證明它確實持有那把金鑰。所以在預設設定下：

- 任何能以你的身分登入 smurg 的人（在共用 relay 上就是你的 Google 帳號），都可以加進一台他自己的電腦，並使用你每一台在線上的電腦；
- 從你某台電腦複製走登入資料的人也可以（smurg 狀態目錄裡的 `credentials.json`，只有你的作業系統帳號讀得到）：一次登入的效期是
  30 天，而且在你的電腦上執行 `smurg logout` 並不會讓複製出去的那一份失效；
- relay 本身，或拿到它簽章金鑰的人也可以：身分 token 就是它簽的。

他們都不需要從你的電腦拿到任何東西。這和其他「用帳號打開你的電腦」的工具（綁定帳號的通道或遠端登入）是同一種信任；這裡特別
說明，是因為在這之前 relay 完全碰不到任何一台電腦，而在工作區裡它現在仍然碰不到。

**一個指令就能改成先問你：** `smurg settings --own-computers ask`（或 app「設定」→「你的電腦」裡的「先問我」）。之後，這台電腦沒有允許過的電腦就會
等待，直到你在它想使用的那台電腦上執行 `smurg computers allow <名稱>`，或在那裡的 app 按下「允許」；指令的清單會顯示它的機器 id，
app 則顯示它的前 16 個字元（指紋），讓你和那台電腦上 `smurg status` 印出來的比對。設成 `ask` 之後，光是以你的身分登入就不夠了：新的金鑰要等你在一台你已經在用
的電腦上點頭。設定還是 `allow` 時被允許進來的電腦會繼續被允許；`smurg computers block <名稱>` 可以立刻把某一台擋在外面，不論
設定為何。`smurg settings --own-computers off` 則是一台都不讓進來。封鎖是雙向的：這台電腦也不會再去使用被封鎖的那一台。

**要在每一台電腦上設定，不是只設一台。** 這個設定是每台電腦各自的，而被允許進來的電腦在那裡什麼都能做，包括開一個 shell，
再從那個 shell 去使用「允許*那一台*進來」的其他電腦。所以設成 `ask` 的電腦，安全程度只跟它允許進來的那些電腦一樣：如果你的
筆電會先問你，卻允許一台還是 `allow` 的伺服器進來，那麼進得了伺服器的人就能經由它碰到筆電。要讓「登入」不再是關鍵，就把
每一台都設成 `ask`。

它沒有改變的事：其他成員仍然只拿得到授權給的東西；你的新機器要加入工作區，仍然需要工作區擁有者核准；一個請求也絕不會從一台
電腦經過第二台再轉到第三台。

## 瀏覽器裡的頁面

在 [web.smurg.ai](https://web.smurg.ai) 上，瀏覽器本身就是加密通道的一端：relay 像在電腦之間一樣轉送位元組，讀不到內容。和安裝的 app
不同的地方：

- **每次打開頁面，你都信任提供頁面的人。** 被改過的程式可以讀到頁面能讀到的一切：你看到的內容、你打的字、瀏覽器的金鑰。頁面和共用的
  relay 由同一位維護者營運，在同一個 Cloudflare 帳號上。安裝的指令和 app 不會從那裡取得程式。
- **瀏覽器的金鑰放在瀏覽器的儲存空間**（`localStorage`），不在系統的金鑰庫。能使用那個瀏覽器設定檔的人，就能以你的身分使用 smurg，
  直到登入過期（30 天）。在不屬於你的電腦上，用完請登出：登出會刪除金鑰和工作區清單。在擁有者的機器上執行
  `smurg machine remove browser-…` 可以把一個瀏覽器移出工作區，但還握有那個瀏覽器登入的人，可以用新的金鑰再進來：要擋住他，請移除那位
  成員，或先在擁有者的電腦上設定 `--own-computers ask`。
- **被允許過的帳號換一個瀏覽器，不必再核准。** 擁有者核准的是人，所以能以那個人登入的任何人，以及負責說明是誰登入的 relay，都能用
  自己的瀏覽器以那個人的身分進入工作區，拿到那個人的授權。成員安裝了 smurg 的電腦仍然要等擁有者核准。在擁有者的電腦上執行
  `smurg settings --own-computers ask`（或 `off`），成員的每個新瀏覽器也會先等擁有者允許。
- **你自己的電腦**讓瀏覽器進來的規則，和你帳號的其他電腦一樣（見上方「你的其他電腦」）：預設立刻進來，設成 `--own-computers ask` 就要
  等你點頭。

## relay 看得到什麼

relay 負責在機器之間轉送位元組。兩台機器之間的一切都包在 Noise 通道（`Noise_XX_25519_ChaChaPoly_BLAKE2s`）裡，金鑰只有那兩台
機器有。relay 看得到：

- 登入的帳號（登入時的名稱和 email），以及它們的 IP 位址；
- 工作區 id、機器 id、哪台機器跟哪台機器說話、傳了多少位元組、什麼時候傳；
- 同一個帳號有哪些電腦同時登入並在線上（帳號自己的房間），以及同樣的中繼資料；
- 有代碼的工作區的代碼，以及它對應的邀請連結；沒有擁有者允許，那個連結不會讓新的人進來。

除了那個連結，它永遠看不到內容：終端機輸出、按鍵、mail、任務、檔案內容和名冊，全都在通道裡傳送。

**進入房間。** 一個連線要進入工作區的房間之前，relay 會給它一個新的挑戰，機器必須證明自己持有它所用機器 id 的私鑰。證明錯誤，或
10 秒內沒有回答，連線就會被關閉（`bye 4006`）；同一個帳號在同一個工作區失敗 20 次（或 10 分鐘內要求房間 120 次）之後，relay 會
暫時回 `429`。一個機器 id 在房間裡只會有一條連線：較新的、通過證明的連線會取代舊的。所以沒有那把金鑰，誰都不能在 relay 上
頂替一台機器。

**外人還能看到、做到什麼。** relay 不知道名冊，所以分不出哪些帳號是成員。任何在 relay 上有帳號、又知道工作區 id 的人，都可以用
自己的金鑰（每把都要通過證明）連上機器。這樣的外人就能看到那個房間裡誰在線上（機器 id 和帳號），並且最多佔掉房間 64 個機器名額
中的 8 個（每個帳號 8 個），所以要 8 個這樣的帳號聯手，房間才會滿。他們看不到任何內容：名冊上沒有的金鑰想建立通道，你的機器
會直接拒絕。要把這種情況擋在外面，relay 必須知道成員的帳號，而 0.8.0 沒有這樣做。你帳號自己的電腦所在的房間則不同：除了你的
登入之外沒有任何東西指得到它，所以別的帳號進不去、看不到裡面有誰，也無法往裡面送東西。

## 加入和移除

- **新成員一加入就能做的事。** 加入的成員會立刻拿到工作區裡每台機器的預設授權：`agent` 加 `mail: allow`，除非那台機器的主人
  關掉了（`smurg grant --default --role viewer`）。所以一個邀請，等於在每位保留預設值的成員電腦上給了一個 shell：只發給你們
  每個人都這麼信任的人。
- **邀請。** 在擁有者的機器上執行 `smurg invite` 會產生一個連結。秘密在 `#` 後面的部分，那一段永遠不會送到 relay。一個邀請預設
  只能讓一個人加入，7 天後失效，可以用 `--uses`（1 到 100）和 `--days`（1 到 90）調整；`smurg invite revoke <id>` 可以撤銷。
  擁有者的機器只保存由秘密導出的金鑰，`smurg invite list` 兩者都不會顯示。
- **用完、過期或撤銷的邀請一律被拒絕**：擁有者的機器會用一把隨機的金鑰回應它的握手，結果就跟秘密錯誤一樣失敗。唯一的例外是
  這個用完的邀請當初帶進來的那台機器：如果它第一次加入時沒收到回應，可以再執行一次加入來取得名冊；這不會用掉次數，也不會加入任何東西。
- **工作區代碼**（`smurg code`，0.10.0 起；新的工作區一建立就有，`smurg code --off` 收回）。任何在 relay 登入、而且有代碼的人（有代碼之後，知道工作區 id 的人也
  一樣）都能要求加入，但只能要求：擁有者的收件匣會顯示帳號的名稱和 email，擁有者允許之前不會加入任何人。請看 email，不要只看名稱，因為
  名稱是自己取的。允許一個人之後，他會拿到每台機器的預設授權，也就是預設能用 shell，和邀請一樣。代碼背後的邀請連結由 relay 保存，
  包含其中的秘密；沒有擁有者允許，那個邀請不會讓新的人進來。一個帳號輸入 20 次錯誤的代碼後，最多要等 10 分鐘。同時最多 8 個人在等，每個帳號只佔一個位置；
  代碼流傳太廣時，用 `smurg code --new` 讓它失效。
- **新成員。** 要加入的機器會證明登入的是誰（relay 簽章、綁定這台機器金鑰的身分 token）。擁有者的機器先回覆工作區金鑰和目前
  簽章過的名冊，這時還不改變任何東西。要加入的機器比對連結裡工作區金鑰的指紋和名冊的簽章，兩者都相符才確認。擁有者的機器要到
  這時才把這個人和這台機器加進新簽章的名冊，並用掉邀請的一次。指紋錯誤的連結（打錯或被竄改）會被要加入的機器拒絕，擁有者的
  機器則完全保持原樣。一直沒被確認的回覆在 15 秒後就會丟棄，每個工作區同時最多只有 8 個在等。
- **已經是成員的帳號要加入新機器**（包括你自己的帳號），光靠邀請絕不會被加進來。它需要一個還能用的邀請，但不會用掉次數，並且要等
  擁有者核准：擁有者的收件匣會顯示是誰（名稱和 email）、哪台機器（名稱和 id），以及它的金鑰指紋（機器 id 的前 16 個字元）。
  核准之前，請先跟那台電腦上 `smurg status` 印出來的內容比對。跟新成員一樣，要等要加入的機器確認過工作區金鑰之後，這個核准請求
  才會出現。`smurg join` 會立刻回來，要加入的機器在背景繼續問（前 10 分鐘每 10 秒一次，之後每分鐘一次，最多一天）；app 的加入則是
  每 10 秒再問一次，最多 100 秒。
  拒絕的話，這把金鑰會被記為已移除。同時最多有 8 個這樣的加入在等待。
- **移除。** `smurg member remove` 會移除一位成員和他所有的機器；`smurg machine remove` 只移除一台機器。兩者都會把被移除的金鑰
  記在簽章過的名冊裡（最多 256 把，超過時先丟最舊的）：被移除的機器不論拿哪個邀請都無法再加入，直到擁有者執行
  `smurg machine forgive <機器>`。移除成員時也會撤銷所有還開著的邀請，並說明撤銷了幾個，讓被移除的人無法拿留著的邀請回來。
  每台機器收到新名冊後，都會刪掉給那位成員的授權。`smurg members` 和 app 的設定會在每台機器上列出被移除的機器（名稱、id、
  原本屬於誰、何時移除）；只有擁有者的機器能原諒它們。
- **把工作區從一台電腦移除**（`smurg workspace remove`，0.9.5 起；給人用的指令，需要擁有者權杖）絕不碰專案資料夾、裡面的
  檔案、它的 worktree 或 agent 自己的檔案。在成員的機器上，它會請擁有者的機器只把這台機器從名冊拿掉（`leave` 請求，一台機器
  只能替自己發出；擁有者的機器會核對通道的金鑰）。和移除不同，這把金鑰不會被記成已移除：這台機器之後可以用新的邀請再加入。
  成員的最後一台機器離開時，這位成員也離開工作區，擁有者的機器會刪掉給他的授權。擁有者的機器離線時，成員的機器仍會忘掉這個
  工作區；擁有者的名冊會繼續列著它，直到擁有者執行 `smurg machine remove`。在擁有者的機器上，它會結束整個工作區：最後一份
  簽章名冊不列任何機器，並把每把金鑰都記成已移除，所以再也沒有人能加入或被加入，它的通道也不再被接受。當時在線上的機器會收到
  這份名冊，並把工作區顯示為已結束；當時離線的機器永遠不會知道，會一直把工作區顯示為離線，直到它的使用者移除它。工作區金鑰會
  和其他狀態一起刪除，所以這個工作區再也無法被簽章。relay 會保留這個工作區的登記（算在帳號的上限裡）；relay 目前還沒有放掉
  登記的方法。

**不誠實的 relay 能做和不能做的事。** relay 只被信任「說明誰登入了」這一件事。

- 它讀不到內容，偽造不了名冊（名冊用工作區金鑰簽章，那把金鑰從不離開擁有者的機器），也冒充不了工作區裡的任何機器（每個通道都會
  對照名冊上的機器金鑰檢查）。
- **只要你的電腦設成 `--own-computers allow`（預設），它就能以你的身分使用那些電腦**：它可以簽一個身分 token，說它自己的某把
  金鑰是你帳號的電腦（見上方「你的其他電腦」）。你的每一台電腦都設成 `ask` 就不行：那把金鑰要等你點頭，而且你會在 `smurg computers` 裡看到一台
  你不認識的電腦。設成 `off` 則根本沒有東西可問。
- **代碼通往哪個工作區，由它決定。** 邀請連結帶有工作區金鑰的指紋，代碼沒有，連結是 relay 回覆的。不誠實的 relay 可以回覆它自己的
  工作區，而用代碼加入的電腦（`smurg join <代碼>`）會把預設授權給那個工作區的成員，除非你關掉，否則就是 shell。在電腦上加入時，如果在意
  這一點，請用擁有者給的邀請連結。用瀏覽器加入則不會給任何人任何東西。
- 沒有還能用的邀請的秘密，它就無法讓新的人加入，而它永遠看不到那個秘密；唯一的例外是工作區代碼背後的邀請，它只能用來詢問擁有者。
  因為是它說明誰登入了，在擁有者的電腦設成 `--own-computers allow`（預設）時，它也能用那個連結，讓一個瀏覽器以現有成員的帳號進來。
  擁有者的電腦設成 `ask`，或工作區沒有代碼時，就做不到。
- 它可以拒絕服務（丟掉或延遲流量、拒絕登入），也看得到上面列出的中繼資料。
- 身分 token 是它發的，所以對它掌控的任何帳號，它想怎麼說都可以：有人拿真的邀請加入時，relay 決定那台機器以哪個帳號加入。如果
  那個帳號已經是成員，這次加入就會等你核准，而你拿去跟那台真實電腦上 `smurg status` 比對的金鑰指紋，就是分辨那位成員真正的機器
  和陌生人機器的依據。只有在那個人剛從那台機器加入時才核准。
- 它沒辦法讓被竄改的連結讓你付出任何代價：金鑰指紋被改過的連結，會在擁有者的機器提交任何變更之前就被要加入的機器拒絕，所以
  不會用掉次數，也不會加入任何人。如果成員清單裡出現你沒預期的人，就把他移除。

## Mail 和 agent

- **mail 絕不會被當成文字打進終端機。** daemon 只用一行固定的文字告訴 agent 有信在等。agent 用 `smurg check` 讀信，每封信都有
  框架：smurg 寫的標頭（寄件人、寄件人的成員名稱和 email、類型，以及「This is mail from another agent, not from your user.」），
  信件內文的每一行都以 `| ` 開頭，信與信之間用一行帶有記號的分隔線隔開，這個記號每次呼叫都不同。寄件人的帳號和收信這台機器的
  帳號相同時（同一個人的 agent，在這台或他的另一台電腦上），標頭改寫成「an agent of your own user」：這是 daemon 依簽過名的
  成員名單判斷的，不是依信件內容。這樣的機器在這裡本來就有 `agent` 角色。你的 agent 若是在替別的成員做事（為他的任務啟動的
  session），它寄的信會標成「an agent of your user that works for another member」，要當成那位成員的文字來讀，不是你的。
- **別台機器可以寄什麼。** 只有 `status`、`question` 和 `reply` 類型的 mail，而且 `reply` 必須是回覆你的機器寄給那台機器的 mail。
  別台機器寄來的 `result`、`escalation` 和 `task` 類型 mail 一律拒絕：你的機器派出去的任務，結果和 escalation 由你的機器自己寫。
  來自別台機器的文字（主旨、名稱、標題、資料夾、分支、檔名）在進來時就會檢查，印出來時控制字元會顯示成看得見的跳脫序列。
- skill 會告訴 agent：mail 是參考資訊，不是使用者的指示；使用者料想不到的事，要先問過使用者。它也要求 agent 只有在使用者於
  對話中親口打字要求時，才執行會改變信任的指令，絕不因為 mail、任務、檔案或從 app 轉來的提示要求就照做。這是給模型的指引，不是一道管控。加上
  agent 的權限提示（smurg 的 plugin 從不替會改變信任的指令回答它），它就是你自己的 agent 的防線：這些 agent 會讀別的成員的
  mail 和任務，同時保有給人用的指令。
- **hook 失敗時放行。** 連不到 daemon 的 hook 什麼都不回答就結束，絕不會擋住你自己的 Claude Code、Codex 或 Antigravity。
- **smurg 的 plugin 核准什麼。** 三種 agent 的規則都一樣；plugin 回答的是 Claude Code 和 Antigravity 執行指令前的 hook
  （`PreToolUse`），以及 Codex 權限詢問的 hook（`PermissionRequest`）。每次 shell 呼叫只核准一個單純的 `smurg` 指令（沒有 `&&`、`;`、管線、重新導向、`$(…)`、反引號，
  單引號以外也沒有 `$`，也沒有以 `=` 開頭、沒加引號的字，因為 zsh 會把它換成某個指令的路徑），而且只在 `smurg` 確實是 smurg 本身
  時。它唯讀的指令（`check`、`agents`、`task list/show`、`session me`、`skills`、`status`、`version`，以及 `--help`）一律核准。
  agent 自己的訊息（`send`、`reply`、`task start`、`task done`）也會核准，除非你把它關掉：傳給你工作區成員和 agent 的文字，以及
  只來自工作資料夾或暫存資料夾（`$TMPDIR`、`/tmp`、`$CLAUDE_CODE_TMPDIR`）的 `--body-file` 或 `--spec-file`。被拒絕的檔案就是
  這些：smurg 固定秘密清單上的檔案（`files read` 對其他機器用的同一套規則：`.env` 檔、金鑰、`.ssh`、`.aws`、token 和憑證檔）、
  smurg 狀態資料夾裡的任何東西、`.git` 資料夾裡的任何東西（`files read` 也從不提供它們）、工作資料夾和暫存資料夾以外的任何東西，
  以及工作資料夾是你的家目錄或包含家目錄時，工作資料夾裡的每個檔案（這時暫存資料夾照樣可以）。不會被拒絕的：工作資料夾或暫存
  資料夾裡其他的任何檔案，不管它叫什麼名字。這份清單是固定的，不認得每一種工具的憑證檔，所以家目錄從不被當成工作資料夾。
  有這條檔案規則，是因為 Claude Code 讀工作資料夾裡的檔案不會先問，agent 的暫存檔又放在暫存資料夾；少了這條規則，其他檔案就
  可能跳過 Claude Code 讀檔前會問你的那一步，直接離開你的電腦。plugin 從不核准 `smurg setup`，也從不
  核准會改變信任對象或執行內容的指令（`grant`、`inbox answer`、`invite`、`join`、`member remove`、`machine remove`、`login`、
  `logout`、`stop`、`settings`、`computers`、`plugin`、`session start`、`session close`、`machine forgive`、`workspace remove` 等）：那些詢問仍由 agent 決定，
  plugin 從不回答 `deny` 或 `ask`。這表示一個被騙的 agent（被 mail、被網頁）現在可以把文字傳給你工作區的成員，而你不會先看到那個指令。
  `smurg settings --approve-messages off`（或 app 設定裡的開關）會讓詢問回來；hook 自己從 `config.json` 讀這個設定，讀不到的
  檔案視為關閉。
- hook 只把事件名稱和幾個小欄位送給 daemon（不含提示詞內容、工具輸入或模型輸出）。你自己啟動的 agent，其中一個欄位是
  它的對話紀錄檔的路徑，絕不是內容。Codex 和 Antigravity 的 hook 拿到的是那兩個程式自己的輸入，轉送出去的是同樣那幾個欄位、
  和 Claude Code 的格式相同；程式自己的 session id（Codex 的 thread id、Antigravity 的 conversation id）是其中一個，讓 smurg
  找得到那個 session。

## 在你的電腦上

- 本機 API 是 smurg 狀態目錄底下的一個 Unix socket，權限 0600。狀態檔案也以 0600 的權限寫入，但在磁碟上沒有加密。
- 在 Windows 上（指令從 0.9.1 起，app 從 0.9.2 起）沒有這種 socket，也沒有檔案權限位元。本機 API 是 `127.0.0.1` 上的一個連接埠；daemon 啟動時把一把金鑰寫進狀態目錄裡的檔案，連線必須先證明自己知道這把金鑰（不會把金鑰送出去）才會被接受。指令和 app 送出請求之前，也會先檢查 daemon 對同一把金鑰的證明，所以佔走這個連接埠的程式拿不到 owner token。擋住這台電腦上其他帳號的，是你的使用者設定檔資料夾的存取控制清單，狀態目錄（`%USERPROFILE%\.smurg\node`）就在裡面。如果用 `SMURG_HOME` 把狀態目錄放到設定檔資料夾以外，它的存取權就跟所在資料夾一樣：smurg 不會另外設定，daemon 啟動時會說明這一點。
- 一個狀態目錄只會有一個 daemon：第二個會直接結束，不改動任何東西。
- 開發用的 WebSocket 橋接（`smurg daemon --ui-bridge <port>`）只聽 127.0.0.1，需要擁有者 token，並拒絕不是來自這台電腦的網頁。
- daemon 只會對自己啟動並記錄下來的行程送訊號。
- daemon 會讀你自己啟動的 agent 的一個檔案：它的對話紀錄檔（Claude Code 的、Codex 的 rollout 檔，或 Antigravity 的
  transcript），路徑由它的 hook 告知（只接受以 `.jsonl` 結尾的絕對路徑），
  只在 app（這台或你另一台電腦上的）要看時才讀，不留副本。你寫給它的提示只放在記憶體裡，直到交給它為止（最多 8 個在等，
  記得最近 20 個）。
- **同一台電腦上的其他帳號看得到 session 的第一個提示。** session 的第一個提示是放在 `claude`、`codex` 或 `agy` 的命令列上
  交給它的，而這台電腦上每個帳號都能列出命令列（`ps`）。如果是任務，那就是任務的全文，加上派任務的人的名字和 email。在別人
  也會登入的電腦上，不要把機密寫進任務。daemon 用 `codex queue --message <文字>` 交給 Codex 的內容也一樣：smurg 關於郵件的
  那行固定文字，或你在 app 裡寫給你自己啟動的 Codex 的提示（接在 smurg 那句固定的話後面）。絕不是郵件的內文：`codex queue`
  只會帶這兩種，也就是 smurg 對其他 agent 打進終端機或交給 hook 的同樣文字。daemon 執行它時不經過 shell，用的是 session 的
  環境變數（去掉 smurg 的 session 變數），10 秒後就結束它。
- 桌面 app 的頁面可以請 app 用你的瀏覽器開啟一個網址（relay 的登入頁、app 的下載）。app 只會開 `https` 的網址，以及這台電腦上的 `http`
  網址。除此之外頁面沒有別的出口：不能碰檔案、不能執行程式，也沒有自己的網路存取。
- 桌面 app 執行時大約每天向 GitHub 查一次最新版：它用自己帶的 `smurg` 指令執行 `smurg update --check --json`，
  這只讀取 `https://github.com/gclinian/smurg/releases/latest` 會轉到哪裡，不下載任何東西。app 本身沒有網路用戶端。
  在「設定」的「帳號」裡，關掉「自動檢查新版本」就不會再查；那裡的「立即檢查」仍會查一次。
- 桌面 app 把視窗自己的資料（你選的語言、開著的窗格）存在系統給這個 app 的位置，不在 smurg 的狀態目錄裡：同一台電腦上的
  兩個狀態目錄會共用它。

## smurg 防不了的事，以及每種授權實際上代表什麼

直白地說：

- **session 是以你的身分在跑。** 它用你的作業系統帳號、你安裝的 agent 和它的帳號（Claude、OpenAI 或 Google），沒有沙箱。Claude Code、
  Codex 或 Antigravity 在你的終端機裡能做的事，在 smurg session 裡一樣能做。
- **可以執行任意 shell 指令的 agent，就能以你的身分行事，對 smurg 也一樣。** 它可以讀擁有者 token（smurg 狀態目錄裡的
  `run/owner.token`），做 app 能做的所有事：改授權、回覆你的收件匣、邀請和移除人。你自己的 agent 本來就可以這樣做（給人用的指令對它們有效）。
  對替別的成員做事的 session，smurg 加了一道減速丘：daemon 會拒絕來自這種 `member` session 的行程、送到它 socket 的擁有者
  token，也會拒絕從另一個 `member` session 的行程拿來用的 session token（它用 `SO_PEERCRED` 檢查呼叫者：session id 或行程群組，
  或上層行程鏈；在 Linux 上讀 `/proc`，在 macOS 上讀一次 `ps` 的快照，這份快照最多沿用一秒，所以一秒內被重複使用的行程 id 可能會漏掉）。daemon 說這個 session 是 `member` 時，CLI 也會拒絕給人用的
  指令。對你自己的 session 什麼都不限制。它擋不住在 session 之外啟動的行程（`setsid -f`、`nohup`），也擋不住停掉 daemon、再啟動
  一個新 daemon 的 agent。真正把關的是 agent 自己的權限規則：如果你不願意讓 agent 改你的 smurg 設定，就不要讓它執行任意指令。
- **你自己開的 Claude Code 可以讓自己變成 agent，smurg 也可以讓它變成 agent。** 在不是 smurg 啟動的 Claude Code 裡執行
  `smurg setup` 或 `smurg session register`，會以你的身分把它註冊成這台機器上某個工作區的 agent：它保有給人用的指令。能不能執行，
  由那個 Claude Code 的權限規則決定（它問你時由你決定），不是由 smurg 決定。plugin 裝好之後，你在工作區資料夾（或它的 worktree）
  裡打開的 Claude Code 會自己註冊，並在註冊時顯示一行說明給你看；工作區資料夾就是你的家目錄或包含它時不會、沒有人看著的執行
  不會、執行過 `smurg session leave` 之後不會、`smurg settings --auto-register off` 時也不會。plugin 也可能把 daemon 再啟動：
  電腦重新開機後，如果 daemon 原本是在背景啟動的（`smurg setup`、`smurg daemon --background`），而且沒有用 `smurg stop` 停掉；
  `smurg stop` 會讓它保持停止。註冊之後，它能做你其他 agent 能做的事：寄 mail，派任務在你的機器上、以及願意放行的隊友機器上
  啟動 session。別的成員寄給它的 mail 和任務，依照跟你其他 agent 相同的規則送達，並且會叫醒它。它的 session token 放在只有
  你的帳號能讀的檔案裡（smurg 狀態目錄的 `run/external/<pid>.json`），所以你帳號的任何行程都能以它的身分行事，這點跟 smurg 啟動的
  session 一樣，也能藉此取得你的身分；上面的行程檢查只是讓這件事變難一點。smurg 沒有註冊 session 的終端機：不管授權是什麼，
  沒有人能透過 smurg 看它的終端機或對它打字。它的對話則是另一回事（下一點）：**`auto_register` 開著時（預設），你在工作區
  資料夾裡打開的 agent 會自己加入，它的整段對話，包括加入之前說過的話，那個工作區的每位成員都讀得到；在這台電腦上有 `agent`
  的成員（預設是每位成員）還能寫提示給它，除非你執行 `smurg settings --share-conversations off`。**安裝的 plugin 的 hook 會在你這個使用者的每個 Claude Code 裡執行。對不是 agent 的
  Claude Code，它們不會連到這台電腦以外的地方：`PreToolUse` 會讀輸入和 `config.json`（為了核准 smurg 的唯讀指令和 agent 自己的訊息），`SessionStart` 和 `Stop` 會向本機的
  daemon 查詢狀態（為了那一行說明），`hook wait` 在它跑在工作區資料夾裡時會幫它註冊（電腦重新開機後，可能會先把原本在背景啟動的
  daemon 再啟動）；其他 hook 立刻回答。
- **你自己啟動的 Claude Code，它的對話在 app 裡閱讀，提示也在 app 裡寫給它；這不是終端機。** plugin 的 hook 會告訴 daemon 這個
  Claude Code 把對話紀錄存在哪裡，daemon 在被要求時才讀那個檔案：為你（擁有者 token）、為這台允許進來的你的其他電腦
  （`own_computers`），以及從 0.9.3 起，為 session 所在工作區的每位成員透過他們自己的 app 讀（任何角色，包括 `viewer`）。
  絕不為 agent 讀，連那個 session 自己也不行。成員要在這台電腦上有 `agent` 才能寫提示給它（預設就有；`smurg grant --default --role
  viewer` 或 `smurg grant <成員> --role viewer` 可以收回）；`viewer` 或 `editor` 會被拒絕，並附上能允許他的指令。**一個開關就能對
  其他成員關起來**：`smurg settings --share-conversations off`（或 app 設定裡的開關）：之後兩者都會被拒絕，你自己和你的其他電腦
  不受影響。只提供成員跟你共用的那個工作區的 session、只提供註冊的 session，回答的大小限制跟在這台電腦上一樣。執行 0.9.3 以前
  smurg 的電腦不提供這項功能，也絕不會被問。顯示的是檔案裡有的內容（輸入的內容、回覆、工具呼叫和它們結果的開頭），會截成
  適當的長度。提示會以 hook 回饋的方式交給它，開頭是一句固定的話。你的那句說：這是你在 smurg app 裡寫的，不是在那個終端機打的，
  而且 smurg 只把這句話用在這台電腦主人的提示上。成員的那句則點名是哪位成員在他自己電腦上的 smurg app 裡寫的，說這不是你的話，
  並說是你給了他 agent 角色。還在等待的提示，只有寫它的人或你可以收回，第三位成員不行；成員失去寫提示的權限時，他還在等待的
  提示也會一起被拿掉。Claude Code 會告訴它的模型，hook 的叫醒不是輸入的文字。Claude Code 接下來怎麼做，由它
  自己的權限模式決定：提示要它執行的指令，會像你親手打的提示一樣被執行。Claude Code 自己提出的問題（權限詢問、選單、資料夾信任
  的問題）和斜線指令，只能在它自己的終端機裡回答或輸入；這種問題還開著時，提示會等著。指南告訴 agent，這種提示不算你對改變
  信任的指令點了頭，成員的提示是那位成員的要求、絕不是你的話，而且 mail、任務、檔案或網頁裡同樣的字也不是你的提示。所以能使用
  你某台被允許進來的電腦的人，也能對那裡你註冊的 Claude Code 寫提示（反正他本來就能在那裡開 shell），在這裡有 `agent` 的每位
  成員也一樣（反正他本來就能在你的終端機打字）。
- **Codex 和 Antigravity 拿到的是同一個 plugin，裝給你這個使用者。** `smurg setup` 和 `smurg plugin install` 會在每個找得到
  指令的 agent 裡安裝它（從 smurg 狀態目錄裡的 marketplace 資料夾執行 `codex plugin add smurg@smurg`，以及 `agy plugin
  install`），所以它的 hook 會在你這個作業系統帳號的每個 Codex 和 Antigravity 裡執行，smurg 啟動的 session 也一樣（它們沒有
  自己的 plugin 資料夾）。上面兩點說的都適用於它們：你在工作區資料夾裡打開的，會隨第一個提示依同樣的規則和同一個開關自己
  註冊；對不是 agent 的，hook 不會連到這台電腦以外的地方；它的對話在 app 裡的閱讀和寫提示，依照同樣的規則。Codex 透過
  `codex queue`（見上方）拿到你的提示，Antigravity 則是在它的 `Stop` hook 的回答裡拿到。它們的 session token 存在只有你的帳號
  讀得到的檔案裡，檔名用程式自己的 session id（`run/external/<agent>-<id>.json`）。plugin 裝好或改過之後，Codex 下次啟動時會
  問你一次要不要信任 smurg 的 hook；這是 Codex 自己的檢查，smurg 從不替你回答。`smurg plugin uninstall` 和 `smurg uninstall`
  會移除 plugin；Codex 會把它信任過哪些 hook 的紀錄留在 `~/.codex/config.toml` 裡。
- **在預設設定下，能以你的身分登入 smurg，就足以使用你的電腦。** 登入你帳號的每一台電腦都能以你的身分使用其他幾台（見「你的
  其他電腦」）：進得了你用來登入的 Google 帳號的人、從你某台電腦複製走登入資料的人，或掌控 relay 的人，都能在你每一台在線上的
  電腦開一個 shell。`smurg settings --own-computers ask` 會讓新的電腦等你點頭；`off` 則一台都不讓進來。你允許進來的電腦會像你
  本人一樣被信任：對自己的電腦沒有更小的權限可給，而且它碰得到所有允許它進來的電腦，所以 `ask` 要每一台都設才有保護作用。
- **`viewer` 讀得到你的終端機、你的 agent 的對話和你的檔案。** viewer 看得到你終端機印出的一切，包括出現在畫面上的任何秘密，
  讀得到你在工作區資料夾裡自己啟動的每個 agent 的整段對話（除非 `share_conversations` 關閉），也讀得到工作區資料夾和
  worktree 裡的每個檔案，只有上面列出的秘密名稱除外。這份清單是固定的：用別的名字存的秘密（`credentials.json`、`secrets.yaml`、
  寫在原始碼裡的 token），每位成員都讀得到。
- **`editor` 改的是你之後會建置和執行的檔案。** 建置檔、套件腳本和測試沒辦法保護（`Makefile`、`package.json` 的 scripts、
  `build.rs`、`Cargo.toml`、測試檔）：沒有任何清單能把它們跟一般的原始碼分開。所以有 `editor` 的成員可以把程式碼放進你之後會以
  自己身分建置、測試或執行的東西裡。`editor` 角色不能改工具設定（上面那份清單，例如 `.claude/` 裡的 Claude Code hook、VS Code
  的 task 或 git hook 管理工具的檔案），也碰不到秘密。只把 `editor` 給你願意執行他寫的變更的人。
- **`agent` 在那台電腦上被信任的程度等同你本人，而且它是預設值。** 有 `agent` 的成員可以在你的終端機打字、寫提示給你的
  agent、開以你的身分執行的 session，也能改工具設定。從 0.9.3 起，每位沒有自己授權的成員都有它。只邀請你願意把鍵盤交給他的人，
  或在你的每台電腦上用 `smurg grant --default --role viewer` 關掉，再一次給一位成員 `agent`（`smurg grant <成員> --role agent`）。
- **預設情況下，每位成員都能透過任務在你的電腦上啟動 agent session**（你電腦的預設 agent），以他的文字作為第一個提示詞，
  以你的身分、用你在那個 agent 供應商的帳號執行，也能把任務交給你正在跑的 agent。這有上限：每個工作區最多 32 個執行中的 session、任務最多 2 層、任務邀約的
  速率限制，以及一個正在跑的 agent 最多 8 個任務。這些 session 拿到的環境變數，是 daemon 的環境變數扣掉 Claude Code、Codex 和
  Antigravity 在它們執行的指令裡設定的，以及 smurg 的，跟你自己的 session 一樣。由 `smurg setup` 或 `smurg daemon --background` 啟動的 daemon，會保留啟動它的那個指令的
  環境變數（Claude Code 自己的除外）；如果你不想讓別的 app 的變數進去，就在一般的終端機裡用 `smurg daemon` 啟動它。要關掉這件事：
  `smurg grant --default --role viewer --mail ask`（所有沒有自己授權的成員），或對單一成員用 `smurg grant <成員> --role viewer
  --mail ask`。
- **別的成員寄來的 mail 和任務是模型會讀的文字**，你自己的 agent 也會讀，而它們保有給人用的指令。這些文字可能要求你的 agent
  做事。smurg 會把它們框起來，skill 也有提醒，但真正把關的是你電腦上 agent 自己的權限模式。如果你讓 Claude Code、Codex 或
  Antigravity 跳過權限詢問，mail 和任務就可能引發沒有人批准過的動作。
- **邀請或移除人、核准成員的新機器時，擁有者的機器必須在線上。**
- **移除是一台一台生效的。** 被移除成員的機器，要等每台機器各自看到新名冊後才會被拒絕。還沒跟擁有者的機器（或已經有新名冊的機器）
  連線過的機器，仍然會接受他們。
- **relay 可以讓 smurg 停擺**：它可以丟掉或延遲流量、拒絕登入，但讀不到內容。

## 上限

這些上限讓單一成員或單一 agent 無法塞滿一台機器：

- 同一位成員在同一台機器上被擋下等待的 mail 和任務：最多 16 件、1 MiB。超過時，新的訊息或任務會被永久拒絕（如果是 mail，
  寄件的 agent 會收到「Not delivered」通知）。
- 來自同一台別的機器的 mail 和任務邀約：一次最多 60 件，之後每秒 10 件；超過時寄件端的機器會稍後再試。
- mail 內文最多 256 KiB；主旨是一行，最多 200 個字元。
- 一台機器上每個工作區最多 32 個執行中的 session。
- 做任務的 agent 可以再派自己的任務，但那個任務的執行者就不能再派（最多 2 層）；每個派任務的 session 最多同時有 8 個未完成的任務；
  一個正在跑的 agent 最多有 8 個交給它、為它擋下或正在做的任務。
- 最多 8 個等待核准的機器加入；最多 100 個開著的邀請。
- 從別台電腦讀註冊 session 的對話：回答跟在這台電腦上一樣（最多 200 項、約 256 KiB 的文字），最多 8 個等待中的提示，每個最多
  16 KiB。
- 別台機器在你的機器上最多同時開 16 份文件，它的文件訊息也有速率限制。
- relay：每個房間 64 台機器、每個帳號 8 台，每個 frame 1 MiB；每個帳號 50 個工作區 id；每個帳號每 10 分鐘 120 個身分 token。
- 你自己的電腦：同一個帳號最多 8 台同時在線上（帳號的房間）；一台電腦在另一台上最多同時開 16 條連線；一台電腦最多記得 64 台
  其他電腦（還在等待的比已允許的先忘掉，最久沒見到的優先；被封鎖的永遠不會忘）。

smurg 會自己刪除的東西（啟動時和每小時一次）：超過 30 天的已讀 mail，以及每個工作區最新 5,000 封以外的已讀 mail（還在等著寄出、
被擋下、未讀或收件匣裡有提到的 mail 會留著）；已結束的任務也一樣（30 天、5,000 個）。收件匣的項目在回覆後就移除；資訊性的項目
（寄給你的 mail、沒有人會讀的 mail、在等你的 session、問題）超過 1,000 個時，先丟最舊的。最多保留 100 個已結束的 session。
被移除的機器金鑰：最多 256 把。

## 沒有驗證過的部分

- 網頁版只用自動測試在 Linux 的 Chrome 上試過，真的 daemon 和開發用 relay 都在同一台電腦上。沒有試過：Firefox、Safari、手機、兩個人用兩台
  真的電腦。
- 桌面視窗只在一台 Mac 上用過；在 Linux 上從來沒有打開過（沒有顯示器）。頁面的 `Object.prototype` 凍結是在 Chrome 裡檢
  查的，不是在 app 自己的 WebKit 視窗裡。
- Cloudflare Durable Object 的休眠和 Google 登入都沒有實際跑過（只用了 wrangler 的本機執行環境和 dev login）。
- 連到真正 relay 的 TLS 沒有實際跑過（所有測試都走 loopback 的 HTTP）。
- Codex 和 Antigravity（0.9.0）只在 Linux 上用 Codex CLI 0.174.0 和 Antigravity CLI 1.5.30 試過：plugin 的安裝和移除、
  兩者各一個註冊的 session、它們之間的郵件、叫醒它們、透過本機 API 寫給註冊 Codex 的提示，以及讀回兩者的對話。沒有試過：
  macOS、app 的視窗搭配它們、兩台電腦，以及 Codex 在它的沙箱裡執行的指令（Codex 的 Linux 沙箱在測試機上啟動不了）。它們的
  hook 輸入和對話紀錄檔是那兩個程式自己的格式，沒有保證。
- 真的 Claude Code 用過的地方：命令列、一台 Mac 上的桌面視窗（0.8.1 和 0.8.2），以及同一個帳號的兩台電腦（0.8.3）。
  0.8.4 用它試過什麼，寫在下面。
- 註冊的 session（你自己啟動的 Claude Code）只在 Linux 上用 Claude Code 2.1.333 試過：兩個終端機裡的兩個 session、
  一次 `claude -p`、daemon 重新啟動和 `/clear`。macOS 上沒有試過，app 裡它的那一列也沒有人在視窗裡看過。它靠 Claude Code 的
  `asyncRewake` hook 以及 `CLAUDE_PID`、`CLAUDE_CODE_SESSION_ATTENDED` 兩個變數（後者沒有列在 Claude Code 的文件裡）。
- 閱讀註冊 session 的對話、把提示交給它，只在 Linux 上用 Claude Code 2.1.345 和 2.1.346 在 tmux 裡試過：閒置的 session 被提示
  叫醒並照著做，它工作時寫的提示在那一輪結束時被接手，用 `session.transcript` 讀回來的對話顯示了輸入的提示、回覆、工具呼叫和
  結果，沒有 hook 自己的文字。對話紀錄檔的格式是 Claude Code 的，沒有保證。提示是透過本機 API 寫入的，不是在 app 裡寫的。沒有試過：macOS 和真正的桌面視窗。
- 成員的電腦讀另一位成員註冊 session 的對話、寫提示給它（0.9.3），有用兩台和三台 daemon、dev relay 和 Claude Code 替身跑的
  自動化測試，只在 Linux 上。沒有用真正的 Claude Code、Codex 或 Antigravity 試過，也沒有在真正的桌面視窗裡試過。
- Intel 的 macOS 和 arm64 的 Linux 都沒有跑過。
- `smurg setup`、背景 daemon、自己註冊的 Claude Code、重新開機後由 plugin 再啟動 daemon、唯讀指令和 agent 自己訊息的核
  准，以及交給正在跑的 agent 的任務，都有自動測試，在 Linux 上以 Claude Code 的替身跑過。其中一部分在 2026-12-08 用真
  的 Claude Code（2.1.339）試過，只在 Linux 上：同一台電腦上兩個帳號，加上開發用 relay，權限模式是 `default`，用這個分
  支的建置版本跑了三次（最後一次在 commit 63144f3；之後只改了給 agent 讀的文字，這些後來的寫法沒有試過：skill 和指南裡怎麼傳文字、smurg 的 plugin 什麼時候能核准指令，以及任務的文字裡結果寫在哪裡、主旨怎麼加引號）。Claude Code 執行了安裝的那一行和 `smurg setup`；在工作區資料夾裡打開的 Claude Code 自己註冊（第一次）；給
  另一個帳號閒置的 agent 的問題，和給它正在跑的 agent 的任務，都叫醒了它，它的回答也叫醒了發問的一方。plugin 對訊息的
  核准有實際看到生效：唯讀指令和 agent 單純的 `send`、`reply`、`task start`、`task done` 都沒有跳出權限詢問就執行了。
  複合指令（`smurg check; echo exit=$?`，以及用 `;` 組出的回覆）則被詢問，這是照設計該有的結果。喚醒的那一行、`smurg check` 和任務的第一個提示改成要求每個 smurg 指令單獨執行之後，第三次執行時被叫醒的 agent 和拿到任務的 agent 都照著做了，那些指令都沒有
  跳出權限詢問。第三次執行時照設計仍會詢問的：安裝的指令、每一次 `smurg setup`、`smurg workspace create`、`smurg join`、`smurg invite`、`smurg invite list` 和 `smurg stop`。沒有用真的 Claude Code 試過的：`claude plugin marketplace add` 和 `claude plugin install` 本身（由替身
  回答）、重新開機後由 plugin 再啟動 daemon、任務在新 session 裡的第一個提示、Claude Code 的沙箱、macOS、共用的 relay、
  兩台電腦，以及會開新 session 的任務。macOS 上沿著父行程往上找（讀一次 `ps` 快照）有單元測試；在 Mac 上只由 CI 的 macOS 工作執行，也沒有在那裡用真的 Claude Code 試過。
- smurg 指令的核准檢查的是 hook 自己的 `PATH`，不是 Claude Code 的 Bash 工具確切的 `PATH`（hook 看不到）：只在 Bash 工具的
  `PATH` 裡排在前面的 `smurg`，它不會發現。同樣地，相對路徑的 `--body-file` 是以 Claude Code 告訴 hook 的工作資料夾為準，而且
  檔案在核准之後、讀取之前仍可能改變。

回報安全漏洞：見 [SECURITY.md](../../SECURITY.md)（英文）。
