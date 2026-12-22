use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use beat_maker_core::{ClipId, PatternId, TrackId, load_project_json, save_project_json_atomic};
use rmcp::ServiceExt;
use rmcp::model::{CallToolRequestParams, ContentBlock};
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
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

fn args(value: Value) -> serde_json::Map<String, Value> {
    value.as_object().expect("JSON object arguments").clone()
}

#[tokio::test]
async fn stdio_server_exercises_all_13_tools_and_reloads_external_edits() {
    let project_path = temp_project_path("all_tools");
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

    // 2. get_project_state
    let state_res = client
        .call_tool(CallToolRequestParams::new("get_project_state"))
        .await
        .expect("get_project_state");
    assert_ne!(state_res.is_error, Some(true));
    let state_json: Value =
        serde_json::from_str(first_text(&state_res.content)).expect("valid state JSON");
    assert_eq!(state_json["bpm"], 120);
    assert_eq!(state_json["tracks"].as_array().unwrap().len(), 4);

    // 3. list_patterns (unfiltered & filtered)
    let all_patterns_res = client
        .call_tool(CallToolRequestParams::new("list_patterns"))
        .await
        .expect("list_patterns");
    assert_ne!(all_patterns_res.is_error, Some(true));
    let all_patterns: Value =
        serde_json::from_str(first_text(&all_patterns_res.content)).expect("valid patterns JSON");
    assert_eq!(all_patterns.as_array().unwrap().len(), 8);

    let drums_patterns_res = client
        .call_tool(
            CallToolRequestParams::new("list_patterns")
                .with_arguments(args(json!({ "category": "drums" }))),
        )
        .await
        .expect("list_patterns filtered");
    assert_ne!(drums_patterns_res.is_error, Some(true));
    let drums_patterns: Value =
        serde_json::from_str(first_text(&drums_patterns_res.content)).expect("valid drums JSON");
    assert_eq!(drums_patterns.as_array().unwrap().len(), 3);
    assert!(
        drums_patterns
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["category"] == "Drums")
    );

    // 4. list_tracks
    let tracks_res = client
        .call_tool(CallToolRequestParams::new("list_tracks"))
        .await
        .expect("list_tracks");
    assert_ne!(tracks_res.is_error, Some(true));
    let tracks_json: Value =
        serde_json::from_str(first_text(&tracks_res.content)).expect("valid tracks JSON");
    assert_eq!(tracks_json.as_array().unwrap().len(), 4);

    // 5. get_pattern
    let pat_res = client
        .call_tool(
            CallToolRequestParams::new("get_pattern")
                .with_arguments(args(json!({ "pattern_id": 1 }))),
        )
        .await
        .expect("get_pattern");
    assert_ne!(pat_res.is_error, Some(true));
    let pat_json: Value =
        serde_json::from_str(first_text(&pat_res.content)).expect("valid pattern JSON");
    assert_eq!(pat_json["id"], 1);
    assert_eq!(pat_json["category"], "Drums");

    // 6. set_bpm
    let bpm_res = client
        .call_tool(
            CallToolRequestParams::new("set_bpm").with_arguments(args(json!({ "bpm": 132 }))),
        )
        .await
        .expect("set_bpm");
    assert_ne!(bpm_res.is_error, Some(true));
    let bpm_json: Value = serde_json::from_str(first_text(&bpm_res.content)).unwrap();
    assert_eq!(bpm_json["bpm"], 132);

    // 7. set_soundfont (valid + traversal rejection)
    let sf_ok_res = client
        .call_tool(
            CallToolRequestParams::new("set_soundfont")
                .with_arguments(args(json!({ "name": "StudioKit.sf2" }))),
        )
        .await
        .expect("set_soundfont valid");
    assert_ne!(sf_ok_res.is_error, Some(true));
    let sf_ok_json: Value = serde_json::from_str(first_text(&sf_ok_res.content)).unwrap();
    assert_eq!(sf_ok_json["soundfont_name"], "StudioKit.sf2");

    let sf_bad_res = client
        .call_tool(
            CallToolRequestParams::new("set_soundfont")
                .with_arguments(args(json!({ "name": "../secret.sf2" }))),
        )
        .await
        .expect("set_soundfont traversal RPC succeeds");
    assert_eq!(sf_bad_res.is_error, Some(true));
    assert!(first_text(&sf_bad_res.content).contains("invalid soundfont name"));

    // 8. add_track
    let add_track_res = client
        .call_tool(
            CallToolRequestParams::new("add_track").with_arguments(args(json!({
                "name": "05 DRUM AUX",
                "category": "Drums",
                "instrument_name": "Aux Kit"
            }))),
        )
        .await
        .expect("add_track");
    assert_ne!(add_track_res.is_error, Some(true));
    let add_track_json: Value = serde_json::from_str(first_text(&add_track_res.content)).unwrap();
    let new_track_id = add_track_json["track_id"].as_u64().unwrap() as u32;
    assert_eq!(add_track_json["track"]["category"], "Drums");

    // 9. set_track_mixer
    let mixer_res = client
        .call_tool(
            CallToolRequestParams::new("set_track_mixer").with_arguments(args(json!({
                "track_id": new_track_id,
                "muted": true,
                "solo": false,
                "volume": 0.42
            }))),
        )
        .await
        .expect("set_track_mixer");
    assert_ne!(mixer_res.is_error, Some(true));
    let mixer_json: Value = serde_json::from_str(first_text(&mixer_res.content)).unwrap();
    assert_eq!(mixer_json["muted"], true);
    assert_eq!(mixer_json["solo"], false);
    assert!((mixer_json["volume"].as_f64().unwrap() - 0.42).abs() < 1e-4);

    // 10. create_pattern
    let create_res = client
        .call_tool(
            CallToolRequestParams::new("create_pattern").with_arguments(args(json!({
                "name": "Stdio Kick",
                "category": "Drums",
                "bars": 1,
                "notes": [
                    { "step": 0, "pitch": 36, "velocity": 120 },
                    { "step": 8, "pitch": 36, "velocity": 110 }
                ]
            }))),
        )
        .await
        .expect("create_pattern");
    assert_ne!(create_res.is_error, Some(true));
    let created_json: Value =
        serde_json::from_str(first_text(&create_res.content)).expect("valid create JSON");
    let created_pattern_id = created_json["pattern_id"].as_u64().unwrap() as u32;

    // 11. toggle_pattern_step
    let toggle_res = client
        .call_tool(
            CallToolRequestParams::new("toggle_pattern_step").with_arguments(args(json!({
                "pattern_id": created_pattern_id,
                "step": 4,
                "pitch": 38
            }))),
        )
        .await
        .expect("toggle_pattern_step");
    assert_ne!(toggle_res.is_error, Some(true));
    let toggle_json: Value = serde_json::from_str(first_text(&toggle_res.content)).unwrap();
    assert_eq!(toggle_json["active"], true);

    // 12. place_clip
    let place_res = client
        .call_tool(
            CallToolRequestParams::new("place_clip").with_arguments(args(json!({
                "track_id": 1,
                "pattern_id": created_pattern_id,
                "start_bar": 12
            }))),
        )
        .await
        .expect("place_clip");
    assert_ne!(place_res.is_error, Some(true));
    let placed_json: Value = serde_json::from_str(first_text(&place_res.content)).unwrap();
    let placed_clip_id = placed_json["clip_id"].as_u64().unwrap() as u32;

    // 13. move_clip
    let move_res = client
        .call_tool(
            CallToolRequestParams::new("move_clip").with_arguments(args(json!({
                "clip_id": placed_clip_id,
                "target_track_id": new_track_id,
                "target_start_bar": 13
            }))),
        )
        .await
        .expect("move_clip");
    assert_ne!(move_res.is_error, Some(true));
    let move_json: Value = serde_json::from_str(first_text(&move_res.content)).unwrap();
    assert_eq!(move_json["clip"]["track_id"], new_track_id);
    assert_eq!(move_json["clip"]["start_bar"], 13);

    // Category mismatch check.
    let mismatch_res = client
        .call_tool(
            CallToolRequestParams::new("place_clip").with_arguments(args(json!({
                "track_id": 1,
                "pattern_id": 4,
                "start_bar": 14
            }))),
        )
        .await
        .expect("mismatched place_clip RPC succeeds");
    assert_eq!(mismatch_res.is_error, Some(true));
    assert!(
        first_text(&mismatch_res.content)
            .to_ascii_lowercase()
            .contains("cannot place")
    );

    // 14. remove_clip
    let remove_res = client
        .call_tool(
            CallToolRequestParams::new("remove_clip")
                .with_arguments(args(json!({ "clip_id": placed_clip_id }))),
        )
        .await
        .expect("remove_clip");
    assert_ne!(remove_res.is_error, Some(true));
    let remove_json: Value = serde_json::from_str(first_text(&remove_res.content)).unwrap();
    assert_eq!(remove_json["removed_clip_id"], placed_clip_id);

    let persisted = load_project_json(&project_path).expect("load persisted project");
    assert_eq!(persisted.bpm, 132);
    assert_eq!(persisted.soundfont_name, "StudioKit.sf2");
    assert!(persisted.track(TrackId(new_track_id)).is_some());
    assert!(persisted.pattern(PatternId(created_pattern_id)).is_some());
    assert!(persisted.clip(ClipId(placed_clip_id)).is_none());

    // 15. External file reload: simulate GUI editing the JSON on disk, then call set_bpm
    //     and verify the external edit is preserved instead of overwritten.
    let mut external = load_project_json(&project_path).expect("reload for external edit");
    external
        .apply(beat_maker_core::Command::AddTrack {
            name: "06 GUI LEAD".to_string(),
            category: beat_maker_core::Category::Lead,
            instrument_name: "External Synth".to_string(),
        })
        .expect("add external track");
    save_project_json_atomic(&external, &project_path).expect("save external edit");

    let bpm_after_ext = client
        .call_tool(
            CallToolRequestParams::new("set_bpm").with_arguments(args(json!({ "bpm": 140 }))),
        )
        .await
        .expect("set_bpm after external edit");
    assert_ne!(bpm_after_ext.is_error, Some(true));

    let reloaded = load_project_json(&project_path).expect("load after MCP edit");
    assert_eq!(reloaded.bpm, 140);
    assert!(
        reloaded.tracks.iter().any(|t| t.name == "06 GUI LEAD"),
        "external track edit must be preserved after MCP set_bpm"
    );

    let follow_up = client
        .call_tool(CallToolRequestParams::new("get_project_state"))
        .await
        .expect("follow-up get_project_state");
    assert_ne!(follow_up.is_error, Some(true));
    let follow_up_json: Value = serde_json::from_str(first_text(&follow_up.content)).unwrap();
    assert_eq!(follow_up_json["bpm"], 140);
    assert!(
        follow_up_json["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["name"] == "06 GUI LEAD")
    );

    let _ = client.cancel().await;
    let _ = std::fs::remove_file(&project_path);
}
