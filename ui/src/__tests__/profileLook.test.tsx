import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { QuickRecordStage, RecentProfileIcon } from "../components/QuickRecordStage";
import { DEFAULT_SETTINGS, type CleanupProfile } from "../lib/ipc";
import { PROFILE_ICONS, profileLook } from "../lib/profileLook";

const email: CleanupProfile = {
  id: "email", name: "Email", instructions: "Write a reply", hotkey: "",
  use_learned_rules: true, color: "teal", icon: "send",
};
const ticket: CleanupProfile = { ...email, id: "support-ticket", name: "Support ticket", icon: "", color: "" };

describe("Quick Record profile identity", () => {
  it.each([
    ["Email", "mail"], ["E-MAILS", "mail"], ["Support ticket", "bug"], ["Team chat", "message"],
    ["Emailer", "wand"], ["Haiku", "wand"], ["PR description", "terminal"], ["Bug report", "bug"],
    ["Team email", "mail"], ["To-do list", "check"], ["Standup", "list"], ["Annual report", "file"],
    ["Diary", "book"], ["Status", "chart"], ["Translation", "world"],
  ])("infers the Python default for %s", (name, icon) => {
    expect(profileLook({ name }, 0).icon).toBe(icon);
  });

  it("honors each saved icon and falls back independently for unknown choices", () => {
    expect(Object.keys(PROFILE_ICONS)).toHaveLength(18);
    for (const icon of Object.keys(PROFILE_ICONS)) {
      expect(profileLook({ ...email, icon }, 2)).toEqual({ color: "teal", icon });
    }
    expect(profileLook({ ...email, color: "mauve" }, 1)).toEqual({ color: "purple", icon: "send" });
    expect(profileLook({ ...email, icon: "constructor" }, 2)).toEqual({ color: "teal", icon: "mail" });
    expect(profileLook({ ...email, color: "", icon: "" }, 1)).toEqual({ color: "purple", icon: "mail" });
  });

  it("cycles through all five tints after the fixed green standard tile", () => {
    const profiles = Array.from({ length: 6 }, (_, i) => ({ ...ticket, id: "p" + i }));
    const noop = () => {};
    const html = renderToStaticMarkup(
      <QuickRecordStage settings={DEFAULT_SETTINGS} library={{ profiles: [...profiles, email], selectedId: "email" }}
        busy={false} onUpdateSettings={async () => {}} onLibrary={noop} onRecordOnce={noop}
        onOpenSettings={noop} onOpenEntry={noop} onProfileDrop={noop} onNotify={noop} />
    );
    const colors = Array.from(html.matchAll(/data-profile-color="(\w+)"/g), m => m[1]);
    expect(colors).toEqual(["green", "blue", "purple", "amber", "teal", "green", "blue", "teal"]);
    expect(html).toContain('data-profile-icon="wand"');
    expect(html).toContain('data-profile-icon="send"');
    expect(html.match(/data-profile-icon="bug"/g)).toHaveLength(6);
  });

  it("uses the current look only for an exact saved Quick Record profile name", () => {
    const looks = new Map([["Email", profileLook(email, 1)]]);
    const render = (sourceName?: string | null) => renderToStaticMarkup(<RecentProfileIcon sourceName={sourceName} looks={looks} />);
    const row = render("Quick Record · Email");
    expect(row).toContain('aria-label="Email"');
    expect(row).toContain('data-profile-icon="send"');
    expect(row).toContain('data-profile-color="teal"');
    for (const value of [null, undefined, "Email", "Quick Record", "Quick Record · email", "Quick Record · Deleted", "Upload · Email"]) {
      expect(render(value)).toBe("");
    }
  });
});
