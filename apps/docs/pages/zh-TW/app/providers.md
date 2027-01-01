---
title: Providers
description: Kano Proxy 的 Providers 頁面：連接訂閱帳號、自訂端點與本機模型，看懂帳號狀態與用量區間，調整帳號池的順序，以及從請求移除 fast mode 或 Claude Code 那一行。
---

# Providers

Providers 是連接帳號和端點的地方，負責回應你的請求。你能呼叫的每一個模型，都來自這裡接上的東西。

可以接三種：

- **訂閱帳號**：Claude Code、Codex、Grok、Antigravity、OpenCode Go。登入你已經在付費的訂閱。
- **自訂端點**：任何你有金鑰的 OpenAI 或 Anthropic 相容 API。
- **CLI 供應商**：跑在你自己電腦上的模型伺服器，透過 `kano-proxy` CLI 接進來。

## 頁面上有什麼

### 頁首

- 分頁可以只看其中一區：**All**、每個訂閱供應商各一個分頁、**Custom**、**CLI**。**All** 會把所有區塊依序列出。分頁上的數字是該區有幾列；**All** 要等每一區都載入後才顯示總數。
- 重新整理按鈕會重新載入每一區，並向每個帳號取得最新用量。不按的話，頁面開著時每 2 分鐘自動更新一次用量。

### 訂閱帳號

每個供應商一張卡，每個帳號一列。同一個供應商的帳號組成一個帳號池：該供應商的請求會送到第一個可用的帳號，它接不了就往下一個。完整規則見[請求如何分配](/zh-TW/reference/routing)。

每一列顯示：

- **帳號名稱**：供應商回報的 email 或使用者名稱，或是你在 **Edit account** 取的名字。改過名的帳號，底下仍會顯示供應商那邊的身分。
- **Primary**：帳號池順序中的第一個。它被限制或暫停時仍保留這個標記，讓你看得出流量已經離開它。
- **方案**：例如 `Pro plan`，供應商有回報時才顯示。Claude 用的是 Anthropic 從 2026 年 10 月 30 日起的名稱：原本的 Max 5x 顯示為 `Max plan`，原本的 Max 20x 顯示為 `Ultra plan`。
- **狀態**：圓點旁一定附文字。

| 狀態 | 意思 |
|------|------|
| **Active** | 這個供應商的下一個請求會送到這裡。 |
| **Standby** | 可以用。上面的帳號接不了時才輪到它。 |
| **Limit reached** | 有一個用量區間到了 100%。在該區間重置前都會跳過它。 |
| **Paused** | 供應商最近拒絕了一個請求，例如觸發速率限制。暫停結束前都會跳過它。 |
| **Sign-in expired** | 儲存的登入憑證已經失效。這個狀態會一直顯示到有請求重新成功通過這個帳號，或你重新登入為止；Kano Proxy 每五分鐘重試一次，兩次重試之間也不會變回正常。如果是你自己的帳號，狀態旁會出現 **Sign in again**。別人分享給你的帳號就算登入失效，也不會顯示這個狀態，只有擁有者看得到，也只有擁有者能重新登入。 |
| **Active · no Fable** | 只有 Claude Code 會出現。下一個請求會送到這裡，但它現在接不了 Fable 的請求：席位沒有 Fable，或 **Fable** 用量條滿了。 |
| **Active · Fable** | 只有 Claude Code 會出現。Fable 的請求會送到這裡，因為上面那個帳號不能用 Fable。 |
| **Needs attention** | 伺服器回報了這個版本的頁面還不認得的狀態。 |

