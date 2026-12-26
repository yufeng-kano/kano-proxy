---
title: Claude Code
description: 用一道 CLI 指令，或手動用 ANTHROPIC_BASE_URL 與 ANTHROPIC_AUTH_TOKEN 把 Claude Code 指向 Kano Proxy，並選擇由哪個 provider/model 回應。
---

# Claude Code

完整可用。Claude Code 用的是 Anthropic Messages API，proxy 原生支援，而且任何已連接的供應商都能回應，不限於 Claude。

## 用 CLI 設定

先裝好 [kano-proxy CLI](/zh-TW/cli/install)：

```console
$ kano-proxy login                      # 每臺機器一次
$ kano-proxy agent setup claude-code
```

1. 替 Claude Code 的每個槽位（Fable、Opus、Sonnet、Haiku）依序選 proxy 上由哪些模型回答。任何供應商都可以。第一個負責回答，它被暫停或額度用完時，由後面的依序接手。
2. CLI 會建立名為 `claude-code` 的模型群組，建立一把以這臺機器命名的 API key，再把指向這個群組的 `env` 區塊寫進 `~/.claude/settings.json`。
3. 啟動 `claude`。

Haiku 槽位請放便宜的模型：Claude Code 的背景工作（例如產生 session 標題）也跑在這裡。

::: details 為什麼 CLI 要透過模型群組
Claude Code 會依它看到的模型 id 決定開啟哪些功能。群組端點 `/g/claude-code/anthropic` 回的是 `claude-opus-5` 這種原本的 Claude id，就算 proxy 實際轉給別的供應商也一樣。所以一個槽位可以先由 `antigravity` 或 `codex` 回答，Claude Code 看到的仍是 Claude id。群組的說明見 [Groups](/zh-TW/app/groups)。

CLI 也會開啟 gateway model discovery，群組裡每個名稱都會出現在 `/model` 選單。它不會寫 `ANTHROPIC_MODEL`，所以你用 `/model` 存的預設會保留。
:::

要還原設定，或查看 CLI 管理了哪些項目，見[設定 agent](/zh-TW/cli/agents)。群組會留在 **Groups** 頁面，隨時可以調整順序或加入備援目標。

只想在這一次 session 使用 proxy 的話，改用 CLI 啟動 Claude Code：

```console
$ kano-proxy agent launch claude-code
$ kano-proxy agent launch claude-code -- --model <name>    # -- 後面的參數都交給 claude
```

