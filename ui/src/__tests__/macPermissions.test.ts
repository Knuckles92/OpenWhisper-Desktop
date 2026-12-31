import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS } from "../lib/ipc";
import { permissionOffer } from "../lib/macPermissions";

const denied = { trusted: false, bundle: true, developerId: true, path: "RustyWhisper.app" };
const returning = { ...DEFAULT_SETTINGS, macosAccessibilityIntroSeen: true, autoPaste: true };

describe("macOS Accessibility setup", () => {
  it("distinguishes a lost grant, a legacy grant and an unchanged denial", () => {
    for (const granted of [true, null]) {
      expect(permissionOffer({ ...returning, macosAccessibilityGranted: granted }, denied))
        .toMatchObject({ setup: true, lost: true });
    }
    expect(permissionOffer({ ...returning, macosAccessibilityGranted: false }, denied).setup).toBe(false);
    expect(permissionOffer({ ...returning, autoPaste: false }, denied).setup).toBe(false);
    expect(permissionOffer(returning, { ...denied, trusted: true }).setup).toBe(false);
  });

  it("reserves the migration notice for upgrades to a Developer ID build", () => {
    expect(permissionOffer(returning, denied).notice).toBe(true);
    expect(permissionOffer({ ...returning, guidedSetupState: "pending" }, denied))
      .toMatchObject({ notice: false, markSigned: true });
    expect(permissionOffer(returning, { ...denied, developerId: false }).notice).toBe(false);
    expect(permissionOffer({ ...returning, macosSigningNoticeSeen: true }, denied).notice).toBe(false);
  });
});
