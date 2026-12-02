import { useState, type FormEvent } from "react";
import { Button, Input } from "@skill-studio/ui";
import type { ServedCatalog } from "@skill-studio/lib";
import { useAppStore } from "../../store/appStore";
import { invokeErrorMessage } from "../../lib/skill-command-error";
import { PageSection } from "../Shell/PageSection";
import { SettingsError } from "./SettingsCard";

type RequestState =
  | { status: "pending"; server: string }
  | { status: "failed"; server: string; message: string }
  | { status: "ready"; server: string; catalog: ServedCatalog };

export function ServedSkillsSection() {
  const listServedSkills = useAppStore((state) => state.listServedSkills);
  const [server, setServer] = useState("");
  const [url, setUrl] = useState("");
  const [request, setRequest] = useState<RequestState | null>(null);
  const pending = request?.status === "pending";

  async function submit(event: FormEvent) {
    event.preventDefault();
    const name = server.trim();
    if (pending || !name || !url.trim()) return;
    setRequest({ status: "pending", server: name });
    try {
      const catalog = await listServedSkills(url.trim());
      setRequest({ status: "ready", server: name, catalog });
    } catch (cause) {
      setRequest({ status: "failed", server: name, message: invokeErrorMessage(cause) });
    }
  }

  return (
    <PageSection title="Skills served by an MCP server" meta="Experimental">
      <form
        onChange={() => setRequest(null)}
        onSubmit={submit}
        className="flex flex-wrap items-end gap-3"
      >
        <label className="flex min-w-36 flex-1 flex-col gap-1 text-small">
          Server name
          <Input
            value={server}
            onChange={(e) => setServer(e.target.value)}
            readOnly={pending}
            required
          />
        </label>
        <label className="flex min-w-56 flex-[2] flex-col gap-1 text-small">
          Loopback HTTP URL
          <Input
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            readOnly={pending}
            placeholder="http://127.0.0.1:8000/mcp"
            autoCapitalize="none"
            spellCheck={false}
            required
          />
        </label>
        <Button
          type="submit"
          variant="outline"
          className="aria-disabled:opacity-50"
          aria-disabled={pending || undefined}
          disabled={!server.trim() || !url.trim()}
        >
          {request?.status === "failed" ? "Try again" : "List skills"}
        </Button>
      </form>
      <div
        className="mt-3 flex flex-col gap-2 break-words text-small empty:mt-0"
        aria-live="polite"
      >
        {request?.status === "pending" && <p>Reading skills from {request.server}…</p>}
        {request?.status === "failed" && (
          <SettingsError message={`${request.server}: ${request.message}`} />
        )}
        {request?.status === "ready" && (
          <CatalogResult server={request.server} catalog={request.catalog} />
        )}
      </div>
    </PageSection>
  );
}

interface CatalogResultProps {
  server: string;
  catalog: ServedCatalog;
}

function CatalogResult({ server, catalog }: CatalogResultProps) {
  const [visible, setVisible] = useState(50);
  if (catalog.status === "unsupported") return <p>{server} does not advertise MCP Skills.</p>;
  if (catalog.skills.length === 0) return <p>{server} returned no skills.</p>;
  return (
    <>
      <p className="font-medium">{server}</p>
      <ul aria-label={`Skills from ${server}`} className="flex flex-col gap-3">
        {catalog.skills.slice(0, visible).map((skill) => (
          <li key={skill.uri} className="[overflow-wrap:anywhere]">
            <span className="font-medium">{skill.name}</span>
            <p className="text-text-secondary">{skill.description}</p>
            <p className="font-mono text-caption text-text-tertiary">{skill.uri}</p>
          </li>
        ))}
      </ul>
      {visible < catalog.skills.length && (
        <Button
          type="button"
          variant="ghost"
          className="self-start"
          onClick={() => setVisible(visible + 50)}
        >
          Show more skills
        </Button>
      )}
    </>
  );
}
