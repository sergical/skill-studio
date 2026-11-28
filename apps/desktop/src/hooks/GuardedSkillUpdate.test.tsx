// @vitest-environment happy-dom
import { useState } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, expect, it, vi } from "vitest";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { Toaster, toast } from "sonner";
import { runHeaderUpdate } from "../components/SkillDetail/skill-page-actions";
import { useSkillBulkActions } from "../components/SkillList/useSkillBulkActions";
import { updatePluginInstall } from "./skillBatchUpdates";
import { Button } from "@skill-studio/ui";
import { deployment, skill } from "../dev/harness/skill-fixture";
import type { InstalledSkill } from "@skill-studio/lib";
import { useGuardedSkillUpdate } from "./useGuardedSkillUpdate";

const shared = {
  ...deployment({
    agent: "shared",
    scope: "global",
    path: "/fixture/.agents/skills/demo",
    owner_kind: "skills-sh",
    backing: { kind: "canonical" },
  }),
  owner_id: "owner:v1/global/demo",
};
const plugin = deployment({
  agent: "Claude Code",
  scope: "global",
  path: "/fixture/.claude/plugins/demo",
  owner_kind: "plugin",
  plugin: {
    id: "demo@market",
    name: "demo",
    marketplace: "market",
    harness: "Claude Code",
    version: "1",
  },
});
const fixture = skill({
  name: "demo",
  source_kind: "skills-sh",
  deployments: [shared, plugin],
  update_owner_ids: [shared.owner_id, "plugin:demo@market"],
  update_owners: [
    { owner_id: shared.owner_id, latest_commit: "new", latest_commit_at: null },
    {
      owner_id: "plugin:demo@market",
      latest_commit: null,
      latest_commit_at: null,
      plugin_scope: "user",
    },
  ],
});

function Update() {
  const { requestUpdate, dialog } = useGuardedSkillUpdate();
  const [message, setMessage] = useState("Waiting");
  return (
    <>
      <Button
        onClick={() =>
          void runHeaderUpdate(
            fixture,
            {
              requestUpdate: (target, options) =>
                requestUpdate(target, {
                  ...options,
                  onFinished: async (result) => {
                    await options.onFinished(result);
                    setMessage(result.success ? "Finished" : (result.error ?? "Failed"));
                  },
                }),
            },
            () => {},
            updatePluginInstall,
          )
        }
      >
        Update
      </Button>
      <p role="status">{message}</p>
      {dialog}
    </>
  );
}

function SelectionUpdate({ skills }: { skills: InstalledSkill[] }) {
  const { run } = useSkillBulkActions(() => {});
  return (
    <>
      <Button onClick={() => void run({ kind: "update" }, skills)}>Update selection</Button>
      <Toaster />
    </>
  );
}

afterEach(() => {
  cleanup();
  clearMocks();
  toast.dismiss();
});

it("fork and update reports a failed pull and still updates the plugin instead of leaving the finish callback waiting", async () => {
  let pluginUpdates = 0;
  mockIPC((command) => {
    if (command === "skill_local_edits") return [{ edited: true, checked: true, folders: [] }];
    if (command === "fork_skill") return { deployment_id: "forked" };
    if (command === "pull_fork_upstream") throw new Error("network unavailable");
    if (command === "update_plugin") {
      pluginUpdates++;
      return { outcome: "updated", message: null };
    }
    throw new Error(`unexpected ${command}`);
  });
  const user = userEvent.setup();
  render(<Update />);
  await user.click(screen.getByRole("button", { name: "Update" }));
  await user.click(await screen.findByRole("button", { name: "Fork and update" }));
  expect(await screen.findByText(/network unavailable/)).toBeTruthy();
  expect(pluginUpdates).toBe(1);
});

it("Update runs no update when the local-edits check fails, instead of replacing a copy nobody checked", async () => {
  const ran: string[] = [];
  mockIPC((command) => {
    ran.push(command);
    if (command === "skill_local_edits") throw new Error("lock file unreadable");
    return null;
  });
  const user = userEvent.setup();
  render(<Update />);
  await user.click(screen.getByRole("button", { name: "Update" }));
  expect(await screen.findByText(/lock file unreadable/)).toBeTruthy();
  expect(ran).toEqual(["skill_local_edits"]);
});