它不會寫入 `settings.json`。它沿用現有的 `claude-code` 群組，只會把帳號上新出現的模型加進去，並建立一把只給這次 session 用的 key，Claude Code 結束時就撤銷這把 key。它的設定優先於你自己的 `settings.json`，所以就算那個檔案指向別的 gateway 也能用。見[設定 agent](/zh-TW/cli/agents#單次啟動-agent)。

## 手動設定

1. 在 **Access** 頁面建立一把 key。
2. 把下面這段加進 `~/.claude/settings.json`。`ANTHROPIC_DEFAULT_*_MODEL` 請換成你 **Models** 頁面上的 id，這裡的只是範例。

```json
{
  "disableClaudeAiConnectors": true,
  "env": {
    "ANTHROPIC_BASE_URL": "https://<your-domain>/anthropic",
    "ANTHROPIC_AUTH_TOKEN": "<your-api-key>",
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY": "1",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "claude-code/claude-opus-5",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "claude-code/claude-sonnet-5",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "claude-code/claude-haiku-4-5",
    "ANTHROPIC_DEFAULT_FABLE_MODEL": "claude-code/claude-fable-5-1"
  }
}
```

3. 啟動 `claude`。

不要把 key 放進專案裡會被 commit 的 `.claude/settings.json`。

::: details 每個設定的作用
- `env` 區塊裡的值套用到每次啟動，而且優先於 shell 的環境變數。
- `ANTHROPIC_BASE_URL` 是 gateway 根路徑，**不含** `/v1`。Claude Code 會自己接上 `/v1/messages`。
- `ANTHROPIC_AUTH_TOKEN` 以 `Authorization: Bearer` 送出。`ANTHROPIC_API_KEY` 也可以，會以 `x-api-key` 送出，proxy 兩種都接受。擇一即可。
- `ANTHROPIC_DEFAULT_*_MODEL` 決定 `/model` 選單裡 Fable、Opus、Sonnet、Haiku 各對應到哪個 id。Haiku 也是 Claude Code 跑背景工作的模型。
- `CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY=1` 讓 Claude Code 啟動時向 proxy 讀取 `GET /v1/models`，把結果加進 `/model` 選單。
- `disableClaudeAiConnectors: true` 放在頂層，和 `env` 同一層。它會關掉啟動時「claude.ai connectors 因為有其他驗證來源而停用」的提示。設了 proxy 的 token 之後，這些 connectors 本來就不會載入。
- 除非要固定啟動時的模型，否則不要設 `ANTHROPIC_MODEL`。它每次啟動都會蓋掉你用 `/model` 存的預設。
:::

只想試一次的話，用[上面 CLI 一節](#用-cli-設定)的 `kano-proxy agent launch claude-code`。不用 CLI 的話，也可以在 shell 匯出同一組變數。因為 `env` 區塊優先於 shell，只有 `settings.json` 沒設同樣的變數時，匯出的值才會生效：

::: code-group

```bash [macOS / Linux]
export ANTHROPIC_BASE_URL=https://<your-domain>/anthropic
export ANTHROPIC_AUTH_TOKEN=<your-api-key>
export ANTHROPIC_MODEL=claude-code/claude-opus-5
claude
```

```powershell [Windows]
$env:ANTHROPIC_BASE_URL = "https://<your-domain>/anthropic"
$env:ANTHROPIC_AUTH_TOKEN = "<your-api-key>"
$env:ANTHROPIC_MODEL = "claude-code/claude-opus-5"
claude
```

:::

## 切換模型

在 session 裡用 `/model <id>` 可以切到 proxy 上任何 id，例如 `/model codex/gpt-5.6-sol`。按 Enter 存成預設，按 `s` 只在這次 session 有效。

Gateway model discovery 只保留含 `claude` 或 `anthropic` 的 id。Claude 的 id 會出現在選單裡，`codex/...` 不會，要自己輸入。模型 id 的規則見[端點與模型 id](/zh-TW/reference/endpoints)。

## claude.ai skills

Claude Code 平常會下載你在 claude.ai 帳號啟用的 skills，但設定了 proxy 的 key 之後就不會下載。用 `kano-proxy agent launch claude-code`（CLI 2.11 以上）啟動的 session 會重新開啟下載。需要：

- 這臺機器的 Claude Code 已經用 claude.ai 帳號登入。還沒登入的話，先不透過 proxy 執行一次 `claude`，再用 `/login` 登入。載入的是這個帳號的 skills。
- Claude Code 2.1.323 以上。

在 session 裡執行 `/skills`，就能在 `claude.ai sync` 底下看到它們。Claude Code 直接向 Anthropic 下載，不經過 proxy。載入之後，skills 就是對話內容的一部分：名稱、說明，以及使用中 skill 的內文，都會送給負責回答的模型。

只想在某次 session 不載入，執行 `CLAUDE_CODE_SYNC_SKILLS=0 kano-proxy agent launch claude-code`。想在這臺機器的所有 Claude Code session 都關掉，在 `~/.claude/settings.json` 設定 `"syncClaudeAiSkills": false`。

## 啟動設定

CLI 2.15 起，`kano-proxy agent launch claude-code` 不加參數就會開啟 Chrome 和 Remote Control。由 `claude-code` group 的三個設定決定，帳號底下每臺機器都適用：

- **Chrome**：等同下面的 `--chrome`。這臺機器的 Claude Code 沒有登入 claude.ai 時會略過。預設開啟。
- **Remote Control**：等同下面的 `--remote-control`。接續舊的 session 時會略過。預設開啟。
- **Separate model & effort**：在 launch 的 session 裡用 `/model`、`/effort` 選的值，不會變成一般 `claude` 的預設值，反過來也一樣。預設關閉。

到 [Groups](/zh-TW/app/groups) 編輯 `claude-code` group，在 **Launch with** 修改，或用 CLI：

```console
$ kano-proxy agent config claude-code
$ kano-proxy agent config claude-code --chrome off --separate-model on
```

某臺機器想用自己的設定，加上 `--source local`。`--source server` 會改回 group 的設定。

只想在某次 session 關掉，用 `--no-chrome` 和 `--no-remote-control`。`-p` 和沒有終端機的 launch（例如腳本）不會套用這三個設定。

## Claude in Chrome

Claude Code 自己的 `--chrome` 需要用 claude.ai 登入的 session，設定了 proxy 的 key 之後就沒有作用。CLI（2.12 以上）可以改在 session 旁邊啟動 Claude in Chrome。用上面的設定開啟，或只在某次 session 開啟：

```console
$ kano-proxy agent launch claude-code --chrome
```

`--chrome` 要放在 `--` 前面。需要：

- 安裝 [Claude in Chrome 擴充功能](https://code.claude.com/docs/en/chrome)，並開著 Chrome。
- 這臺機器的 Claude Code 已經登入，而且和擴充功能是同一個 claude.ai 帳號與組織。還沒登入的話，先不透過 proxy 執行一次 `claude`，再用 `/login` 登入。

在 session 裡執行 `/mcp` 可以看到它，名稱是 `kano-chrome`。`/chrome` 管不到它。Claude 操作的是你平常用的瀏覽器，包含已登入的網站，讀到的內容會送給負責回答的模型。

瀏覽器動作仍然由 Claude Code 自己的權限系統決定：auto mode 的分類器、`PermissionRequest` hook、`permissions.allow` 規則或權限確認提示。動作核准後，Claude in Chrome 擴充功能會略過它自己的逐站確認視窗。擴充功能自己另外會問的項目（例如下載檔案、敏感欄位與授權）仍會照常詢問。

這種方式的 Chrome MCP server 是獨立程序，所以擴充功能會把分頁放進共用的 `Claude (MCP)` 分組，沒有這個分組時會另開一個 Chrome 視窗。官方 `claude --chrome` 會在你原本的視窗建立各 session 自己的分組。CLI 目前還無法改變這點。

如果你的帳號在好幾臺電腦上都連著 Chrome，Claude 會沿用上次選的那一臺。不是你要的那臺時，請 Claude 列出已連線的瀏覽器再切換。

::: warning Anthropic 不支援這種用法
Anthropic 的文件說明，Claude Code 使用 API key 時不能用 Chrome 整合。這個選項靠的是 Claude Code 沒有公開的功能，更新後可能失效。瀏覽器工具不能用時，請不透過 proxy 執行 `claude --chrome`。
:::

## Remote Control

Anthropic 的 Remote Control 需要 claude.ai 登入，而且 session 要直接連 `api.anthropic.com`，所以在 proxy 下不能用。改用 CLI 自己的 relay。用上面的設定開啟，或只在某次 session 開啟：

```console
$ kano-proxy agent launch claude-code --remote-control
```

本機終端維持原本的 Claude Code TUI。網站的 **Remote Control** 頁面會列出執行中的 session，從 Claude Code 的 session JSONL 呈現對話，並把 prompt 送進同一個終端。prompt 會等終端停在一般空白輸入列才送出；權限確認會連同 Claude Code 自己的選項顯示在頁面上，直接點選即可；頁面無法列成選項的，再從終端鏡像和按鍵按鈕回答。輸入框下方可以切換權限模式（等同 Shift+Tab）、選擇群組裡的任一模型，並查看 session 用了多少 context。選過的模型會由 Claude Code 存成新 session 的預設值，開啟 **Separate model & effort** 時除外。用手機時 Enter 是換行，按送出鍵才會送出；斷線後回到頁面會自動重連，也可以按 **Reconnect**。launch key 留在本機。關掉終端會像一般 `agent launch` 一樣結束 session 並撤銷 key；程序結束後伺服器不保留任何內容。

## claude.ai connectors

設定了 proxy 的 key 之後，Claude Code 不會載入你的 claude.ai connectors（Gmail、Google Drive，以及你在 claude.ai 連接的其他服務），Anthropic 的 Remote Control 也不能用。用 `kano-proxy agent launch claude-code` 啟動的 session 可以由 proxy 把 connectors 補回來：

1. 到 [Groups](/zh-TW/app/groups) 編輯 `claude-code` group，在 **MCP account** 選一個你自己的 Claude Code 帳號。
2. 如果這個帳號是 2026 年 12 月 5 日以前登入的，先到 [Providers](/zh-TW/app/providers) 在它那一列按一次 **Sign in again**，讓它取得 connector 權限。
3. 用 `kano-proxy agent launch claude-code`（CLI 2.8 以上）啟動。它會顯示加了幾個 connectors，工具名稱和用 claude.ai 登入時一樣（`mcp__claude_ai_Gmail__…`）。

帳號的 token 只留在伺服器上。呼叫 connector 不是模型請求，不會寫進請求紀錄，也不算用量；但 connector 回傳的內容會進到對話裡，跟你貼上的文字一樣計算。只有正在執行的 `agent launch` session 的 key 能使用 connectors：在 Access 建立的 key 不行，`agent setup` 寫進 `settings.json` 的 key 也不行。不過任何登入了 CLI 的機器都能啟動 launch，不該碰到你信件的機器請登出（`kano-proxy logout`）或撤銷該裝置。[Access](/zh-TW/app/access) 的 **Connectors** 分頁會列出哪個 launch key、從哪臺裝置、呼叫了哪個 connector、幾次、什麼時候。Anthropic 的 Remote Control 仍然需要 Claude Code 直接連 `api.anthropic.com`；CLI 的 `--remote-control` relay 是另一套功能。

## 確認可用

1. 在 Claude Code 裡執行 `/status`，會顯示 base URL 以及是否使用 auth token。
2. 送出一則訊息。幾秒內 [Logs](/zh-TW/app/logs) 頁面就會出現這筆請求。

## 限制

- Claude Code 會直接向 `api.anthropic.com` 檢查 fast mode 能不能用，不走 `ANTHROPIC_BASE_URL`。如果這臺機器從沒檢查成功過，只設了 `ANTHROPIC_AUTH_TOKEN`（也就是上面的設定），也沒有登入 claude.ai，它就不會送出這個檢查，`/fast` 會顯示 `Fast mode has been disabled by your organization`。設定 `CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK=1` 就能使用。改用 `ANTHROPIC_API_KEY` 時，`/fast` 會說 fast mode 無法使用，這時要設的是 `CLAUDE_CODE_SKIP_FAST_MODE_NETWORK_ERRORS=1`。如果用 token 時也登入了 claude.ai，或這臺機器留有之前檢查成功的結果，不設這些變數 `/fast` 也可能可以用。fast mode 的請求會和其他請求一樣經過 proxy。Claude 訂閱的 fast mode 會用額外用量點數計費。要讓某個帳號維持標準速度，在 [Providers](/zh-TW/app/providers#轉送前的修改) 勾選它的 **Remove fast mode**。
- WebFetch 工具的網域安全檢查會直接連 `api.anthropic.com`。如果你的網路擋了這個網域，在設定裡加上 `skipWebFetchPreflight: true`。
- Claude 桌面版 app 不讀這些變數。它有自己的第三方推論設定表單，把同一組 base URL 和 key 填進去即可。
- VS Code 擴充套件從 `claudeCode.environmentVariables` 設定讀取這些變數，不讀 shell。
- 用 `kano-proxy agent launch` 啟動的 session 不能移到背景（`/bg`、`--bg`），因為指令結束時它的 key 就被撤銷了。

## 查證來源

Claude Code 文件，2026-09-04：[Connect to an LLM gateway](https://code.claude.com/docs/en/llm-gateway-connect)、[Gateway protocol](https://code.claude.com/docs/en/llm-gateway-protocol)、[Model configuration](https://code.claude.com/docs/en/model-config)。2026-11-08，fast mode 與 WebFetch 檢查：[Fast mode](https://code.claude.com/docs/en/fast-mode)、[Connect to an LLM gateway](https://code.claude.com/docs/en/llm-gateway-connect)。2026-11-13 以 Claude Code 2.1.322 驗證 `kano-proxy agent launch`，以及 `env` 區塊優先於 shell：在 `settings.json` 指向別的 gateway 的情況下，實際送出的是 launch 的端點、key 和模型。2026-12-24，claude.ai skills：[Skills synced from claude.ai](https://code.claude.com/docs/en/skills#skills-synced-from-claude-ai)，並以 Claude Code 2.1.358 對模擬的 Anthropic 伺服器驗證。2026-12-24，Claude in Chrome：[Use Claude Code with Chrome](https://code.claude.com/docs/en/chrome)，並以 Claude Code 2.1.358 對模擬的 Anthropic 伺服器驗證。2026-12-25，Chrome 權限：macOS 上的 Claude Code 2.1.355 與 Claude in Chrome 1.0.123；官方 `claude --chrome`（auto mode）與 `kano-proxy agent launch claude-code --chrome`（接本機模擬 proxy）都能在沒允許過的新網站導航而不跳出擴充功能的逐站確認窗，沒設 server 的權限變數時會跳出確認窗；launch session 也成功讀取頁面並關閉分頁。2026-12-25，Remote Control：Claude Code 2.1.358 搭配本機模擬 relay，PTY 外殼能辨識閒置 prompt，網頁 prompt 也能進入真實 TUI；另以模擬 TUI 驗證排隊 prompt、modal 按鍵回覆與即時 transcript 行。
