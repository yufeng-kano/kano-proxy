use super::*;

fn object(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

fn advisor_tool() -> Value {
    json!({ "type": "advisor_20260301", "name": "advisor", "model": "dgx/big" })
}

fn advice(text: &str) -> Value {
    json!({ "type": "advisor_result", "text": text, "stop_reason": "end_turn" })
}

fn call(id: &str) -> Value {
    json!({ "type": "server_tool_use", "id": id, "name": "advisor", "input": {} })
}

fn result(id: &str, content: Value) -> Value {
    json!({ "type": "advisor_tool_result", "tool_use_id": id, "content": content })
}

#[test]
fn the_tool_becomes_a_client_tool_and_nothing_else_in_the_body_changes() {
    let body = object(json!({
        "model": "dgx/local-model",
        "max_tokens": 64,
        "system": "be brief",
        "tools": [
            { "name": "Bash", "input_schema": { "type": "object" } },
            { "type": "advisor_20260301", "name": "advisor", "model": "dgx/big", "max_uses": 2, "cache_control": { "type": "ephemeral" } },
        ],
        "messages": [{ "role": "user", "content": "hi" }],
    }));
    let out = rewrite_request(&body);
    assert_eq!(out["tools"][0], body["tools"][0]);
    let tool = out["tools"][1].as_object().expect("tool");
    let mut keys: Vec<&str> = tool.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["cache_control", "description", "input_schema", "name"]);
    assert_eq!(tool["name"], "advisor");
    assert_eq!(tool["input_schema"], json!({ "type": "object", "properties": {} }));
    for key in ["model", "max_tokens", "system", "messages"] {
        assert_eq!(out[key], body[key], "{key}");
    }
}

#[test]
fn a_result_inside_an_assistant_message_splits_it() {
    let history = [
        json!({ "role": "user", "content": "fix it" }),
        json!({ "role": "assistant", "content": [
            { "type": "text", "text": "Asking." },
            call("srv_1"),
            result("srv_1", advice("Run the tests first.")),
            { "type": "text", "text": "Done." },
        ] }),
        json!({ "role": "user", "content": "thanks" }),
    ];
    assert_eq!(
        rewrite_history(&history, "advisor"),
        [
            history[0].clone(),
            json!({ "role": "assistant", "content": [
                { "type": "text", "text": "Asking." },
                { "type": "tool_use", "id": "srv_1", "name": "advisor", "input": {} },
            ] }),
            json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "srv_1", "content": "Run the tests first." }] }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "Done." }] }),
            history[2].clone(),
        ]
    );
}

#[test]
fn a_result_that_ends_its_message_leads_the_next_user_message() {
    let history = [
        json!({ "role": "user", "content": "fix it" }),
        json!({ "role": "assistant", "content": [
            call("srv_1"),
            { "type": "tool_use", "id": "toolu_bash", "name": "Bash", "input": { "command": "ls" } },
            result("srv_1", json!({ "type": "advisor_tool_result_error", "error_code": "overloaded" })),
        ] }),
        json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "toolu_bash", "content": "a.rs" }] }),
    ];
    let out = rewrite_history(&history, "advisor");
    assert_eq!(out.len(), 3);
    assert_eq!(
        out[1]["content"],
        json!([
            { "type": "tool_use", "id": "srv_1", "name": "advisor", "input": {} },
            { "type": "tool_use", "id": "toolu_bash", "name": "Bash", "input": { "command": "ls" } },
        ])
    );
    assert_eq!(
        out[2]["content"],
        json!([
            { "type": "tool_result", "tool_use_id": "srv_1", "content": "Advisor unavailable (overloaded)" },
            { "type": "tool_result", "tool_use_id": "toolu_bash", "content": "a.rs" },
        ])
    );
}

#[test]
fn every_call_gets_a_tool_result_whatever_its_advice_looked_like() {
    let history = [
        json!({ "role": "user", "content": "go" }),
        json!({ "role": "assistant", "content": [
            call("srv_1"),
            result("srv_1", json!({ "type": "advisor_redacted_result", "encrypted_content": "opaque", "stop_reason": "end_turn" })),
            call("srv_2"),
        ] }),
    ];
    let out = rewrite_history(&history, "advisor");
    // Every tool_use is answered by the very next user message, the unanswered one included.
    for (assistant, user) in [(1, 2), (3, 4)] {
        let calls: Vec<&Value> = out[assistant]["content"].as_array().unwrap().iter().collect();
        let answers: Vec<&str> = out[user]["content"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| block["tool_use_id"].as_str().unwrap())
            .collect();
        assert_eq!(calls.iter().map(|c| c["id"].as_str().unwrap()).collect::<Vec<_>>(), answers);
    }
    assert_eq!(out[2]["content"][0]["content"], REDACTED_ADVICE_NOTE);
    assert_eq!(out[4]["content"][0]["content"], "Advisor unavailable (unavailable)");
}

