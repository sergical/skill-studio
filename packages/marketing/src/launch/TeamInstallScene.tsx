import { AbsoluteFill } from "remotion";

import { AppStage, center, countIn, Cursor, Headline, rectOf, WHIP } from "./launch-engine";
import { color } from "./launch-theme";

const COUNT = countIn("team-packs-typed", /^Install (\d+) skills$/);
export const TEAM_INSTALL_CLICKS = { open: 2, install: 17, trust: 23 };

interface TeamInstallProps {
  beat: (n: number) => number;
  duration: number;
  opening?: string;
}

/** Both coworkers install the same pack through the same sheet, at 120 BPM. */
export function TeamInstallScene({ beat, duration, opening = "Open *Packs.*" }: TeamInstallProps) {
  const open = center(rectOf("team-packs-before", "Add from a repo"));
  const install = center(rectOf("team-add-plan", `Install ${COUNT} skills`));
  const trust = center(rectOf("team-repo-trust", "Trust repository and retry"));
  const clicks = [
    beat(TEAM_INSTALL_CLICKS.open),
    beat(TEAM_INSTALL_CLICKS.install),
    beat(TEAM_INSTALL_CLICKS.trust),
  ];
  return (
    <AbsoluteFill>
      <AppStage
        dur={duration}
        enter={-240}
        stills={[
          { at: 0, shot: "team-packs-before" },
          { at: clicks[0] + 3, shot: "team-source-empty" },
          { at: beat(5), shot: "team-packs-typed" },
          { at: beat(13), shot: "team-add-plan" },
          { at: clicks[1] + 3, shot: "team-repo-trust" },
          { at: clicks[2] + 3, shot: "team-add-done" },
        ]}
        cams={[
          { at: 0, x: 1250, y: 95, zoom: 2.15 },
          { at: clicks[0] + 3, x: 1230, y: 150, zoom: 3 },
          { at: beat(7.5), x: 1210, y: 400, zoom: 2.65 },
          { at: beat(13), x: 1240, y: 724, zoom: 2.1 },
          { at: clicks[1] + 3, x: 1240, y: 805, zoom: 2.5 },
          { at: clicks[2] + 4, x: 720, y: 450, zoom: 1 },
        ]}
        lifts={[
          {
            shot: "team-add-done",
            rect: rectOf("team-add-done", "toast"),
            at: clicks[2] + 7,
            scale: 1.65,
            to: { x: 960, y: 580 },
            tone: color.good,
          },
        ]}
        overlay={(toScreen) => (
          <Cursor
            toScreen={toScreen}
            show={0}
            hide={clicks[2] + 4}
            clicks={clicks}
            stops={[
              { at: 0, x: 1010, y: 150 },
              { at: clicks[0], ...open },
              { at: beat(4), x: 1180, y: 152 },
              { at: beat(9), x: 1220, y: 403 },
              { at: beat(14), x: 1170, y: 654 },
              { at: clicks[1], ...install },
              { at: beat(19), x: 1240, y: 765 },
              { at: clicks[2], ...trust },
            ]}
          />
        )}
      />
      <Headline
        end={duration - WHIP / 2}
        cues={[
          { at: 0, line: opening },
          { at: beat(4), line: "Paste your team's repo." },
          { at: beat(8), line: `*${COUNT}* skills selected.` },
          { at: beat(13), line: "Choose destinations." },
          { at: clicks[1], line: "First install? Check the publisher." },
          { at: clicks[2] + 5, line: `+${COUNT}+ +skills+ +added.+` },
        ]}
      />
    </AbsoluteFill>
  );
}
