import { describe, expect, it } from "vitest";
import { getCoreSettings, getRemoteJobs, moveRemoteJob, patchCoreSettings } from "../lib/ipc";
import { jobWarning, meetingJobTitle, mergeRemoteJobs } from "../lib/remoteJobs";

describe("Python host service lists", () => {
  it("shows the paired walkthrough writer and returns to the previous agent offline", async () => {
    const before = (await getCoreSettings()).walkthrough_write_up_agent;
    const { fingerprint } = await getRemoteJobs();
    try {
      await patchCoreSettings({ walkthrough_write_up_agent: "codex" });
      await moveRemoteJob("walkthrough_writeup", true, fingerprint);
      expect((await getCoreSettings()).walkthrough_write_up_agent).toBe("remote_host");
      await expect(moveRemoteJob("walkthrough_writeup", false, "other")).rejects.toThrow("changed");
      const back = await moveRemoteJob("walkthrough_writeup", false, fingerprint);
      expect(back.offersChecked).toBe(false);
      expect((await getCoreSettings()).walkthrough_write_up_agent).toBe("codex");
    } finally {
      await moveRemoteJob("walkthrough_writeup", false, fingerprint);
      await patchCoreSettings({ walkthrough_write_up_agent: before });
    }
  });

  it("keeps the provider status and current routes separately during an outage", async () => {
    const online = await getRemoteJobs();
    online.jobs[0].available = false;
    expect(jobWarning(online.jobs[0], online, "Studio")).toBe("Provider unavailable on Studio");
    const offline = await getRemoteJobs();
    offline.offersChecked = false;
    offline.problem = "Host unreachable";
    offline.jobs[0] = { ...offline.jobs[0], with: "", available: null, onHost: true, offered: false };
    offline.meetingRouted = { notes: true, speakers: false };
    const merged = mergeRemoteJobs(online, offline);
    expect(merged.jobs[0]).toMatchObject({ offered: true, available: false, onHost: true, with: online.jobs[0].with });
    expect(jobWarning(merged.jobs[0], merged, "Studio")).toBe("");
    expect(merged.meetingRouted).toEqual(offline.meetingRouted);
    const local = mergeRemoteJobs(merged, { ...offline, problem: null });
    expect(local.problem).toBe(offline.problem);
    const other = mergeRemoteJobs(online, { ...offline, fingerprint: "other" });
    expect(other.jobs[0]).toEqual(offline.jobs[0]);
    const recovered = await getRemoteJobs();
    recovered.jobs[0].available = null;
    expect(jobWarning(recovered.jobs[0], recovered, "Studio")).toBe("");
    expect(mergeRemoteJobs(local, recovered)).toBe(recovered);
  });

  it("labels the part of Meeting AI that is offered and warns if the assigned part disappears", async () => {
    const state = await getRemoteJobs();
    state.meetingOffered = { notes: false, speakers: true };
    state.meetingRouted = { notes: true, speakers: false };
    const job = state.jobs.find(j => j.id === "meeting_ai")!;
    job.onHost = true;
    expect(meetingJobTitle(state, false)).toBe("Speaker ID");
    expect(meetingJobTitle(state, true)).toBe("Meeting notes");
    expect(jobWarning(job, state, "Studio")).toMatch(/no longer offers meeting notes/);
    state.meetingOffered = { notes: true, speakers: false };
    state.meetingRouted = { notes: true, speakers: true };
    expect(meetingJobTitle(state, true)).toBe("Meeting AI and speaker ID");
    expect(jobWarning(job, state, "Studio")).toMatch(/no longer offers speaker ID/);
  });
});
