---
layout: home
title: Kano Proxy
description: 接上你已付費的 AI 訂閱，讓任何 OpenAI 或 Anthropic 相容的客戶端都指向同一個網址。
hero:
  name: Kano Proxy
  text: 所有 coding agent 共用一個端點。
  tagline: 接上你已付費的 AI 訂閱，讓任何 OpenAI 或 Anthropic 相容的客戶端都指向同一個網址。
  actions:
    - theme: brand
      text: 開始使用
      link: /zh-TW/guide/getting-started
    - theme: alt
      text: 設定 coding agent
      link: /zh-TW/agents/claude-code
    - theme: alt
      text: 認識介面
      link: /zh-TW/app/overview
features:
  - title: 兩種 API 格式，一把金鑰
    details: 用 OpenAI 相容端點或 Anthropic Messages 端點呼叫所有已連接的供應商。兩邊用同一把金鑰、同一組模型 id。
  - title: 訂閱帳號集中成帳號池
    details: 連接 Claude Code、Codex、Grok、Antigravity、OpenCode Go 帳號，或接上自己的 OpenAI、Anthropic 相容端點。某個帳號回傳錯誤或無法使用時，就換下一個回應。
  - title: 每個請求都有紀錄
    details: Overview 與 Logs 會列出每個請求來自哪把金鑰、由哪個帳號回應、用了多少 token、估算花費多少。
---

## 它做什麼

Kano Proxy 位在你的工具和你付費的 AI 供應商之間。供應商帳號只要連接一次，之後工具只需要呼叫一個網址、帶一把 Kano Proxy 金鑰，proxy 會把每個請求交給能回應的帳號。

## 接下來

- **第一次使用。** [開始使用](/zh-TW/guide/getting-started)會帶你從登入走到送出第一個請求，幾分鐘就能完成。
- **要設定工具。** 每個 coding agent 都有自己的頁面，從 [Claude Code](/zh-TW/agents/claude-code) 和 [Codex CLI](/zh-TW/agents/codex-cli) 開始。
- **想了解介面。** [介面說明](/zh-TW/app/overview)逐頁說明 Overview、Logs、Providers、Models、Groups、Access、Team 各自的用途。