#[test]
fn a_history_without_advisor_blocks_is_left_as_it_came() {
    let history = vec![
        json!({ "role": "user", "content": "hi" }),
        json!({ "role": "assistant", "content": [
            { "type": "server_tool_use", "id": "srv_ws", "name": "web_search", "input": { "query": "x" } },
            { "type": "text", "text": "found" },
        ] }),
        json!({ "role": "user", "content": [{ "type": "text", "text": "ok", "cache_control": { "type": "ephemeral" } }] }),
    ];
    assert_eq!(rewrite_history(&history, "advisor"), history);
    assert!(!involved(&object(json!({ "messages": history }))));
}

#[test]
fn a_request_is_involved_by_the_tool_or_by_its_blocks_alone() {
    assert!(involved(&object(json!({ "tools": [advisor_tool()], "messages": [] }))));
    assert!(involved(&object(json!({ "messages": [
        { "role": "assistant", "content": [call("srv_1"), result("srv_1", advice("x"))] },
    ] }))));
    assert!(!involved(&object(json!({ "tools": [{ "name": "advisor", "input_schema": {} }], "messages": [] }))));
}

#[test]
fn only_the_advisor_beta_token_leaves() {
    let mut headers = HeaderMap::new();
    headers.insert("anthropic-beta", HeaderValue::from_static("claude-code-20250219, advisor-tool-2026-03-01,fine-grained"));
    headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    let out = without_advisor_beta(&headers);
    assert_eq!(out["anthropic-beta"], "claude-code-20250219,fine-grained");
    assert_eq!(out["anthropic-version"], "2023-06-01");

    headers.insert("anthropic-beta", HeaderValue::from_static("advisor-tool-2026-03-01"));
    assert!(without_advisor_beta(&headers).get("anthropic-beta").is_none());
}

#[test]
fn the_consultation_reads_the_turn_without_thinking_and_cannot_call_tools() {
    let executor = rewrite_request(&object(json!({
        "model": "dgx/local-model",
        "max_tokens": 64,
        "stream": true,
        "system": [{ "type": "text", "text": "You are a coding agent." }],
        "metadata": { "user_id": "session-1" },
        "thinking": { "type": "enabled", "budget_tokens": 1024 },
        "temperature": 0.2,
        "tools": [{ "name": "Bash", "input_schema": { "type": "object" } }, advisor_tool()],
        "messages": [
            { "role": "user", "content": "fix the bug" },
        ],
    })));
    let tool = declared_tool(&object(json!({ "tools": [advisor_tool()] }))).unwrap();
    let turn = [json!({ "role": "assistant", "content": [
        { "type": "thinking", "thinking": "hmm", "signature": "sig-from-dgx" },
        { "type": "text", "text": "I think it is in parse()." },
    ] })];
    let body = consultation_body(&executor, &tool, &turn);
    assert_eq!(body["model"], "dgx/big");
    assert_eq!(body["max_tokens"], DEFAULT_ADVISOR_MAX_TOKENS);
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"], executor["system"]);
    assert_eq!(body["metadata"], executor["metadata"]);
    assert_eq!(body["tools"], executor["tools"]);
    assert_eq!(body["tool_choice"], json!({ "type": "none" }));
    for absent in ["thinking", "temperature", "safeguards"] {
        assert!(!body.contains_key(absent), "{absent}");
    }
    let history = body["messages"].as_array().unwrap();
    assert_eq!(history.len(), 3);
    assert_eq!(history[1]["content"], json!([{ "type": "text", "text": "I think it is in parse()." }]));
    assert_eq!(history[2]["content"][0]["text"], ADVISOR_INSTRUCTION);
}

#[test]
fn a_turn_with_nothing_but_the_call_closes_on_the_users_own_message() {
    let executor = object(json!({ "model": "m", "messages": [{ "role": "user", "content": "hi" }] }));
    let tool = AdvisorTool { name: "advisor".into(), model: "dgx/big".into(), max_uses: None, max_tokens: Some(2048) };
    let body = consultation_body(&executor, &tool, &[json!({ "role": "assistant", "content": [] })]);
    assert_eq!(body["max_tokens"], 2048);
    assert!(!body.contains_key("tool_choice"));
    assert_eq!(
        body["messages"],
        json!([{ "role": "user", "content": [{ "type": "text", "text": "hi" }, { "type": "text", "text": ADVISOR_INSTRUCTION }] }])
    );
}

