use beat_maker_core::{Category, Command, CommandOutcome, StepNote};
use beat_maker_mcp::{McpSession, execute_command};

#[test]
fn mcp_wrapper_executes_core_commands() {
    let mut session = McpSession::demo();

    session.dispatch(Command::SetBpm(128)).unwrap();
    assert_eq!(session.state.bpm, 128);

    let outcome = execute_command(
        &mut session.state,
        Command::CreatePattern {
            name: "MCP Kick".to_string(),
            category: Category::Drums,
            bars: 1,
            notes: vec![StepNote {
                step: 0,
                pitch: 36,
                velocity: 120,
            }],
            is_ai_generated: true,
        },
    )
    .unwrap();

    let CommandOutcome::PatternCreated(pid) = outcome else {
        panic!("expected PatternCreated");
    };

    let placed = session
        .dispatch(Command::PlaceClip {
            track_id: 1,
            pattern_id: pid.0,
            start_bar: 8,
        })
        .unwrap();
    assert!(matches!(placed, CommandOutcome::ClipPlaced(_)));
    assert!(session.state.pattern(pid).is_some());
}