- **On credits**：狀態旁的標記。Codex 帳號只靠付費點數才接得了請求時，就會顯示它。
- **Sign-in ends in …**：你自己的帳號狀態旁的標記，旁邊附 **Sign in again**。帳號在標記顯示的時間之前還能用；滑鼠移到標記上可以看到確切時間。在那之前重新登入，請求就不會中斷。Claude Code 的帳號會在登入到期前七天出現這個標記，因為 Claude 在你登入時就會告知到期日。另外，不管哪個供應商，只要供應商拒絕更新一個目前還能用的登入，也會出現：Claude Code 最多提早四小時，Grok 一小時，其他最多五分鐘。在 Kano Proxy 開始記錄這個日期之前登入的 Claude Code 帳號，要重新登入一次之後才會有七天的提示。
- **Couldn't read usage**：上一次讀取用量失敗時，狀態旁會出現這段簡短提示。滑鼠移到上面可以看到供應商回傳的錯誤。用量條保留最後一次讀到的數值。分享給你的帳號、**Sign-in expired** 的帳號，以及不影響請求的讀取錯誤（例如讀取用量本身被限流），都不會顯示這段提示。
- **用量條**：供應商回報幾個用量區間就有幾條，例如 **5h** 和 **Week**，各自顯示已用百分比和重置時間。通過驗證的 Claude Ultra 帳號沒有 5 小時限制，所以只有週額度的用量條。Antigravity 依序是 **Gemini 5h**、**Gemini Week**，Google AI Pro 方案接著是 Gemini 4 Argon 專屬的週額度 **Argon Week**，最後是 **Other 5h**、**Other Week**。這幾條各對應一組模型。某一條滿了，只會擋下那一組的模型，帳號狀態不會改變。沒有組名的用量條（例如 **Week**）涵蓋所有模型，滿了會讓這一列變成 **Limit reached**。剛加入的帳號在用過之前沒有用量條。**Sign-in expired** 的帳號，用量條會變淡，顯示的是最後一次讀到的用量。
- **Today's pace**：一天以上的用量條（例如 **Week**）上會有一條細線，標出這段區間平均分著用，到今天結束時該用到哪裡。例如一週的第 4 天，線在 57%。重置時間後面也會寫出同一個數字，例如 **Today's pace 57%**。用量條超過那條線，就是用得比平均快。這條線只是參考，不會改變用量條的顏色、帳號狀態，也不影響請求由哪個帳號處理。5h 用量條、Grok 的 **Week** 和 OpenCode Go 的 **Month** 沒有這條線。滑鼠移到用量條上（手機上點一下）會出現說明。每個帳號的一天從它自己的用量重置時間開始算，所以重置前最後 24 小時，線會在 100%。在 **Settings › General › Usage pace** 可以關掉這條線、改成只把一週分給平日（週末時線會停在週五的位置），或不用 **Reset time**，改成每天固定從某個整點開始。這些設定只存在這個瀏覽器。
- **Credits**：Codex 或 Antigravity 回報點數餘額時，用量條下方會多一列，例如 `1,500 left` 或 `Unlimited`。Codex 帳號有點數但沒有回報餘額時，顯示 `Available`。餘額沒有總量，所以不畫成用量條。

### Custom endpoints

每個自訂端點一列：名稱、格式（**OpenAI** 或 **Anthropic**）、模型 id 使用的 **Model prefix**（例如 `mygw/*`）、base URL（**Endpoint**）、遮罩過的金鑰（**Key**），以及狀態 **Active** 或 **Paused**。OpenAI 格式的端點若將 Token 計算設為 **URL** 或 **Off**，會多一行 **Token count**；預設的 **Estimate** 模式不額外佔行。自訂端點沒有用量區間可以顯示。

### CLI providers

每個從 CLI 註冊的本機模型伺服器一列：名稱和前綴、格式、**Connected** 或 **Offline**、上次回報的模型數，以及從哪一台裝置註冊。這裡沒有新增按鈕，伺服器要從終端機註冊，見[本機模型](/zh-TW/cli/local-models)。

[團隊](/zh-TW/app/team)分享給你的 CLI 供應商排在你自己的後面，標著 **Shared by** 和分享者的名字。請求會在分享者的電腦上執行，所以只有顯示 **Connected** 時能用。這些列不顯示裝置，也沒有任何操作，只有擁有者能修改。

### 分享給團隊

你已經分享給團隊的帳號、自訂端點和 CLI 供應商，標籤下方都有一個 **Sharing with** 開關，後面接著團隊名稱。想暫時自己用就關掉，團隊可以再用時再打開。關閉期間，這一行會顯示 **Off since** 和日期。要把東西加進團隊或移出團隊，請到 Team 頁面，不是在這裡。

### 編輯模式

平常每一列只顯示身分和用量，唯一的例外是你自己的帳號登入失效或即將失效時出現的 **Sign in again**。在編輯模式下，你自己的每個帳號都會顯示它。要修改其他東西，先按該區標題列的鉛筆（**Edit Claude Code**、**Edit Custom endpoints**、**Edit CLI providers** 等）。該區至少有一列時才會出現鉛筆。按下後，該區每一列的操作按鈕會一起出現。再按一次（這時變成打勾按鈕）就收起來。編輯模式開著時，加號按鈕會隱藏。

