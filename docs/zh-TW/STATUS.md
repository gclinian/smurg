# 目前狀態：驗證過和沒驗證過的部分

這裡說的是 0.12.0 版和 `main` 上的程式。0.8 是用 Rust 重寫的版本，還很新。

桌面 app 已經沒有了：0.10.0 是它的最後一版，0.11.0 把它從程式碼和 release 裡拿掉。現在的視窗是瀏覽器裡的網頁
https://web.smurg.ai 。下面提到桌面 app、它的視窗、它的安裝檔或 Tauri shell 的項目，是 0.10.0 以前測試過什麼的紀錄，
照原樣保留。如果你還裝著 app，移除之前請先裝好指令（`curl -fsSL https://smurg.ai/install.sh | sh`，再執行
`smurg setup`）：指令原本包在 app 裡。

驗證過

- Rust workspace（`cargo test --workspace`）：在 Linux 上 541 個測試通過、0 個失敗、2 個略過（需要一個已經在跑的 relay）。其中 46 個是網站（smurg.ai：下載連結、頁面產生器、指令的安裝腳本、release 腳本和 Worker 的回應）的測試。這些測試在單機上，以及在同一個測試裡跑一個 relay 加兩到三個 daemon（包含一個惡意的對端），測
  `smurg` 執行檔、daemon 和開發用 relay，也測檔案樹和共用編輯器的單機和跨機器情況（Yjs 文件也和 JavaScript 版 yjs
  產生的位元組比對過）。測試用的是代替 Claude Code 的替身程式（`smurg-test-claude`）和開發用 relay 的 dev login。
  其中一個測試（`check_acknowledges_only_after_the_output_was_written`）只在 Linux 上跑。
- 0.11.0 改變的部分：桌面 app 拿掉了，release 只附 `smurg` 指令，smurg.ai 原本提供 app 的地方改成打開網頁（登入、註冊）。
  在 Linux 上用自動測試驗證：網站的測試（頁面產生器、頁面上的連結、下載檔名、對虛構建置跑的 release 腳本，以及回應
  `/download` 的 Worker），其中包括：還在使用中的 app 會向 smurg.ai 要的每一個桌面 app 檔名，都會被轉到說明 app 已經停止的
  頁面 https://smurg.ai/desktop/ 。網站的頁面在 headless Chrome 裡看過，英文和中文、1440 和 390 像素寬、淺色和深色。
  網頁換了新的外觀（顏色、字型、含註冊的登入卡片、首頁、帳號選單）：介面的單元測試對著模擬的 daemon 守住登入、首頁和選單
  （`src/web/web-screens.test.tsx`），end-to-end 測試經由新的畫面登入、加入和登出，每個畫面也都用模擬的 daemon 在 headless Chrome
  裡看過，兩種語言、1440 和 390 像素寬、淺色和深色。還沒有人用真的帳號用過新的外觀。
  release workflow 新的建置（只有指令，Linux、macOS 和 Windows 共五個目標）發行前在 GitHub 的 runner 上 dry run 通過。
  沒有試過：真的電腦上的 0.10.0 app 照它的更新通知走到那個頁面。
- 0.11.0 之後的 smurg.ai（2026-12-18）：網站換成和網頁一樣的外觀（同一組顏色、Inter 和 JetBrains Mono 是網站自己的檔案、
  固定在上方的頂列、0.11.0 網頁的圖片）。在 Linux 上用網站的測試驗證（其中包括：樣式表用到的每個字型都連同授權條款一起發布，
  網站的政策只允許來自網站自己的字型），每一頁也都在 headless Chrome 裡看過，英文和中文、1440、820 和 390 像素寬、淺色和深色，
  也在 Worker 真正的標頭下看過。圖片和 README 裡的錄影是在 Linux 的 Chrome 上，用真的 Claude Code session 重新拍的
  （`apps/site/README.md`）。沒有看過：Firefox、Safari、手機。
- 0.11.0 之後的網頁（2026-12-18）：首頁改成列出工作區，每個工作區只列一次，並標出帳號裡有哪些電腦在裡面（原本列的是電腦），
  電腦收在工作區下面。進到工作區後，回首頁的按鈕在左上角；頂列不再有「首頁」和「終端機」按鈕，「程式碼」和「設定」在頂列右側，
  再按一次就回到原本的畫面；帳號裡有好幾台電腦在同一個工作區時，頂列可以選網頁要透過哪一台。用介面的單元測試對著模擬的 daemon
  驗證（清單、工作區怎麼打開、切換鍵、返回），也用 Linux 上的端對端測試驗證（真的 daemon、開發用 relay、Chrome），並在 headless
  Chrome 裡用模擬資料看過，英文和中文、1440、820 和 390 像素寬、淺色和深色。沒有試過：真的帳號有兩台電腦在同一個工作區
  （測試裡的第二台電腦是模擬的）。smurg.ai 上的圖片仍然是 0.11.0 的頂列。
- 網頁的終端機照終端機實際的大小顯示（2026-12-18）：0.11.0 裡，自己電腦上的終端機一直用這個視窗自己要求的大小。同一個帳號在
  第二個瀏覽器也開著網頁（或跑 `smurg attach`）時，兩邊各自設定大小，另一邊就把程式的輸出畫成別的大小，所以打 `/` 時 Claude Code
  跳出的清單會散在整個畫面上；另外，attach 的回覆如果和這個視窗自己的要求交錯（經過 relay 時），畫面會停在舊的大小。現在每個畫面
  都照電腦宣告的大小顯示，只有正在使用的視窗會要求大小，大小變了的畫面會重新取一次快照。用規則的單元測試驗證
  （`terminal-sizing.test.ts`，包含交錯的回覆），也在 Linux 上用真的 daemon、開發用 relay、Chrome 和真的 Claude Code 2.1.352
  驗證：同一個帳號的兩個瀏覽器看同一個 session，輪流打 `/sk`；另一個人的網頁看同一個 session。沒有試過：經過真的 relay 的交錯回覆
  （只有單元測試）、網頁旁邊同時跑 `smurg attach`、Codex 和 Antigravity。
- 網頁的設定分成兩處，並加上顏色（2026-12-18）：「設定」（齒輪）只放個人的東西：帳號、你的電腦、語言和外觀，是獨立的一頁，
  旁邊不會出現任何工作區；屬於單一工作區的設定（誰能在這台電腦上做什麼、代碼和邀請、移除或離開工作區）放在那個工作區裡，
  從側欄工作區名稱旁邊的按鈕進去。外觀改成看得到顏色：主要按鈕用標誌的琥珀色、首頁和登入頁後面有暖色的光，每個工作區和每個人
  各有自己的顏色（八種之一，由 id 決定）。用介面的單元測試對著模擬的 daemon 驗證，也用 Linux 上的端對端測試驗證（真的 daemon、
  開發用 relay、Chrome），並在 headless Chrome 裡用模擬資料看過淺色和深色。沒有看過：真的帳號、中文在每一種寬度、Firefox、
  Safari、手機。smurg.ai 上的圖片仍然是 0.11.0 的外觀。
