import type { Task } from '../types'

/**
 * True for the agents that take a message while they run. The server keeps Copilot's input open and
 * gives MiniMax the messages between its turns, but the other CLIs get no more input once they have
 * the prompt (`use_stdin` and `close_stdin_after_prompt` in `build_cli_command`, in the server's
 * `agent/cli_runner.rs`). Without an agent type that it knows, the server runs Claude Code.
 */
export function takesMessagesWhileRunning(agentType: Task['agent_type']): boolean {
  return agentType === 'copilot' || agentType === 'minimax'
}