it("Skills selection Update displays both plugin failures instead of discarding the second reason", async () => {
  const updates = ["alpha", "beta"].map((name) =>
    skill({
      name,
      source_kind: "plugin",
      has_update: true,
      deployments: [
        {
          ...plugin,
          path: `/fixture/plugins/${name}`,
          plugin: {
            marketplace: "market",
            harness: "Claude Code",
            version: "1",
            id: `${name}@market`,
            name,
          },
        },
      ],
      update_owner_ids: [`plugin:${name}@market`],
      update_owners: [
        {
          owner_id: `plugin:${name}@market`,
          latest_commit: null,
          latest_commit_at: null,
          plugin_scope: "user",
        },
      ],
    }),
  );
  mockIPC((command, args) => {
    if (command === "update_plugin" && args && "pluginId" in args)
      throw new Error(String(args.pluginId).startsWith("alpha") ? "alpha refused" : "beta refused");
    throw new Error(`unexpected ${command}`);
  });
  render(<SelectionUpdate skills={updates} />);
  await userEvent.click(screen.getByRole("button", { name: "Update selection" }));
  expect(await screen.findByText(/alpha refused.*beta refused/)).toBeTruthy();
});

it("Skills selection Update refreshes a shared marketplace once instead of refreshing it for each plugin", async () => {
  const updates = ["alpha", "beta"].map((name) =>
    skill({
      name,
      source_kind: "plugin",
      has_update: true,
      deployments: [
        {
          ...plugin,
          path: `/fixture/plugins/${name}`,
          plugin: {
            id: `${name}@market`,
            name,
            marketplace: "market",
            harness: "Claude Code",
            version: "1",
          },
        },
      ],
      update_owner_ids: [`plugin:${name}@market`],
      update_owners: [
        {
          owner_id: `plugin:${name}@market`,
          latest_commit: null,
          latest_commit_at: null,
          plugin_scope: "user",
        },
      ],
    }),
  );
  const skips: boolean[] = [];
  mockIPC((command, args) => {
    if (command === "update_plugin" && args && "pluginId" in args) {
      skips.push("skipMarketplaceRefresh" in args && args.skipMarketplaceRefresh === true);
      return { outcome: "updated", message: null, marketplace_refreshed: true };
    }
    throw new Error(`unexpected ${command}`);
  });
  render(<SelectionUpdate skills={updates} />);
  await userEvent.click(screen.getByRole("button", { name: "Update selection" }));
  expect(await screen.findByText("Updated 2 skills")).toBeTruthy();
  expect(skips).toEqual([false, true]);
});

it("a second Pull latest while the edits dialog waits settles at once instead of taking over the first caller, which would leave its row spinning", async () => {
  mockIPC((command) => {
    if (command === "skill_local_edits") return [{ edited: true, checked: true, folders: [] }];
    throw new Error(`unexpected ${command}`);
  });
  const outcomes: string[] = [];
  function PullTwice() {
    const { pullLatest, dialog } = useGuardedSkillUpdate();
    return (
      <>
        <Button
          onClick={() => {
            void pullLatest(fixture, (ok) => outcomes.push(`first ${ok}`)).then(
              () => void pullLatest(fixture, (ok) => outcomes.push(`second ${ok}`)),
            );
          }}
        >
          Pull
        </Button>
        {dialog}
      </>
    );
  }
  const user = userEvent.setup();
  render(<PullTwice />);
  await user.click(screen.getByRole("button", { name: "Pull" }));
  await user.click(await screen.findByRole("button", { name: "Cancel" }));
  expect(outcomes).toEqual(["second false", "first false"]);
});

function PullOnce({ outcomes }: { outcomes: string[] }) {
  const { pullLatest, dialog } = useGuardedSkillUpdate();
  return (
    <>
      <Button onClick={() => void pullLatest(fixture, (ok) => outcomes.push(`settled ${ok}`))}>
        Pull
      </Button>
      {dialog}
    </>
  );
}

it("a Pull latest whose edits dialog is open settles false when its page closes, instead of leaving its row held", async () => {
  mockIPC((command) => {
    if (command === "skill_local_edits") return [{ edited: true, checked: true, folders: [] }];
    throw new Error(`unexpected ${command}`);
  });
  const outcomes: string[] = [];
  const user = userEvent.setup();
  const { unmount } = render(<PullOnce outcomes={outcomes} />);
  await user.click(screen.getByRole("button", { name: "Pull" }));
  await screen.findByRole("button", { name: "Cancel" });
  unmount();
  expect(outcomes).toEqual(["settled false"]);
});

it("a Pull latest whose edits check is still running settles false when its page closes, instead of opening a dialog nobody sees", async () => {
  let answer!: (edits: { edited: boolean; checked: boolean; folders: never[] }[]) => void;
  mockIPC((command) => {
    if (command === "skill_local_edits") return new Promise((done) => (answer = done));
    throw new Error(`unexpected ${command}`);
  });
  const outcomes: string[] = [];
  const user = userEvent.setup();
  const { unmount } = render(<PullOnce outcomes={outcomes} />);
  await user.click(screen.getByRole("button", { name: "Pull" }));
  unmount();
  expect(outcomes).toEqual([]);
  answer([{ edited: true, checked: true, folders: [] }]);
  await vi.waitFor(() => expect(outcomes).toEqual(["settled false"]));
});
