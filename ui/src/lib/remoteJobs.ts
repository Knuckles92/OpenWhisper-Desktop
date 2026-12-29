import type { RemoteJob, RemoteJobs } from "./ipc";

// A local edit doesn't probe the host. Keep the last greeting until the next
// successful check, but never reuse it for a different computer.
export function mergeRemoteJobs(old: RemoteJobs | undefined, next: RemoteJobs): RemoteJobs {
  if (!old || next.offersChecked || old.fingerprint !== next.fingerprint) return next;
  return {
    ...old, problem: next.problem ?? old.problem,
    meetingOnHost: next.meetingOnHost, localMeetingModel: next.localMeetingModel,
    meetingRouted: next.meetingRouted,
    jobs: next.jobs.map(job => {
      const known = old.jobs.find(prev => prev.id === job.id);
      return { ...job, offered: !!known?.offered, with: known?.with ?? "", available: known?.available ?? null };
    }),
  };
}

export function meetingJobTitle(state: RemoteJobs, moved: boolean) {
  const { notes, speakers } = moved ? state.meetingRouted : state.meetingOffered;
  if (notes !== speakers) return notes ? "Meeting notes" : "Speaker ID";
  return "Meeting AI and speaker ID";
}

export function jobWarning(job: RemoteJob, state: RemoteJobs, host: string): string {
  if (state.problem || !state.offersChecked) return "";
  if (job.onHost && !job.offered) return `${host} no longer offers this`;
  if (job.id === "meeting_ai" && job.onHost) {
    if (state.meetingRouted.notes && !state.meetingOffered.notes) return `${host} no longer offers meeting notes`;
    if (state.meetingRouted.speakers && !state.meetingOffered.speakers) return `${host} no longer offers speaker ID`;
  }
  return job.offered && job.available === false ? `Provider unavailable on ${host}` : "";
}
