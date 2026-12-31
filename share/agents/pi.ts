// Loaded by `multi-term join pi` for one session. It adds the tools that
// exchange messages with the other agents. No configuration file changes.
export default function (pi) {
  const { MULTI_TERM_PROGRAM: command, MULTI_TERM_SOCKET, MULTI_TERM_PANE } = process.env
  if (!command) return
  pi.registerMcpServer("multi-term", {
    command,
    args: ["mcp"],
    env: { MULTI_TERM_SOCKET, MULTI_TERM_PANE },
    description: "Messages between you and the other agents in this Multi Term session",
    exposure: "direct",
    timeout: 3600,
  })
}
