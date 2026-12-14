import { execFile } from "node:child_process";

export default function agentRuns(pi) {
  const isOmp = archiveCommand.at(-1) === "omp";

  async function archive(ctx, messages = []) {
    const branch = ctx.sessionManager.getBranch?.() ?? [];
    const userIndex = branch.findLastIndex(entry =>
      entry.type === "message" && entry.message.role === "user"
    );
    const assistant = userIndex < 0 ? undefined : branch.slice(userIndex + 1).findLast(entry =>
      entry.type === "message" && entry.message.role === "assistant" &&
      entry.message.stopReason === "stop"
    );
    const message = messages.findLast(item => item.role === "assistant" && item.stopReason === "stop")
      ?? assistant?.message;
    if (!message) return;
    const turnID = !isOmp && assistant?.message.timestamp === message.timestamp
      ? assistant?.id : undefined;
    const answer = message.content.filter(part => part.type === "text")
      .map(part => part.text).join("\n");
    if (!answer.trim()) return;

    const [python, ...args] = archiveCommand;
    await new Promise(resolve => {
      const process = execFile(python, args, { timeout: 12_000 }, error => {
        if (error) console.error("agent-runs:", error.message);
        resolve();
      });
      process.stdin.on("error", () => {});
      process.stdin.end(JSON.stringify({
        session_id: ctx.sessionManager.getSessionId(),
        turn_id: turnID ?? message.timestamp,
        transcript_path: ctx.sessionManager.getSessionFile(),
        cwd: ctx.cwd,
        last_assistant_message: answer,
      }));
    });
  }

  if (isOmp) {
    // Headless OMP dispatches message_end to extensions before shutdown.
    pi.on("message_end", (event, ctx) => {
      const message = event.message;
      if (message.role === "assistant" && message.stopReason === "stop") {
        return archive(ctx, [message]);
      }
    });
  } else {
    pi.on("agent_end", (event, ctx) => {
      if (!event.willContinue) return archive(ctx, event.messages);
    });
    pi.on("agent_settled", (_event, ctx) => archive(ctx));
  }
}
