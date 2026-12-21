use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use beat_maker_core::{PatternId, load_project_json};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::transport::TokioChildProcess;
use serde_json::json;
use tokio::process::Command;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_project_path(label: &str) -> PathBuf {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "beat_maker_mcp_stdio_{label}_{}_{seq}.json",
        std::process::id()
    ))
}

fn first_text(content: &[ContentBlock]) -> &str {
    content
        .iter()
        .find_map(|block| match block {
            ContentBlock::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .expect("expected text content block")
}

#[tokio::test]
async fn stdio_server_lists_tools_persists_edits_and_reports_errors() {
    let project_path = temp_project_path("roundtrip");
    let _ = std::fs::remove_file(&project_path);

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_beat-maker-mcp"));
    cmd.arg("--project").arg(&project_path);

    let transport = TokioChildProcess::new(cmd).expect("spawn beat-maker-mcp");
    let client = ().serve(transport).await.expect("connect rmcp client");

    // 1. Verify all 13 expected tools are registered.
    let tools_result = client
        .list_tools(Default::default())
        .await
        .expect("list_tools");
    let tool_names: BTreeSet<String> = tools_result
        .tools
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    let expected: BTreeSet<String> = [
        "get_project_state",
        "list_patterns",
        "list_tracks",
        "get_pattern",
        "set_bpm",
        "set_soundfont",
        "add_track",
        "set_track_mixer",
        "create_pattern",
        "toggle_pattern_step",
        "place_clip",
        "move_clip",
        "remove_clip",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(tool_names, expected);

    // 2. get_project_state succeeds and returns demo preset.
    let state_res = client
        .call_tool(CallToolRequestParams::new("get_project_state"))
        .await
        .expect("get_project_state");
    assert_ne!(state_res.is_error, Some(true));
    let state_json: serde_json::Value =
        serde_json::from_str(first_text(&state_res.content)).expect("valid state JSON");
    assert_eq!(state_json["bpm"], 120);
    assert_eq!(state_json["tracks"].as_array().unwrap().len(), 4);

    // 3. create_pattern + place_clip + set_bpm succeed and persist to disk.
    let create_res = client
        .call_tool(
            CallToolRequestParams::new("create_pattern").with_arguments(
                json!({
                    "name": "Stdio Kick",
                    "category": "Drums",
                    "bars": 1,
                    "notes": [
                        { "step": 0, "pitch": 36, "velocity": 120 },
                        { "step": 8, "pitch": 36, "velocity": 110 }
                    ]
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("create_pattern");
    assert_ne!(create_res.is_error, Some(true));
    let created_json: serde_json::Value =
        serde_json::from_str(first_text(&create_res.content)).expect("valid create JSON");
    let created_pattern_id = created_json["pattern_id"].as_u64().unwrap() as u32;

    let place_res = client
        .call_tool(
            CallToolRequestParams::new("place_clip").with_arguments(
                json!({
                    "track_id": 1,
                    "pattern_id": created_pattern_id,
                    "start_bar": 12
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("place_clip");
    assert_ne!(place_res.is_error, Some(true));

    let bpm_res = client
        .call_tool(
            CallToolRequestParams::new("set_bpm")
                .with_arguments(json!({ "bpm": 132 }).as_object().unwrap().clone()),
        )
        .await
        .expect("set_bpm");
    assert_ne!(bpm_res.is_error, Some(true));

    let persisted = load_project_json(&project_path).expect("load persisted project");
    assert_eq!(persisted.bpm, 132);
    assert!(persisted.pattern(PatternId(created_pattern_id)).is_some());
    assert!(
        persisted
            .clips
            .iter()
            .any(|c| c.pattern_id == PatternId(created_pattern_id) && c.start_bar == 12)
    );

    // 4. place_clip with mismatched category returns MCP tool error without crashing.
    // Track 1 is Drums, pattern 4 is Bass.
    let mismatch_res = client
        .call_tool(
            CallToolRequestParams::new("place_clip").with_arguments(
                json!({
                    "track_id": 1,
                    "pattern_id": 4,
                    "start_bar": 14
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("mismatched place_clip RPC succeeds");
    assert_eq!(mismatch_res.is_error, Some(true));
    assert!(
        first_text(&mismatch_res.content)
            .to_ascii_lowercase()
            .contains("cannot place")
    );

    // Server remains healthy after tool error.
    let follow_up = client
        .call_tool(CallToolRequestParams::new("get_project_state"))
        .await
        .expect("follow-up get_project_state");
    assert_ne!(follow_up.is_error, Some(true));

    let _ = client.cancel().await;
    let _ = std::fs::remove_file(&project_path);
}
