import { useEffect, useState } from "react";
import { connectMcp, getMcpConnections, type McpConnectionsReport } from "../lib/skill-api";
import { invokeErrorMessage } from "../lib/skill-command-error";

export interface McpConnections {
  /** Agent ids that already declare the server; `null` until the first read returns. */
  connected: ReadonlySet<string> | null;
  /** The agents whose terminal command has the server and whose app does not. */
  terminalOnly: ReadonlySet<string>;
  /** The agents whose connect opens an install dialog in their app. */
  opensApp: ReadonlySet<string>;
  /** The agent whose connect is running. */
  pending: string | null;
  /** The agents whose connect finished, so a row can show what to do next. */
  attempted: ReadonlySet<string>;
  /** First line: a sentence for the user. The rest: the command and its output. */
  error: string | null;
  connect: (agent: string) => Promise<void>;
}

export function useMcpConnections(): McpConnections {
  const [report, setReport] = useState<McpConnectionsReport | null>(null);
  const [pending, setPending] = useState<string | null>(null);
  const [attempted, setAttempted] = useState<ReadonlySet<string>>(new Set());
  const [error, setError] = useState<string | null>(null);

  const reload = () => getMcpConnections().then(setReport);

  useEffect(() => {
    let cancelled = false;
    getMcpConnections()
      .then((next) => {
        if (!cancelled) setReport(next);
      })
      .catch((cause) => {
        if (!cancelled) setError(invokeErrorMessage(cause));
      });
    // An app writes its entry after its own install dialog, and a user can add
    // the server from a terminal, so read again when the window comes back.
    const onFocus = () => void getMcpConnections().then(setReport, () => undefined);
    window.addEventListener("focus", onFocus);
    return () => {
      cancelled = true;
      window.removeEventListener("focus", onFocus);
    };
  }, []);

  const connect = (agent: string) => {
    setPending(agent);
    setError(null);
    return (
      connectMcp(agent)
        .then(() => null, invokeErrorMessage)
        // Reload after a failure too: the agent can save the entry and then fail.
        .then((failure) =>
          reload().then(
            () => failure,
            (cause) => failure ?? invokeErrorMessage(cause),
          ),
        )
        .then((message) => {
          setError(message);
          setPending(null);
          setAttempted((previous) => new Set(previous).add(agent));
        })
    );
  };

  return {
    connected: report && new Set(report.connected),
    terminalOnly: new Set(report?.terminal_only),
    opensApp: new Set(report?.opens_app),
    pending,
    attempted,
    error,
    connect,
  };
}
