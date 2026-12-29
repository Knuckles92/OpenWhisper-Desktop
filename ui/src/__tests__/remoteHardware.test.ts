import { describe, expect, it } from "vitest";
import { remoteHardware } from "../lib/speechEngines";

describe("active speech hardware on a paired computer", () => {
  it("shows the CUDA card and hides it after switching to CPU", () => {
    expect(remoteHardware("cuda", "float16", "Test GPU", 12288)).toEqual({
      compute: "CUDA · FP16", gpu: "Test GPU", memory: "12 GB",
    });
    expect(remoteHardware("cpu", "int8", "Test GPU", 12288)).toEqual({
      compute: "CPU · int8", gpu: "", memory: "",
    });
    expect(remoteHardware("cpu", "float32").compute).toBe("CPU · FP32");
  });

  it("omits missing rows on older hosts and never substitutes the local device", () => {
    expect(remoteHardware()).toEqual({compute: "", gpu: "", memory: ""});
    expect(remoteHardware("cuda", "", "", 8192)).toEqual({compute: "CUDA", gpu: "", memory: ""});
    expect(remoteHardware("metal").compute).toBe("METAL");
  });
});