編輯模式只會多出每一列的操作按鈕，卡片高度不變。你自己的每個帳號，列上的鉛筆（**Edit**）會打開 **Edit account**，裡面是帳號名稱和它的勾選項，說明見[轉送前的修改](#轉送前的修改)。自訂端點和 CLI 供應商的勾選項在它們自己的 **Edit** 對話框。同一個供應商的帳號一律依順序使用，規則見[請求如何分配](/zh-TW/reference/routing)。

### 轉送前的修改

這些勾選項會改變 Kano Proxy 轉送給帳號的內容，每個帳號最多三個，預設都不勾選。每個帳號各自設定，所以兩個 Claude Code 帳號可以勾得不一樣。改完在對話框按 **Save changes** 才會儲存。

**Remove fast mode** 讓請求以標準速度送出。Claude 的 fast mode 一律以額外用量點數（usage credits）計費，方案額度還有剩也一樣。Codex 的 fast mode 會更快耗掉方案額度。

**Hide Claude Code identity** 會從 system prompt 拿掉 Claude Code 的身分宣告 `You are Claude Code, Anthropic's official CLI for Claude.`。Claude Agent SDK 用的兩種寫法也會一起拿掉：`You are Claude Code, Anthropic's official CLI for Claude, running within the Claude Agent SDK.` 和 `You are a Claude agent, built on Anthropic's Claude Agent SDK.`。Claude Code 每個請求都會帶這一行。它透過 Kano Proxy 呼叫其他供應商的模型時，這一行也會送到那個供應商，所以每個帳號都有這個勾選項。如果是 Claude Code 帳號，Kano Proxy 也不會再自己補上這一行。少了它，Claude 可能拒絕請求，或改用額外用量點數計費。這個勾選項也會拿掉告訴上游「請求來自 Claude Code」的兩個標記：Claude Code 2.1.319 放在 system prompt 最前面的 `x-anthropic-billing-header` 區塊，以及自訂 Anthropic 端點上的 `claude-code-20250219` beta。Anthropic 依這些標記認定 Claude Code 用量：在只有免費 Console 點數的自訂 Anthropic 端點上，勾了才能讓 Claude Code 花那些點數。在 Antigravity 帳號上，這個勾選項還會改寫 system prompt 裡會讓 Google 誤回 `429` 的幾個句子，意思不變。

**Keep prompt cache for 1 hour** 讓請求裡每個 prompt cache 都保留一小時。Claude Code 每個請求自己決定 cache 留多久，常常只用預設的 5 分鐘。對話停超過 5 分鐘，整段歷史就得重新付費寫進 cache。勾選後，client 標記的每個 cache 都改成保留 1 小時送出，client 沒標記的地方，Kano Proxy 不會自己加。用 OpenAI 格式送進來的請求本身沒有 cache 標記，由 Kano Proxy 代為放置，勾選後這些也會保留 1 小時。自訂端點如果不支援 1 小時的 cache，勾選後可能會拒絕請求。寫入 1 小時的 cache 是一般輸入價格的 2 倍，5 分鐘的是 1.25 倍，讀取價格一樣。常停超過 5 分鐘就划算，一次性的請求反而會比較貴。Codex 沒有這個勾選項：用 ChatGPT 登入時，Codex 的 cache 本來就不會過期。

勾選項在編輯模式下的位置：

- **Claude Code** 帳號：三個都有，在該帳號 **Edit account** 對話框的 **Requests**（編輯模式下按該列的鉛筆）。
- **Codex** 和 **OpenCode Go** 帳號：**Remove fast mode** 和 **Hide Claude Code identity**，位置一樣。
- **Grok** 和 **Antigravity** 帳號：只有 **Hide Claude Code identity**，位置一樣。Kano Proxy 本來就不會把 fast mode 送給這兩個供應商。
- 每個自訂端點：**Remove fast mode**、**Hide Claude Code identity**、**Keep prompt cache for 1 hour**（僅 Anthropic 格式），以及 **Custom request fields (JSON)**，在端點的 **Edit** 對話框 **Request** 分頁。
- 每個 CLI 供應商：跟自訂端點一樣，在該供應商的 **Edit** 對話框。

勾選後會出現標記：**Fast mode removed**、**Claude Code identity hidden** 或 **Cache kept 1 hour**；有儲存自訂請求欄位的自訂端點或 CLI 供應商會顯示 **Custom request fields**。訂閱帳號顯示在該列的狀態和方案後面，自訂端點顯示在名稱下方的狀態和格式旁，CLI 供應商顯示在前綴和格式旁。不管編輯模式開著還是關著，標記都會一直顯示。

每個帳號只套用自己的設定。請求換到帳號池的下一個帳號，或[群組](/zh-TW/app/groups)從一個供應商備援到另一個時，下一個帳號套用它自己的設定。套用之後，供應商的回應可能不一樣，也可能直接拒絕請求。

分享給你的帳號只看擁有者的設定。那一列會顯示擁有者的標記（有設自訂請求欄位時只顯示 **Custom request fields** 標記，不會公開 JSON 內容），沒有編輯控制項：只有擁有者能在自己的 Providers 頁面修改。

### 自訂請求欄位 {#request-body-fields}

自訂端點和 CLI 供應商（OpenAI 與 Anthropic 格式皆支援）在 **Edit** 對話框的 **Request** 分頁都有 **Custom request fields (JSON)** 編輯框，可在送出生成請求前把任意頂層 JSON 欄位合併進去——適合用來傳遞各供應商的延伸參數（例如 prompt cache 保留時間、路由提示或 chat template 設定）。留空即停用，不更動原請求。

#### 格式與合併規則

- **合法的 JSON 物件**，序列化後上限 16 KiB。值可以是任何 JSON 型別（字串、數字、布林、`null`、巢狀物件或陣列）。輸入 `{}` 視為清除。
- **最後合併、頂層覆寫**：在 Kano Proxy 完成格式轉換與上述勾選項後、送出上游 HTTP 請求前的最後一步，將頂層欄位寫入請求 body。若原請求已有同名欄位，以這裡的值覆寫（`null` 會原樣送出，不會當成刪除）。
- **不擋欄位名、不靜默重試**：Kano Proxy 不限制你能寫哪些欄位，遇到上游回 `400` 也不會偷偷拿掉重試，讓你第一時間知道端點或模型不支援。若同一供應商只有部分模型支援某欄位，請另建一個自訂端點分開設定。
- **僅套用於生成請求**：套用於 `/chat/completions` 與 `/v1/messages`（涵蓋從 `/anthropic`、`/openai/v1/chat/completions`、`/openai/v1/responses` 進來或轉換後的請求）。不套用於 `count_tokens` 或語音轉錄。

#### 模板變數

JSON 物件裡任何位置的字串——獨立值、內嵌在較長字串裡、或巢狀物件與陣列裡——都可以使用模板變數。不會掃描或改動客戶端原本的對話內容。

| 變數 | 說明 | 請求沒有該值時 |
| --- | --- | --- |
| `{{session_id}}` | 從該請求取得的穩定對話識別碼（OpenAI / Responses 請求取 `prompt_cache_key`，Anthropic 請求如 Claude Code 取 `metadata.user_id`）。正規化為最多 64 字元：Claude Code 的 `_session_<uuid>` 結尾會抽出 36 字元 UUID；其他 ≤ 64 字元的字串原樣保留；更長的字串改取確定性的 64 字元 SHA-256 hex。 | 包含 `{{session_id}}` 的字串會連同其物件欄位（或陣列元素）一起略過，不會送出空字串或字面上的佔位符。原本非空的巢狀物件或陣列若因此被清空，也會一併略過；原本明確寫出的 `{}` 或 `[]` 則保留。 |

#### 範例

在 OpenAI 相容端點（例如 Venice）延長 prompt cache 保留時間，並把 Claude Code 的對話識別碼帶入 `prompt_cache_key`：

```json
{
  "prompt_cache_key": "{{session_id}}",
  "prompt_cache_retention": "24h"
}
```

同時設定快取與巢狀的供應商參數（並示範內嵌前綴）：

```json
{
  "prompt_cache_key": "cc-{{session_id}}",
  "prompt_cache_retention": "24h",
  "venice_parameters": {
    "include_venice_system_prompt": false
  }
}
```

## 常見操作

### 連接訂閱帳號

1. 在該供應商的卡片上按加號（**Add account**）。對話框最上面有一段簡短提醒：在供應商自己的 app 以外使用訂閱帳號，可能違反它的條款。提醒裡的 **Risks and terms** 連到[風險與條款](/zh-TW/guide/risks)。
2. 按 **Continue**。供應商自己的登入頁會在新分頁打開。如果被瀏覽器擋下，按 **Open sign-in page**。完成登入或關掉對話框時，那個分頁會一起關閉。Claude Code 的頁面不允許這樣做，要自己關。
3. 依對話框對該供應商的說明完成登入：
   - **Claude Code**：同意授權，複製拿到的授權碼，貼回對話框，再按 **Finish**。
   - **Codex**、**Grok** 和 **OpenCode Go**：在打開的頁面輸入對話框顯示的代碼，然後同意。對話框過幾秒會自己偵測到；按 **I've approved it** 可以立刻檢查。
   - **Antigravity**：同意授權。Google 接著會把你導到一個打不開的 `localhost` 網址，這是正常的。從瀏覽器網址列複製這個網址，貼回對話框，再按 **Finish**。

OpenCode Go 的同意頁會問你要用哪個 workspace，請選有 Go 訂閱的那一個。部分模型（例如 DeepSeek V4）還要在 OpenCode 的 **Settings › Privacy › Regions** 開啟 **Global** 地區。如果 OpenCode 的 **Use balance** 是開的，額度剛用完時送出的請求可能從餘額扣款，不想要就把它關掉。

新帳號會排到帳號池最上面，成為 **Primary**。同一個供應商可以接好幾個帳號。

如果你手上已經有某個帳號的 token，可以改用 **Enter tokens manually**，填入 access token，refresh token 和名稱可以不填。OpenCode Go 可以直接把它主控台的 API key 當作 access token。

### 處理登入失效的帳號

1. 在顯示 **Sign-in expired** 或 **Sign-in ends in …** 的那一列按 **Sign in again**。不需要打開編輯模式。
2. 用同一個帳號登入，步驟和[連接訂閱帳號](#連接訂閱帳號)相同。這裡沒有 **Enter tokens manually**。

帳號在順序中的位置、名稱和群組設定都會保留。新舊登入都帶有 email 或帳號 id 時，Kano Proxy 才能比對。比對出是別的帳號就會失敗，對話框會列出兩個帳號。比對不了時，新的登入會直接取代舊的，所以請確認用的是同一個帳號。

還能用的帳號也可以重新登入：按該供應商卡片上的鉛筆打開編輯模式，你自己的每個帳號都會出現 **Sign in again**。想在登入到期前先更新，或想讓較早登入的 Claude Code 帳號顯示登入到期時間，就這樣做。

### 調整帳號池順序

1. 在該供應商的卡片上按鉛筆。
2. 在某一列按 **Move up** 或 **Move down**。順序會立刻儲存。

最上面那列是 **Primary**，最先嘗試。順序只影響可用的帳號之間：被限制或暫停的帳號，不管排在哪裡都會被跳過。

### 恢復被暫停的帳號

1. 在該供應商的卡片上按鉛筆。
2. 在暫停的那一列按播放鍵（**Resume**）。

帳號會立刻重新接受請求。如果供應商又拒絕它，它會再次被暫停。**Limit reached** 的帳號不會出現 Resume：用量區間滿了是供應商設下的限制，只有等它重置才會解除。

**Sign-in expired** 的帳號每次被供應商拒絕都會暫停五分鐘，暫停期間會出現 **Resume**。按下去不會讓登入恢復，只是讓 Kano Proxy 在下一個請求就重試這個帳號，不必等暫停結束；你認為失敗只是暫時的時候才值得這樣做。在有請求成功之前，這一列仍會顯示 **Sign-in expired**；一直不成功就用 **Sign in again**。

只有你自己的帳號才有 Resume，別人分享給你的帳號被暫停時，要由擁有者恢復或重新登入。

### 移除 fast mode 或 Claude Code 那一行

訂閱帳號：

1. 在該供應商的卡片上按鉛筆。
2. 按該帳號那一列的鉛筆（**Edit**）。
3. 在 **Requests** 勾選 **Remove fast mode**、**Hide Claude Code identity** 或 **Keep prompt cache for 1 hour**，再按 **Save changes**。那一列會出現對應的標記。
4. 按 **Done** 收起編輯模式。

每個帳號有自己的對話框，要改幾個帳號，就各做一次第 2、3 步。自訂端點：在 **Custom endpoints** 卡片上按鉛筆，再按該端點那一列的鉛筆，到 **Request** 分頁勾選。CLI 供應商：在 **CLI providers** 卡片上按鉛筆，再按該供應商那一列的鉛筆。要還原，用同樣的方式取消勾選。

### 讓 Codex 帳號在額度用完後改用點數

1. 在 **Codex** 卡片上按鉛筆。
2. 按該帳號那一列的鉛筆（**Edit**）。
3. 在 **Credits** 勾選 **Use credits after limits**，再按 **Save changes**。

這個勾選項只會出現在你自己的帳號上，而且供應商要回報這個帳號有點數。勾選之後，就算點數用完，它也會留在對話框裡，所以隨時都能取消勾選。

方案額度用完之後才會開始花點數。帳號改用點數時，狀態會是 **Active** 或 **Standby**，而不是 **Limit reached**，旁邊會多一個 **On credits** 標記。取消勾選就會停止。

### 改名或移除帳號

在編輯模式下，列上的鉛筆（**Edit**）會打開 **Edit account**，用 **Name** 設定顯示名稱。留空就恢復成供應商那邊的名稱，空白欄位裡會顯示它。改名不會影響分配。

垃圾桶（**Remove**）會先請你確認，再刪除這個帳號。請求會立刻停止使用它。要加回來就得重新登入一次。

只有你自己的帳號才有 Edit 和 Remove。

### 新增自訂端點

1. 在 **Custom endpoints** 卡片上按加號（**Add endpoint**）。
2. 選 **API format**：**OpenAI** 或 **Anthropic**。之後不能更改。
3. 填 **Name**。**Model prefix** 會依名稱自動產生，這個端點的模型就用 `<prefix>/<model>` 呼叫。
4. 填 **Base URL**，必須以 `https://` 開頭。請求實際送往的網址：
   - OpenAI 格式：自己加上 `/v1`，例如 `https://api.example.com/v1`。請求會送到 `<base>/chat/completions`。
   - Anthropic 格式：不要加 `/v1`。請求會送到 `<base>/v1/messages`。
5. 填 **API key**。它會加密儲存，之後不會再顯示。
6. 在 **Models** 選 **Load automatically** 從端點讀取清單，或選 **Enter manually** 自己填，一行一個模型 id。
7. 想在儲存前確認網址和金鑰，可以按 **Test connection**。
8. 按 **Add endpoint**。

指向私有網段、`localhost` 或這個 proxy 自己網域的 base URL 會被拒絕。要接自己電腦上的伺服器，請改用 CLI。

**Token counting** 只有 OpenAI 格式才會出現（Anthropic 格式本來就會把 `/v1/messages/count_tokens` 轉發到自己的 base URL）。可三選一：

- **Estimate（預設）：**在代理本機用 `o200k_base` 估算文字、tool schema、文件與圖片尺寸，讓 Claude Code 的 `/context` 直接可用且不發上游請求（非 OpenAI 模型約 ±10–15% 誤差）。
- **URL：**轉發到你填入的 Anthropic 相容 `/v1/messages/count_tokens` 完整網址（原封不動使用）。
- **Off：**不發請求，直接回傳 `0`。

自訂端點和 CLI 供應商加起來最多 20 個。

### 編輯、測試或移除自訂端點

在編輯模式下，每個自訂端點列有：

- 播放鍵（**Resume**）：只出現在 **Paused** 的端點上。按下後端點會立刻重新接受請求。
- **Test**：送一個探測請求到端點，結果顯示在該列。
- 鉛筆（**Edit**）：打開同一個表單。**API key** 留空代表沿用原本的金鑰。它的 **Request** 分頁有 **Remove fast mode**、**Hide Claude Code identity**，以及 Anthropic 格式端點的 **Keep prompt cache for 1 hour**，說明見[轉送前的修改](#轉送前的修改)。
- 垃圾桶（**Remove**）：確認後刪除端點和它的金鑰。`<prefix>/…` 的請求會立刻失效。
- **Move up** 和 **Move down**：只改變這個頁面上的顯示順序，不影響分配。

修改既有端點的 **Model prefix** 時，會先跳出確認畫面，列出哪些群組目標會被改成新前綴。還在呼叫舊前綴的客戶端，在你更新之前都會收到模型無效的錯誤。

### 改名或移除 CLI 供應商

在編輯模式下，CLI 供應商那一列的鉛筆（**Edit**）會打開它的 **Display name** 和轉送前的修改。垃圾桶（**Remove**）會先請你確認，再移除這個供應商。`<prefix>/…` 的請求會立刻失效。

## 相關頁面

- [Models](/zh-TW/app/models)：已接上的供應商提供的所有模型 id。
- [Groups](/zh-TW/app/groups)：自訂模型名稱，並設定跨供應商、跨帳號的備援順序。
- [Team](/zh-TW/app/team)：把你的帳號和端點分享給隊友，也使用他們分享的。
- [請求如何分配](/zh-TW/reference/routing)：請求怎麼挑帳號，什麼時候換下一個。
- [本機模型](/zh-TW/cli/local-models)：接上你自己電腦上的模型伺服器。
- [Claude Code](/zh-TW/agents/claude-code)：讓 Claude Code 連到這個 proxy。