#[test]
fn the_consultation_limit_is_the_smaller_of_max_uses_and_the_proxys_own() {
    let tool = |max_uses| AdvisorTool { name: "advisor".into(), model: "m".into(), max_uses, max_tokens: None };
    assert_eq!(tool(None).consultation_limit(), MAX_CONSULTATIONS);
    assert_eq!(tool(Some(2)).consultation_limit(), 2);
    assert_eq!(tool(Some(50)).consultation_limit(), MAX_CONSULTATIONS);
}

#[test]
fn past_the_limit_the_executor_loses_the_tool_and_a_forced_choice_of_it() {
    let mut body = object(json!({
        "tools": [{ "name": "Bash", "input_schema": {} }, { "name": "advisor", "input_schema": {} }],
        "tool_choice": { "type": "tool", "name": "advisor" },
    }));
    without_advisor_tool(&mut body, "advisor");
    assert_eq!(body["tools"], json!([{ "name": "Bash", "input_schema": {} }]));
    assert!(!body.contains_key("tool_choice"));

    let mut only = object(json!({ "tools": [{ "name": "advisor", "input_schema": {} }], "tool_choice": { "type": "auto" } }));
    without_advisor_tool(&mut only, "advisor");
    assert!(!only.contains_key("tools") && !only.contains_key("tool_choice"));
}

#[tokio::test]
async fn a_round_continues_only_when_it_called_the_advisor_and_nothing_else() {
    let message = |content: Value, stop: &str| {
        object(json!({ "content": content, "stop_reason": stop, "usage": { "output_tokens": 3 } }))
    };
    let advisor_call = json!({ "type": "tool_use", "id": "t1", "name": "advisor", "input": {} });
    let bash = json!({ "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "ls" } });
    let turn = |rounds| Turn {
        ctx: test_context(),
        tool: AdvisorTool { name: "advisor".into(), model: "m".into(), max_uses: None, max_tokens: None },
        executor: Map::new(),
        continuation: Vec::new(),
        consultations: 0,
        rounds,
        output_tokens: 0,
    };

    let only = Round::from_message(&message(json!([{ "type": "text", "text": "a" }, advisor_call.clone()]), "tool_use"), "advisor");
    assert_eq!(only.advisor_calls, ["t1"]);
    assert_eq!(only.output_tokens, 3);
    assert_eq!(only.as_consulted(), [json!({ "type": "text", "text": "a" })]);
    assert!(turn(1).continues(&only));
    assert!(!turn(MAX_ROUNDS).continues(&only));

    let mixed = Round::from_message(&message(json!([advisor_call.clone(), bash]), "tool_use"), "advisor");
    assert!(!turn(1).continues(&mixed));
    let cut = Round::from_message(&message(json!([advisor_call]), "max_tokens"), "advisor");
    assert!(!turn(1).continues(&cut));
}

#[test]
fn error_codes_follow_the_failure() {
    assert_eq!(error_code_for_status(429), "too_many_requests");
    assert_eq!(error_code_for_status(529), "overloaded");
    assert_eq!(error_code_for_status(400), "model_not_found");
    assert_eq!(error_code_for_status(500), "unavailable");
    let event = |kind: &str, message: &str| json!({ "type": kind, "message": message });
    assert_eq!(error_code_for_event(&event("invalid_request_error", "prompt is too long: 1200000 tokens")), "prompt_too_long");
    assert_eq!(error_code_for_event(&event("invalid_request_error", "bad field")), "unavailable");
    assert_eq!(error_code_for_event(&event("overloaded_error", "")), "overloaded");
    assert_eq!(error_code_for_event(&event("rate_limit_error", "")), "too_many_requests");
}

fn test_context() -> AdvisorContext {
    fn never(_: AppState, _: ApiKeyIdentity, _: Option<String>, _: HeaderMap, _: Map<String, Value>) -> BoxFuture<'static, Response> {
        Box::pin(async { panic!("no request expected") })
    }
    AdvisorContext {
        cx: crate::providers::custom_openai::test_support::adapter_state(crate::upstream::MockTransport::new()),
        id: ApiKeyIdentity { user_id: "u".into(), api_key_id: "k".into() },
        slug: None,
        headers: HeaderMap::new(),
        call: never,
    }
}

#[test]
fn the_consultation_sees_a_pending_client_call_as_a_note_and_no_empty_block() {
    let message = object(json!({
        "content": [
            { "type": "text", "text": "" },
            { "type": "tool_use", "id": "t1", "name": "advisor", "input": {} },
            { "type": "tool_use", "id": "t2", "name": "Bash", "input": { "command": "cargo test" } },
        ],
        "stop_reason": "tool_use",
    }));
    let round = Round::from_message(&message, "advisor");
    assert_eq!(round.blocks.len(), 2, "the empty text block is not sent back");
    assert_eq!(
        round.as_consulted(),
        [json!({ "type": "text", "text": "[About to call Bash: {\"command\":\"cargo test\"}]" })]
    );
}
