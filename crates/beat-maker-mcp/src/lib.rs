use beat_maker_core::{Command, CommandOutcome, CoreError, ProjectState};

/// Placeholder MCP execution wrapper delegating directly to `beat-maker-core`.
pub fn execute_command(
    state: &mut ProjectState,
    command: Command,
) -> Result<CommandOutcome, CoreError> {
    state.apply(command)
}

/// Thin session container that will back MCP tool handlers in a later phase.
#[derive(Debug, Clone)]
pub struct McpSession {
    pub state: ProjectState,
}

impl McpSession {
    pub fn demo() -> Self {
        Self {
            state: ProjectState::demo_preset(),
        }
    }

    pub fn dispatch(&mut self, command: Command) -> Result<CommandOutcome, CoreError> {
        execute_command(&mut self.state, command)
    }
}
