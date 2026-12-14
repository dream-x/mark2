import { execFile } from "node:child_process";

export const AgentRuns = async ({ client }) => ({
  event: async ({ event }) => {
    const properties = event.properties;
    const isIdle = event.type === "session.idle" ||
      (event.type === "session.status" && properties.status.type === "idle");
    if (!isIdle) return;

    const sessionID = properties.sessionID;
    const result = await client.session.messages({ path: { id: sessionID } });
    const messages = result.data ?? [];
    const user = messages.findLast(({ info }) => info.role === "user");
    if (!user) return;
    const assistant = messages.findLast(({ info }) =>
      info.role === "assistant" && info.parentID === user.info.id &&
      info.time.completed && !info.error && !info.summary
    );
    if (!assistant) return;
    const answer = assistant.parts.filter(part =>
      part.type === "text" && !part.ignored && !part.synthetic
    ).map(part => part.text).join("\n");
    if (!answer.trim()) return;

    const [python, ...args] = archiveCommand;
    await new Promise(resolve => {
      const process = execFile(python, args, { timeout: 12_000 }, error => {
        if (error) console.error("agent-runs:", error.message);
        resolve();
      });
      process.stdin.on("error", () => {});
      process.stdin.end(JSON.stringify({
        session_id: sessionID,
        turn_id: assistant.info.id,
        cwd: assistant.info.path.cwd,
        last_assistant_message: answer,
      }));
    });
  },
});
