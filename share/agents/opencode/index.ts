// Loaded by `multi-term join opencode` for one session. OpenCode does not tell
// its terminal what it is doing, so this passes that on to Multi Term.
import { spawn } from "node:child_process"

const program = process.env.MULTI_TERM_PROGRAM

export default {
  id: "multi-term",
  async setup(ctx) {
    if (!program) return
    let last = Promise.resolve()
    let state = ""
    // One at a time, so that a late report cannot replace a newer one.
    const report = (next) => {
      if (next === state) return
      state = next
      last = last.then(
        () =>
          new Promise((done) => {
            const child = spawn(program, ["report", ...next.split(" ")], { stdio: "ignore" })
            child.on("error", done)
            child.on("exit", done)
          }),
      )
    }
    // A session can start others. It works until all of them have ended.
    const running = new Set()
    const waiting = new Map()
    const resume = () => {
      const [need] = waiting.values()
      report(need ? `blocked ${need}` : running.size ? "working" : "idle")
    }
    const ended = (outcome) => (data) => {
      running.delete(data.sessionID)
      if (running.size === 0 && waiting.size === 0) report(outcome)
    }
    const events = {
      "session.execution.started": (data) => {
        running.add(data.sessionID)
        resume()
      },
      "session.execution.succeeded": ended("done"),
      "session.execution.interrupted": ended("idle"),
      "session.execution.failed": ended("error"),
      "permission.asked": (data) => {
        waiting.set(data.id, "permission")
        resume()
      },
      "permission.replied": (data) => {
        waiting.delete(data.requestID)
        resume()
      },
      "form.created": (data) => {
        waiting.set(data.form.id, "question")
        resume()
      },
      "form.replied": (data) => {
        waiting.delete(data.id)
        resume()
      },
      "form.cancelled": (data) => {
        waiting.delete(data.id)
        resume()
      },
    }
    const stop = new AbortController()
    report("idle")
    void (async () => {
      for await (const event of ctx.event.subscribe({ signal: stop.signal })) {
        events[event.type]?.(event.data ?? event.properties ?? {})
      }
    })().catch(() => {})
    return () => stop.abort()
  },
}
