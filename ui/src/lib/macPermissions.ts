import type { AppSettings, MacAccessStatus } from "./ipc";

// The original app recorded that setup had been seen before it began recording
// trust. A missing prior result is different from a known, unchanged denial.
export function permissionOffer(settings: AppSettings, status: MacAccessStatus) {
  const seen = settings.macosAccessibilityIntroSeen;
  const previous = settings.macosAccessibilityGranted;
  const lost = !status.trusted && (previous ?? seen);
  const setup = settings.autoPaste && !status.trusted && (!seen || lost);
  const signed = status.developerId && !settings.macosSigningNoticeSeen;
  const fresh = settings.guidedSetupState === "pending";
  return { setup, lost, notice: signed && !fresh, markSigned: signed && fresh };
}