- 網頁首頁的「建立工作區」（2026-12-18）：首頁的第一塊提供給 coding agent 的一段 prompt，或是在終端機打的四行指令，
  分 macOS / Linux 和 Windows，每一段都有複製按鈕；帳號裡有電腦在線上時，網頁也可以用資料夾路徑直接在那台電腦上建立工作區。
  帳號已經有工作區時收成一行。用介面的單元測試和端對端測試驗證，並在 Linux 上用真的 Claude Code（2.1.352）手動跑過一次
  （獨立的家目錄、開發用 relay）：照網頁給的 prompt 貼上，從 smurg.ai 裝了已發佈的 0.11.0（`smurg` 不在 PATH 上），
  在瀏覽器同意登入連結，建立工作區並回報代碼，`/reload-plugins` 之後 `ready: yes`；工作區自己出現在開著的首頁上，
  表單在那台 0.11.0 的電腦上建了第二個工作區，資料夾不存在時也會說明。沒有試過：Windows 的 prompt 和指令、
  Codex、Antigravity 或較小的模型、macOS、真的 relay 和真的帳號。
- 統計造訪、安裝、註冊和使用情況（2026-12-22；[STATISTICS.md](../STATISTICS.md)，英文）：smurg.ai 會載入 Cloudflare Web Analytics
  的程式，網站的 Worker 也會自己統計每一次對頁面、安裝腳本和下載檔的請求；共用的 relay 以雜湊值統計登入、連線、新的工作區和代碼，
  並保存第一次看到每個帳號的日期；`node scripts/stats.mjs` 會把全部印出來。用單元測試驗證哪些會統計、哪些不會（relay 的核心、
  網站的 Worker、網站產生器對那一支外部程式的規則），並用 `wrangler dev` 手動跑過兩個 Worker：頁面、安裝腳本、轉址和標頭經過
  Worker 之後和以前一樣，開著統計時登入、建立工作區和房間連線都正常。在 `wrangler dev` 底下讀不回寫出去的資料，所以實際送到
  Cloudflare 的內容是在 Cloudflare 上檢查的（2026-12-22）。網站：用 `node scripts/stats.mjs` 讀回了部署後的 Worker 對頁面和
  `/install.sh` 寫下的紀錄。relay：當時還沒有人登入共用的 relay，所以把同一份程式當成一個臨時的 Worker 跑了一次，開著開發登入，
  有自己的儲存空間，寫到資料集 `smurg_relay_dev`（檢查完已刪除）；兩個虛構的帳號登入（其中一個登入兩次）、建立一個工作區、
  開了房間連線，七筆紀錄全部讀回：帳號數依序是 1、2，之後維持 2，擁有者、成員、自己電腦的房間和版本都在各自的欄位。共用的 relay 自己寫下的紀錄在
  當天稍晚、擁有者的電腦重新連線之後讀回了：以擁有者、成員身分和連到自己電腦房間的連線，每個帳號各被算成一次新帳號，帳號數也在它的
  欄位。2026-12-24 也讀回了一個新帳號經過共用的 relay 登入的紀錄。沒有試過：開著統計時經過共用的 relay 使用代碼、已發佈的 smurg 在房間連線上送出版本（下一版才開始送），以及取樣之後的數字。
  Cloudflare Web Analytics 原本會拒絕那支程式送出的回報，直到在 Cloudflare 的儀表板把這個網站設成「Enable with JS Snippet
  installation」（2026-12-22 完成，幾分鐘後生效）：之後 Chrome 從 smurg.ai 送出的回報在網站的內容安全政策下被接受（204），
  `node scripts/stats.mjs` 也顯示瀏覽次數。Cloudflare 帳號裡有一個名為 `smurg` 的儀表板即時顯示同樣的數字（2026-12-22 手動建立，
  [STATISTICS.md](../STATISTICS.md#the-dashboard-on-cloudflare)，英文）：帳號、電腦、工作區、頁面、連結來源、國家、安裝腳本和
  Web Analytics 的面板顯示的數字和指令當天印出的相同，在 Worker 的 Metrics 分頁和 Dashboards 頁面都能開啟。沒有試過：它的
  Live refresh，以及「最近 24 小時」以外的時間範圍。
- 在網頁上刪除工作區（2026-12-25）：首頁每個工作區旁有垃圾桶，工作區設定裡有「刪除這個工作區」。用介面的單元測試（模擬資料）
  驗證：金鑰在另一台電腦上、詢問之後才開的 session、別人的工作區、持有金鑰的電腦離線、已經結束的工作區；也在 Linux 上用真的
  daemon、開發用 relay 和 Chrome 走完整流程：擁有者在裡面還有 shell 執行時刪除它，資料夾裡的檔案還在，成員的網頁說它已結束並能
  清掉它，舊代碼被拒絕。指令也會收回代碼，這有 daemon 的測試（0.11.1 起）。沒試過：真實帳號的兩台電腦在同一個工作區、
  Firefox、Safari、手機。
- 會對多人工作區收費的 relay（2026-12-27 完成；`relay.smurg.ai` 從 0.12.0 起會收費，其他 relay 要自己設定才會）。在 Linux 上用真的 daemon
  驗證，對象是開發用 relay 和用 `wrangler dev` 跑的真 Worker：第一個別的帳號進來時工作區佔用一個名額，只剩擁有者或刪除後就還回去；試用結束時
  其他人斷線，擁有者自己的電腦照常；這時新來的人會在擁有者的收件匣等候，擁有者會看到原因。多機器的測試在有付費方案的 relay 上也通過，只有一個
  攻擊它的測試例外。小團隊的一次加入和擁有者交換不到 4 KiB。已發布的 0.9.5 可以加入別人，但擁有者用它就不能共用，對方會看到原因。
- 付款（2026-12-27）：在同一個 Worker 上，用瀏覽器裡的網頁和 Polar 的測試環境走過一次：試用、第四個工作區等候、用測試卡付款後全部放行、第六個
  工作區多買一個名額（按當月剩餘天數收 US$4.99）、下個月起減少一個、取消、恢復、在 Polar 撤銷訂閱（馬上停止對應的共用），以及試用期間的提醒信
  （寄到代替 Resend 的假服務）。需要好幾天才會發生的情況，用代替 Polar 的假服務做單元測試：扣款失敗、之後的七天、連不上 Polar，以及遺失、重複、
  遲到或偽造的訊息。沒試過：真正的每月續扣和 Polar 送到已部署 relay 的訊息、有幾百台電腦的工作區、有方案時房間在 Cloudflare 上的休眠、Mac、Windows、
  Firefox、Safari。
- 狀態資料夾被刪掉的 daemon（0.11.1，2026-12-26）：會讓位給之後在同一個資料夾設定的 daemon。在 Linux 上用真的執行檔驗證：同一個
  資料夾的兩個 daemon，先啟動的會在幾秒內結束（被訊號結束時也一樣），後啟動的 socket 和狀態都不受影響。網頁對「留下來的舊版
  daemon」的說明，在 Linux 上用已發佈的 0.8.6 加上這一版、開發用 relay 和 Chrome 完整走過一次：兩台同名電腦、結束舊程式的那一行、
  從清單移除、新的不受影響。沒有手動試過：macOS（daemon 的測試在 CI 上會跑）；資料夾消失滿一分鐘的情況沒有測試去等。
- 統計頁面 <https://stats.smurg.ai>（2026-12-25；[STATISTICS.md](../STATISTICS.md#the-page-statssmurgai)，英文）：用單元測試驗證
  （沒有經過 Access 就拒絕、時間範圍、歷史紀錄、送到瀏覽器的內容、部分資料讀不到、陌生人送來的文字），用 `wrangler dev` 加上真實數字
  在 Chrome 裡看過（淺色和深色、兩種語言、390 到 1180 像素寬），並且已部署：沒有登入時，每個路徑都由 Access 要求登入（302，頁面自己的
  查詢則是 401）；Access 還沒擋在前面時，Worker 對全部路徑回 403。維護者登入後，頁面上的數字和 `node scripts/stats.mjs` 印出的相同。
  GitHub 當天每次都拒絕 Worker（403），頁面改由瀏覽器取得下載次數。沒有試過：用不是帳號成員的身分登入、頁面開著時登入到期、
  「全部」超過三個月的資料（只在測試裡試過）、Firefox、Safari 和真的手機。
- 0.10.0 新增的部分：網頁版 web.smurg.ai 和工作區代碼（`docs/design/v0.8.0/DESIGN.md` 第 4 節和第 12a 節）。在 Linux 上用自動測試
  驗證，使用開發用 relay 和它的開發登入。Rust workspace 裡，把頁面的核心當成原生程式，對真的 daemon 測試：代碼、擁有者核准、在擁有者
  電腦上的 shell、重新載入頁面、第二個分頁接手、離開；被拒絕的人；邀請連結；被移除的成員；擁有者的電腦設成 `--own-computers ask` 時
  要等待的瀏覽器；自己帳號的電腦（`crates/smurg-cli/tests/peers_web`）。在 Chrome 裡，用部署時的標頭提供建置好的頁面，對真的 daemon
  測試從登入到終端機的同一套流程，以及在編輯器裡打開檔案（`apps/e2e/tests/web.e2e.test.ts`，8 個測試）。沒有試過：Firefox、
  Safari、手機、透過頁面使用真的 agent、兩個人用兩台真的電腦。
- 0.9.5 新增的部分：在工作區的任何一台電腦上結束和移除 session，以及把工作區從一台電腦移除（`docs/design/v0.8.0/DESIGN.md`
  第 4 節和第 7 節）。只用替身程式在 Linux 上以自動化測試驗證。在 Rust workspace 裡，用兩到三個 daemon 和開發用 relay：有
  `agent` 的成員結束另一台機器上的 session，再把它從清單移除；那邊註冊的 session 只會離開清單，程序不受影響；指令接受
  `<machine>/<session>`；`viewer` 會被拒絕，並看到能允許它的指令（`closing_a_session_on_another_machine`）；沒有宣告
  `close_session` 的對端從不會被問到（`closing_is_not_asked_of_an_older_machine`）。成員的機器移除工作區：smurg 開的 session
  還在跑時被拒絕，強制後完成；擁有者的名冊少了這台機器但不記住它的金鑰，它可以用新的邀請再加入；專案資料夾和裡面的檔案都沒
  被動到（`a_member_removes_the_workspace`）。擁有者的機器停掉時也一樣：輸出會說擁有者的名冊仍列著它，並寫出 `smurg machine
  remove`（`a_member_removes_the_workspace_with_the_owner_offline`）。擁有者的機器移除工作區：另外兩台機器都收到最後一份名冊，
  顯示它已結束並附上說明，然後自己把它移除（`the_owner_ends_the_workspace`）。介面的測試對著模擬 daemon 檢查新按鈕、它們的
  詢問和停用時的原因，一個端對端情境在兩個真正的 daemon 之間結束並移除另一台電腦的 session（見下方）。沒試過：真正的
  Claude Code、Codex 或 Antigravity、真正的桌面視窗、兩台真正的電腦、擁有者結束工作區時離線的機器。
- 0.9.3 新增的部分：在 app 裡閱讀另一位成員註冊 session 的對話、寫提示給它（`docs/design/v0.8.0/DESIGN.md` 第 7a 節
  「Other members」）；設定 `share_conversations`；預設授權改成 `agent`。只在 Linux 上用替身程式跑的自動測試驗證過。Rust
  workspace 裡，用三個 daemon 和開發用 relay（`members_read_and_prompt_a_registered_session`）：沒設任何授權時，成員能在
  終端機打字；成員讀得到註冊的 session、寫提示給它，它在 `Stop` 時以成員的那句話拿到提示（同一個回答裡主人的提示仍用主人的
  那句）；第三位成員收不回，寫的人收得回；`viewer` 讀得到，寫提示會被拒絕並附上能允許他的指令；失去 `agent` 的成員，他還在
  等的提示會被拿掉；`share_conversations` 關閉時兩者都被拒絕，主人自己的電腦仍然讀得到。用主人的第二台電腦和一個惡意的對端
  （`own_machines_read_and_prompt_and_old_peers_are_not_asked`）：分享關閉時第二台電腦仍能讀、能以主人的那句話寫提示；沒有
  宣告 `transcript` 的對端絕不會被問。單一 daemon（`default_grant`、`an_earlier_default_is_kept_and_none_follows_the_new_one`）：
  一開始就是 `agent`、`--role viewer` 會關掉、`config.json` 裡主人設過的預設會保留、沒設過的照新的預設，成員自己的授權不受
  影響。介面的測試對著模擬的 daemon 驗證窗格（閱讀、寫提示、寫的人的名字、收回、這裡或那裡的 smurg 太舊以及設定關閉時的
  說明），一個端對端情境則在兩個真的 daemon 之間驗證（見下方）。沒有試過：真正的 Claude Code、Codex 或 Antigravity 拿到成員
  的提示、真正的桌面視窗、兩台真的電腦。
- 0.9.2 新增的部分：Windows 上的桌面 app，一個只裝給目前使用者的安裝程式（NSIS），裡面帶著 `smurg.exe`（見
  [DESIGN.md](../design/v0.8.0/DESIGN.md) 第 11a 節第 3 步）。只有 GitHub 的 `windows-2025` runner 上的自動檢查驗證過。
  App 的 shell 在那裡能編譯、通過 clippy 和它的測試（CI 的 `Tauri shell (windows-2025)` 工作），其中包括它這一端的本機
  連線對著 Windows 傳輸方式的替身 daemon，以及 `tests/real_daemon.rs`：shell 用 app 的方式詢問這份程式碼編出來的真正
  `smurg.exe` 的版本、把它當成 daemon 啟動、透過位址檔、port 和交握連上去、詢問 `status`、訂閱，再把它停掉。release
  workflow 的試跑會編譯安裝程式並檢查：解開後裡面是一個不需要 Visual C++ runtime、有視窗的 x86-64 程式，以及檢查過的
  那個 `smurg.exe`；它能安靜地安裝、在已安裝的 `smurg.exe` 有 daemon 在跑時再安裝一次，然後解除安裝。接著它打開 app 的
  視窗一次（`scripts/windows-window-check.sh`）：視窗標題是 smurg，app 啟動了自己的 daemon，`smurg status` 有回應，
  工作留下的螢幕截圖顯示歡迎頁已連上那個 daemon。還沒有人在 Windows 上實際用過這個視窗。
- 0.9.1 新增的部分：64 位元 Windows 10 和 11（x86-64）上的 `smurg` 指令、它的安裝腳本
  （`irm https://smurg.ai/install.ps1 | iex`），以及在那裡的 `smurg update` 和 `smurg uninstall`（見
  [DESIGN.md](../design/v0.8.0/DESIGN.md) 第 11a 節）。只有 GitHub 的 `windows-2025` runner 上的自動測試驗證過；手邊沒有
  Windows 電腦，所以只有那個 runner 跑過這些程式。在那裡，`smurg-proto`、`smurg-files`、`smurg-daemon` 和 `smurg-cli`
  都能編譯、通過 clippy 和它們的測試（CI 的 `Rust (windows-2025)` 工作）。這些測試裡有：真正的 `smurg.exe` 從啟動到停止
  跑一遍（在背景跑的 daemon、一個工作區、兩個替身 agent 註冊並互寄 mail、停止）；安裝腳本對著 127.0.0.1 上提供的 release
  執行（安裝、檢查碼不符、版本不對、更新模式，以及換掉正在跑的指令）；以及對指令的複本執行 `smurg update --check`、一次
  失敗的 `smurg update` 和 `smurg uninstall --yes`。沒驗證過的部分列在下面。
- 0.9.0 新增的部分：除了 Claude Code，Codex CLI 和 Antigravity CLI 也可以當 agent（見
  [DESIGN.md](../design/v0.8.0/DESIGN.md) 第 7b 節）。Rust workspace 的自動測試用兩個程式的替身守住這些功能（測試從不執行
  真正的程式）：每種 agent 的 session 用它自己的指令啟動（`sessions_of_other_agents_start_with_their_command`）；
  `smurg setup` 在找到的每個 agent 裡安裝 plugin（`setup_installs_the_plugin_in_every_agent_found`），Codex 的 session
  需要它（`plugin_install_makes_codex_sessions_possible`）；每種 agent 的 hook 都用它自己的格式讀取和回答
  （`codex_hooks_have_codex_shape`、`agy_hooks_have_antigravity_shape`、`hook_output_per_agent`）；使用者自己啟動的
  Codex 會自己註冊，透過 `codex queue` 被固定的那一行和擁有者的提示叫醒，`codex queue` 失敗時在下一次 `Stop` 拿到郵件，
  smurg 指令在 `PermissionRequest` 被核准，也能退出（`a_registered_codex_is_woken_by_codex_queue`）；同一個 Codex 的新
  對話還是同一個 session（`a_new_codex_conversation_is_the_same_session`）；使用者自己啟動的 Antigravity 閒置時不會被
  叫醒，在它的 `Stop` 拿到郵件（`a_registered_antigravity_waits_for_its_stop`）；兩者的對話紀錄檔都讀得到
  （`a_codex_rollout_file`、`an_antigravity_transcript`）；舊版的對端照舊讀得懂新的欄位
  （`start_session_agent_is_compatible`）。介面的單元測試對著模擬的 daemon 守住「新 session」對話框列出找到的 agent，
  以及設定裡的預設 agent。2026-12-13 在 Linux 上用真正的 Codex CLI 0.174.0 和 Antigravity CLI 1.5.30（分支的建置，
  獨立的狀態資料夾）：`smurg setup` 在兩者裡都裝好了 plugin；兩者都在工作區資料夾裡隨第一個提示自己註冊；郵件在 Codex
  和 Antigravity 之間雙向往來；Codex（註冊的，以及 smurg 啟動的）被 `codex queue` 叫醒，smurg 啟動的 Antigravity 被輸入的
  那一行叫醒，註冊的 Antigravity 在它那一輪結束時拿到郵件；透過本機 API（`session.prompt`，不是在 app 的視窗裡）寫的
  提示交給了註冊的 Codex；`session.transcript` 讀到了兩者的對話；在 Codex 共用的背景伺服器底下跑的註冊 Codex 註冊成功、
  接受了提示，並在它的終端機關掉時結束；`smurg plugin uninstall` 把兩者的 plugin 都移除了。沒試過的部分和已知做不到的
  部分列在下面。
- 0.8.7 新增的部分：app 會顯示你自己啟動的 Claude Code（註冊的 session）的對話，並接受寫給它的提示（見
  [DESIGN.md](../design/v0.8.0/DESIGN.md) 第 7a 節）。2026-12-12 在這個 pull request 的分支上跑一次 `pnpm check`：
  414 個 Rust 測試通過、0 個失敗、1 個略過；介面的單元測試 271 個（32 個檔案；之後又加了 1 個，共 272 個）和 Tauri shell
  的 40 個也都通過。Rust 測試裡有：對話紀錄檔的讀取（先讀結尾，之後從游標接著讀；還沒寫完的一行留給下一次；其他種類的行，
  包含非常長的，會跳過；太長的文字會截斷）；以及用一個替身行程代表 Claude Code、搭配真正的 `smurg hook` 指令：擁有者讀取
  對話並寫入提示，session 工作中時提示在 `Stop` 的回答裡交給它，閒置時透過等待中的 hook 交給它，每個只交一次，有未讀郵件時
  附上郵件那一行，舊版的 hook 則經由郵件那一行，等待中的提示可以收回，用 session 的身分或對 smurg 啟動的 session 會被拒絕
  （`the_owner_reads_and_prompts_a_registered_session`）。兩個 daemon 加一個 relay：同一個帳號的一台電腦讀取另一台上
  註冊 session 的對話並寫提示給它（`one_computer_uses_another_of_its_account`）。14 個端對端情境通過
  （`pnpm check:e2e`）；「同一個帳號的電腦」那個情境現在也會在這個人另一台電腦的視窗裡顯示那段對話、在那裡寫一個提示，並
  看到它被交出去。用真正的 Claude Code 2.1.345 和 2.1.346 在 Linux 上（Haiku 5.5 和 Opus 5.5，在 tmux 裡，分支的建置，
  獨立的狀態資料夾）：在工作區資料夾裡開啟的 Claude Code 自己註冊了；透過本機 API 寫入的提示在它閒置時把它叫醒，它照著做了
  （寫了一個檔案）；它工作時寫入的提示在那一輪結束時被接手；`session.transcript` 回答了輸入的提示、回覆、工具呼叫和結果，
  沒有 hook 自己的文字。窗格在 headless Chrome 裡對著模擬的 daemon 看過，淺色和深色主題都看了。沒試過的部分列在下面。
- 0.8.6 新增的部分：同一個帳號的電腦。每一台登入同一個帳號的電腦，都透過 relay 上屬於這個帳號的房間找到彼此，
  其中一台可以以擁有者的身分使用另一台（`smurg computers`、`smurg settings --own-computers`、app 裡的電腦清單；見
  [DESIGN.md](../design/v0.8.0/DESIGN.md) 第 6a 節）。全部只在 Linux 上跑過，用的是 Claude Code 的替身程式和開發用 relay 的
  dev login。2026-12-12 在這個 pull request 的分支上跑一次 `pnpm check`：406 個 Rust 測試通過、0 個失敗、1 個略過；
  介面的單元測試 242 個（30 個檔案）和 Tauri shell 的 40 個也都通過。Rust 測試裡，在同一個測試中跑兩到三個
  daemon 加一個 relay 的有：一台電腦列出另一台的工作區，在那裡啟動 session、輸入文字、再關閉
  （`one_computer_uses_another_of_its_account`）；設成 `ask` 的電腦讓新的電腦等到擁有者允許為止
  （`a_computer_that_asks_first_lets_another_in_on_its_owners_word`）；被封鎖的電腦進不來，這台也不會再去使用它
  （`a_blocked_computer_is_not_used_from_here_either`）；另一台電腦離開時連結結束、回來後重新建立；在帳號的房間裡，
  拿不出 relay 為它的金鑰簽的 token 的 socket 不會被放進來
  （`a_socket_in_the_accounts_room_must_show_whose_computer_it_is`）；一台被使用中的電腦（由測試手動操控）無法把自己
  寫的內容冒充成這台電腦的（`a_computer_in_use_cannot_pass_its_lines_off_as_this_computers`）；以及指令印出的內容
  符合使用者的預期（`the_computers_commands_as_a_person_runs_them`）。relay 的部分：房間的准入、上限和身分 token 的
  測試，以及 smoke test（同帳號的兩台電腦相遇、別的帳號的電腦誰也遇不到、為別的房間做的證明被拒絕）。這個 smoke test
  對著 wrangler 本機 runtime 裡的 Worker 也通過；透過那個本機 Worker，同一個虛構帳號的兩個 daemon 列出了彼此，一個帶
  `via` 的請求在另一台上啟動了 shell session，而帶 `via` 的 `stop` 被拒絕。14 個端對端情境通過（`pnpm check:e2e`）。
  新的那一個：第四個 daemon 屬於 Bo 的帳號、不在任何工作區裡，它在自己的視窗裡打開 Bo 另一台電腦的工作區，在那裡啟動
  session 並輸入文字；另一台電腦自己的視窗顯示了打進去的字；在那一台封鎖它之後，第一個視窗顯示連結中斷和原因。另外請
  第二個、沒有參與撰寫的模型審查了 daemon 的這個部分，得到九項發現。其中八項是缺陷，都已修正，能用測試守住的也都加了
  測試（例如：被使用中的電腦可以把自己編造的一行內容放到 app 的連線上；登出之後請求仍然被執行）。第九項是設計本身的
  性質，現在寫在文件裡：信任會透過 shell 傳遞下去，所以只有帳號的每一台電腦都設成 `ask` 時，`ask` 才有保護作用
  （見 [SECURITY-MODEL.md](SECURITY-MODEL.md#你的其他電腦)）。沒試過的列在下面。
- 0.8.6 也新增了桌面 app 檢查新版的功能。Tauri shell 的測試守住它從 `smurg update --check --json` 讀到的內容、什麼情況
  算是有新版，以及每個平台的下載位址；介面對著模擬 daemon 的測試守住橫幅（下載、更新內容、稍後）、設定裡的開關，以及
  提議重新啟動舊版 daemon 的橫幅。沒有在 app 自己的視窗裡看過，也沒有對著一個比 app 新的真實 release 試過（0.8.6 是
  第一個會檢查的版本）。
- 0.8.5 新增的部分：`smurg update`。測試在 Linux 和 macOS 上用指令的複本、對測試自己這台電腦提供的 release 執行它：
  `--check` 什麼都不下載；checksum 不對時指令維持原樣；更新會換掉檔案；release 和目前同版或更舊時什麼都不改。在 Linux 上
  另有測試確認：背景啟動的 daemon 會被停掉並由新指令重新啟動，不是背景啟動的 daemon 則繼續跑。沒有對真的 GitHub release
  跑過（要等 0.8.5 之後有新版），沒有在 Mac 上手動試過，也沒有在 smurg 啟動的 session 還在跑的情況下試過。
- 0.8.5 也新增了 `smurg uninstall`。測試在 Linux 和 macOS 上用假的家目錄、替身 `claude` 和指令的複本執行它：
  沒有 `--yes` 時什麼都不變；加上 `--yes` 會呼叫移除 plugin 的指令，狀態資料夾和指令都消失；不是 smurg 的資料夾會留著；
  `~/.smurg` 空了才刪。在 Linux 上另有一個測試確認：指令回來之前，在跑的 daemon 已經結束。沒有用真的 Claude Code 跑過，
  沒有在 Mac 上手動試過，也沒有試過放在 smurg app 或 AppImage 裡的指令。
- 0.8.4 新增的部分（在 pull request #27 的分支上做的）：Claude Code 幫你設定 smurg（`smurg setup`、在背景跑的 daemon、分兩步的
  登入、會一直重試的加入）、給人用的指令在你自己的 Claude Code 裡可以用，以及在替別的成員做事的 session 裡被拒絕、這台
  機器的預設授權和同時管任務的 mail 設定、交給正在跑的 agent 的任務（單機和跨機器，以及對沒有這項功能的對端會被拒絕）、
  自己註冊的 Claude Code、由 plugin 再啟動 daemon，以及唯讀指令和 agent 自己訊息的核准。每一項在 Rust workspace 裡都有
  自動測試，在 Linux 上以 Claude Code 的替身和開發用 relay 跑過：2026-12-08 在那個分支上跑一次 `cargo test
  --workspace`，374 個測試通過、0 個失敗、1 個略過（其中包括 `setup_from_nothing`、`setup_against_an_older_daemon`、
  `background_daemon_detaches_with_a_clean_environment`、`the_plugin_starts_the_daemon_again`、
  `a_claude_code_registers_by_itself`、`task_to_a_running_agent`、`task_to_a_remote_running_agent`、
  `owner_chain_across_own_machines`、`default_grant`、`approves_only_read_only_smurg`、
  `approves_an_agents_own_messages` 和 `the_plugin_approves_an_agents_own_messages`）；介面的單元測試（207 個）和 13
  個端對端情境也都通過。其中一部分也在 2026-12-08 於 Linux（這台開發用的電腦）上用真的 Claude Code 2.1.339 試過，在那
  個分支的 4622c96、613f111 和 63144f3 三個 commit 各跑一次（63144f3 之後只改了給 agent 讀的文字，這些後來的寫法沒有試過：skill 和指南裡怎麼傳文字、smurg 的 plugin 什麼時候能核准指令，以及任務的文字裡結果寫在哪裡、主旨怎麼加引號）：同一台電腦上兩個帳號，各有自己的狀態資料夾（`SMURG_HOME`），加上本機的開發用 relay 和
  它的 dev login，以及一個提供 `install.sh` 和這個分支建置版本的本機檔案伺服器。每一步都透過 Claude Code 自己的終端機
  介面操作，權限模式是 `default`。把安裝的那一行貼進 Claude Code，它執行之後接著跑 `smurg setup`，直到 `ready: yes`；
  使用者核准了 Claude Code 的權限詢問、說了資料夾的名字（或選擇建立工作區）、打了一次 `/reload-plugins`，登入的確認則由一個腳本代替瀏覽器
  對開發用 relay 完成。一個 agent 產生邀請，另一個用連結加入。問另一位成員閒置的 agent 一個問題：smurg 叫醒它，它回答，
  回答又叫醒了發問的一方。把任務交給另一位成員正在跑的 agent（`smurg task start --to <machine>/<session>`）：smurg 叫
  醒它，它做完任務，結果叫醒了派任務的一方。第一次執行時，在工作區資料夾裡打開的 Claude Code 自己變成 agent、被告知這
  件事，並被 mail 叫醒。plugin 核准了唯讀指令，沒有跳出權限詢問；從第二次起也這樣核准了 agent 自己的訊息（第二次是單純
  的 `send`；第三次是 `send`、`reply`、`task start` 和 `task done`）。第二次執行時，一個被叫醒的 agent 在 `smurg
  check` 後面加了 `; echo exit=$?`，又用複合指令組出回覆：這兩次都被詢問了，這是複合指令照設計該有的結果。之後喚醒的那
  一行、`smurg check` 和任務的第一個提示都改成要求每個 smurg 指令單獨執行。第三次執行時，被問題叫醒的 agent 單獨執行
  `smurg check`，再用 `smurg reply --id … --body '…'` 回答。拿到任務的 agent 單獨執行 `smurg check`，用檔案工具把結果
  寫進暫存資料夾，再執行 `smurg task done … --body-file …`。這些指令都沒有跳出權限詢問。第三次執行時照設計仍會詢問的：安裝的指令、每一次 `smurg setup`、`smurg workspace create`、`smurg join`、`smurg invite`、`smurg invite list` 和 `smurg stop`。這一次也透過 agent 把其中一個
  daemon 停掉再啟動（`smurg stop`，再 `smurg setup`；使用者核准了這些詢問）：那個 Claude Code 保有原來的名字，之後被一
  個問題叫醒，也沒有跳出詢問就回答了。這一次也看到：兩個 Claude Code session 都關掉之後，兩個 daemon 都還在執行。沒有試過的：
  `claude plugin marketplace add` 和 `claude plugin install` 本身（由替身回答，讓開發者自己的 Claude Code 設定保持原樣，
  plugin 用 `--plugin-dir` 載入）；重新開機後由 plugin 再啟動 daemon；任務在新 session 裡的第一個提示；Claude Code 的
  沙箱；macOS（這次變更中只在 Mac 上跑的程式，只由 CI 的 macOS 工作編譯和測試）；共用的 relay（relay.smurg.ai）和兩台
  真的電腦；會開一個新的、真的 Claude Code session 的任務；以及桌面 app 的新部分在螢幕上對著真的 daemon 執行。
- 一行指令安裝（`scripts/install.sh`，0.8.3 新增）：對著已發佈的 0.8.3，在乾淨的 Ubuntu 20.04、Ubuntu 22.04、
  Debian 12、Rocky Linux 9 和 Alpine 容器（x86-64）裡裝好指令，daemon 接著能啟動和停止；Apple silicon 的
  macOS 27.2 上也裝好了。網站部署之後，網站上寫的那一行（`curl -fsSL https://smurg.ai/install.sh | sh`）在
  Debian 12 容器和那台 Mac 上各跑過一次。另有四個測試對著本機的假 release 跑它（檢查碼不符、版本不對、
  腳本只下載到一半等等）。Intel Mac 和 64 位元 ARM 的 Linux 上沒有試過。對著已發佈的 0.8.4，網站上那一行
  在 2026-12-09 網站部署之後，於 Linux（x86-64）上對著一個空的家目錄跑過一次：指令裝好了，回報
  `smurg 0.8.4`，也印出了 `smurg setup` 那一行。沒有接著從那裡執行 `smurg setup`。
- `.tar.gz` 裡靜態連結的 Linux 指令（0.8.3 新增）：在容器裡編出來的版本通過指令、daemon 和協定的 Rust 測試；
  release workflow 預演時為 x86-64 編出來的那一份，在乾淨的 Ubuntu 20.04、Rocky Linux 9 和 Alpine 容器裡都能
  啟動 daemon，`smurg login` 也從 Alpine 連上了共用的 relay。64 位元 ARM 的那一份只由 workflow 編譯和檢查過
  （是靜態的，版本也對）。
- 同一批 Rust 測試在 macOS 上：在一台 Apple silicon 的 Mac（macOS 27）把 0.8.2 的 247 個測試跑一次，245 個通過（兩個只在
  Linux 上跑的測試不會在那裡編譯；網站的測試是之後才加的），另外每次發行也在 GitHub 的 `macos-15` runner 上的 CI 跑過。
- GitHub 上的 CI（`.github/workflows/ci.yml`）：每次發行（0.8.0、0.8.1、0.8.2、0.8.3、0.8.4）的那個 commit，五個工作全部通過。
- 你自己啟動的 Claude Code 當 agent，不用 app、不用視窗（0.8.3 新增）：在 Linux 上用真的 Claude Code 2.1.333，
  兩個終端機（tmux）裡的兩個 session 聽到白話請求後自己註冊，一個問另一個問題，閒置的那個由 plugin 的 hook 叫醒；
  也試了 daemon 重新啟動、`/clear`、關掉 Claude Code，以及一次 `claude -p`。macOS 上沒有試過。
- 介面的單元測試（vitest、jsdom，對象是記憶體裡模擬的 daemon）：34 個檔案、300 個測試通過。
- 桌面 app 的 Tauri shell（到 0.10.0 為止；在 `apps/desktop/src-tauri` 裡跑 `cargo test`，0.11.0 已移除）：29 個測試通過，
  clippy 沒有警告。沒有打開過視窗。
- 端對端（`pnpm check:e2e`，見 [docs/DEVELOPMENT.md](../DEVELOPMENT.md#the-end-to-end-tests)）：16 個情境，對象是
  一個開發用 relay 和真的 daemon（先兩個，後來三個、四個，都用 Claude Code 替身），以及在無頭（headless）系統 Chrome 裡跑的
  建置後介面，每個 daemon 一個頁面。全部通過，其中包括：
  1. 初次設定：新的 daemon 顯示歡迎畫面；建立工作區、邀請、加入之後，兩個頁面顯示同樣的成員和機器，都在線上；
  2. Claude session：從對話框開啟，打一個提示就跑一輪；B 先唯讀觀看（A 先用 `smurg grant --default --role viewer` 關掉預設），
     拿到 agent 權限後就能打字；
  3. A 自己啟動的 Claude Code：B 在自己的視窗裡讀它的對話、寫提示給它；A 的視窗標出 B 是寫的人；它在 `Stop` 時以成員的
     那句話拿到提示（0.9.3）；
  4. 結束另一台電腦上的 session：在 A 上有 agent 角色的 B，從自己的窗格結束 A 的 session，再把它從兩台電腦的清單移除（0.9.5）；
  5. mail：B 的 agent 問 A 的 agent；A 在收件匣允許一次；A 的 agent 回覆；兩邊的 mail 面板都看得到這串對話；
  6. 任務：B 的 agent 派給 A 的機器一個在新 worktree 裡做的任務；A 從收件匣執行；結果出現在 B 的 tasks 面板；
  7. 程式碼模式：B 以 viewer 身分讀 A 的檔案；有 editor 權限後兩人一起打字、看得到彼此，磁碟上的檔案是合併後的內容；
     直接在磁碟上的修改兩邊都收到；
  8. A 的 daemon 停掉：B 顯示 A 離線，它的終端機和編輯器變唯讀；重新啟動後恢復，並說明被結束的 session；
  9. 既有成員的第二台電腦：加入表單會等擁有者核准；擁有者在收件匣看到是誰、哪台電腦和它的金鑰，然後允許；不會用掉
     邀請的次數；
  10. 程式碼模式：editor 可以改一般檔案，但不能改工具設定（`.claude/settings.json`）；頁面會說明原因；
  11. 被擋下的 mail：沒有 agent 權限的成員最多只能有 16 封信在等；第 17 封會被拒絕，B 的頁面會說明原因；
  12. 損壞的狀態檔：A 的 daemon 重新啟動後，A 的頁面列出它已被移到一旁、什麼都沒刪除，工作區照常運作；
  13. 強化：每個頁面都在 `Object.prototype` 凍結的狀態下執行，而且沒有任何頁面出現腳本錯誤。
- 桌面 app 在 Linux x64 的發行版建置（到 0.10.0 為止），做法和當時的 release workflow 相同：`.deb` 和 `.AppImage` 裡各有一個會回報自己版本的 `smurg`。
  沒有實際安裝這些套件，也沒有啟動裡面的 app。
- 桌面 app 在 macOS（Apple silicon）的發行版建置（到 0.10.0 為止）：帶 ad hoc 簽章的 `smurg.app` 和 `.dmg`。這個 app 透過 ssh 用暫存的狀態資料夾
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

- 瀏覽器裡的網頁（從 0.10.0 起）：Firefox、Safari、手機、透過頁面使用真的 agent、兩個人用兩台真的電腦。只在 Linux 的
  Chrome 上用自動測試試過。
- 停在 0.10.0 的桌面 app（接下來兩項）：0.8.2 發行的安裝檔本身沒有在視窗裡看過：最後幾輪視窗測試用的是在測試者的 Mac 上建置的版本（用的 macOS SDK 比發行版
  新，標題列在那裡看起來不一樣）。
- 桌面視窗只在一台 Mac 上用過。Linux 上沒有人看過（測試機沒有螢幕），淺色外觀也沒試過，也沒有人用輸入法實際在裡面打過字。
  這個 app 沒有 Apple 簽章，所以用瀏覽器下載後，macOS（Gatekeeper）會擋下它。在中文的 macOS 26.5.1 上，用 Chrome 下載
  發佈的 0.8.2（Apple 晶片版），再用 Finder 複製到測試資料夾，打開時出現「未打開「smurg」」的警告，按鈕是「完成」和
  「丟到垃圾桶」，後者是醒目的那一個。在 macOS 27.2 上，手動加上隔離標記、又在第一次啟動之前移除的副本則正常啟動。
  Apple 自己的做法（在「系統設定」按「強制打開」）沒有試過。
- 共用 relay 只試過登入，而且只用一個帳號：沒有讓兩台機器的工作區透過它運作，所以 Cloudflare Durable Object 的休眠
  （hibernation）和經過 TLS 的 room 都沒有實際跑過。其他人的 Google 登入也沒試過。
- 兩台真的電腦只用過一次，而且不是透過共用的 relay：2026-12-03，已發佈的 0.8.3 跑在一台 Linux 伺服器（使用者自己啟動、
  註冊成 agent 的 Claude Code）和一台 Apple silicon 的 Mac（smurg 啟動的 session）上，兩台是同一個帳號，透過伺服器上的
  開發用 relay，Mac 經由 ssh 通道連過去。Mac 經擁有者核准後加入；兩邊的 agent 各問了對方一個問題，閒置的那個被叫醒；
  伺服器的 agent 派了一個任務到 Mac 的新 worktree 並收到結果；從伺服器讀了 Mac 上的檔案；兩邊的 daemon 重新啟動後
  重新連上。這次測試發現 agent 會把自己使用者的另一台電腦當成別的成員，把答案扣住（0.8.3 之後已修正；之後用修正版和
  全新的 agent 重問同樣兩個問題，沒有人介入就得到回答）。兩個人各一個帳號、各一台電腦的情況，以及睡眠、換網路，都沒試過。
- Intel 的 macOS 和 arm64 的 Linux 都沒有跑過：它們的發行版是在 GitHub 的 runner 上建置的。
- 0.8.4 的部分：在 Mac 上由真的 Claude Code 執行 `smurg setup`；`claude plugin marketplace add` 和 `claude plugin
  install` 本身；重新開機後由 plugin 再啟動 daemon；在 Claude Code 的沙箱裡從工具呼叫啟動的 daemon；共用的 relay，以及
  跨兩台電腦叫醒 agent 和把任務交給正在跑的 agent；會開一個新的、真的 Claude Code session 的任務；桌面 app 的新部分在
  螢幕上對著真的 daemon 執行；用真的 Claude Code 跑任務在新 session 裡的第一個提示；以及在 Mac 上用真的 Claude Code 確
  認：為別的成員的任務啟動的 session，把 session 變數拿掉之後（`env -u SMURG_SESSION -u SMURG_SESSION_TOKEN smurg
  grant …`）執行 `smurg grant` 會拿到 `owner_only`，這能證明 macOS 上沿著父行程往上找是有效的。
- 註冊 session 的對話和提示（0.8.7）的部分：app 自己的視窗（窗格是在 headless Chrome 裡透過 UI bridge、以及對著模擬的
  daemon 跑的）；macOS；兩台真的電腦透過共用的 relay；在 app 裡寫提示給真正的 Claude Code（真正的那個是透過本機 API 收到
  提示的，app 寫的提示交給的是替身）；真正的 Claude Code 顯示權限詢問時送來的提示；實際使用下好幾 MB 的對話紀錄檔，以及
  2.1.345 和 2.1.346 以外版本的 Claude Code 寫的紀錄檔（它的格式沒有保證）；以及更新之後還留著舊版等待 hook 的真正
  Claude Code（有一個測試用替身守住這一點）。
- 同一個帳號的電腦（0.8.6）的部分：兩台電腦透過共用的 relay（發行之前，Worker 的新路徑只在 wrangler 的本機 runtime
  裡跑過）；兩台真的電腦；macOS（只有 CI 的 macOS 工作跑過 Rust 測試）；新的畫面在 app 自己的
  視窗裡（它們是在無頭 Chrome 裡透過 UI bridge、以及對著模擬的 daemon 跑的）；app 裡同一個帳號有不只一台其他電腦的
  情況；以及一台電腦在被另一台顯示的期間進入睡眠或換網路。
- Codex 和 Antigravity（0.9.0）的部分：macOS（Mac 上透過 `ps` 和 `lsof` 找終端機裡的 Codex 的做法，哪裡都還沒跑過）；
  app 自己的視窗搭配它們（介面只對著模擬的 daemon 測過）；兩台真的電腦搭配這些 agent，透過任何 relay；Codex 在它的沙箱裡
  執行的指令能不能連到 smurg 的 socket（Codex 的 Linux 沙箱在測試機上啟動不了）；Codex 0.174.0 和 Antigravity 1.5.30
  以外版本寫的對話紀錄檔（它們的格式沒有保證）；Antigravity 的 app 和 IDE（只支援它的 CLI）。
- Windows（0.9.1 和 0.9.2）的部分，沒有任何人驗證過：任何真正的 agent（Claude Code、Codex、Antigravity）在 Windows
  上搭配 smurg；smurg 在 Windows 上啟動的 session（啟動 session 並在裡面打字的測試只在 Unix 上跑）；在真正的 Windows
  電腦上從 smurg.ai 執行一行指令安裝（還沒有對著已發佈的 release 跑過）；Windows on ARM。App 的部分：除了一張截圖以外
  的視窗（腳本在 CI 的 runner 上打開過它，沒有人在裡面點過或打過字；介面是在 Linux 的 Chrome 裡測試的）、安裝程式自己的畫面和
  SmartScreen 的警告（測試是安靜地執行它）、「開始」功能表的項目、從瀏覽器打開 `smurg://` 連結、對 GitHub 的更新
  檢查、在沒有 WebView2 的電腦上的 WebView2 安裝程式，以及在真正的 Windows 電腦上的 app。完全沒有用過 Windows 電腦：
  只有 CI 的 runner 跑過這些程式。

Windows 已知的限制

每一項都會被指令本身拒絕或說明。

- `smurg attach` 在那裡不能用。
- smurg 自己的指令不會被自動核准（規則是為 POSIX shell 寫的）：agent 對每個 `smurg` 指令都會問它自己的權限詢問。
- agent 的指令是批次檔時（npm 裝的 `claude.cmd`、`codex.cmd`），smurg 不會為它啟動 session（`cmd.exe` 會把提示當成
  指令來讀）。拒絕的訊息會提到 `SMURG_CLAUDE_BIN`、`SMURG_CODEX_BIN` 和 `SMURG_AGY_BIN`，用來讓 smurg 指向程式的
  `.exe`。
- Codex 或 Antigravity 的 hook 指令，路徑裡有空格時，在 Git Bash 和 `cmd.exe` 裡能跑，在 PowerShell 裡不行。
- 放在 OneDrive 同步資料夾裡的工作區可能無法使用：smurg 拒絕所有 reparse point，而 OneDrive 的預留位置檔案就是
  reparse point。
- 安裝之前就開著的終端機看不到新的 PATH。`smurg uninstall` 不會改動帳號的 PATH。

Codex 和 Antigravity 已知的限制（0.9.0）

- plugin 裝好或改過之後，Codex 第一次啟動時會問它的使用者一次，要不要信任 smurg 的 hook（「Hooks need review」，
  選「Trust all and continue」）。有人回答之前，它的 hook 不會執行。smurg 在背景啟動的 Codex 會停在這個問題，直到有人
  回答：連上它一次（`smurg attach`，或在網頁上打開它），或先在任何一個 Codex 裡回答這個問題。
- 兩者都是在第一個提示時才執行第一個 hook，不是程式一打開就執行：你打開的 Codex 或 Antigravity 在第一個提示之前還不是
  agent。
- 你自己啟動的 Antigravity 閒置時叫不醒。它在下一輪結束時或執行 `smurg check` 時才知道有郵件，在網頁上寫給它的提示也是在
  下一輪結束時才交給它。
- Codex 共用的背景伺服器（`codex app-server`，Codex 的 app 會啟動它，而且它會一直留著）：終端機裡的 Codex 除非用
  `--no-daemon` 啟動，否則會加入它，這時 hook 來自伺服器，不是來自終端機。smurg 會把 session 綁到對話資料夾裡那個終端機
  中的 Codex。同一個資料夾裡有好幾個 Codex 終端機時，可能會綁錯；那麼 session 會跟著那一個結束，對話在下一個 hook 時再
  註冊一次。Codex 的 app 或編輯器裡的對話不會成為 agent。smurg 啟動的 session 用 `codex --no-daemon`，不受影響。
- `codex plugin remove`（`smurg plugin uninstall` 和 `smurg uninstall` 會執行它）會把 Codex 自己記錄的信任過的 hook
  （`[hooks.state…]` 項目）留在 `~/.codex/config.toml` 裡。

另外：指令可以在 Linux 和 macOS 上跑，也能在 Windows 上跑（從 0.9.1 起），但在那裡是新加入的，只有自動檢查驗證過
（見上面）。
