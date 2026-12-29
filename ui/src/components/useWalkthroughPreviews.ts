import { useEffect, useRef, useState } from "react";
import { getWalkthroughPreview, type WalkthroughDetail } from "../lib/ipc";

export function useWalkthroughPreviews(
  previewDetail: WalkthroughDetail | null,
  size: "thumbnail" | "full" = "full",
) {
  // Keep disk previews out of edit patches. Load one PNG at a time so
  // reopening a long guide does not queue every screenshot at once.
  // The recording panel stays open during write-up. Saving the guide must
  // not discard its thumbnails and download every full-size screenshot.
  const thumbnail = size === "thumbnail";
  const [previews, setPreviews] = useState<Record<string, string>>({});
  const previewCache = useRef(new Map<string, string>());
  const paths = useRef(new Map<string, string>());
  useEffect(() => {
    previewCache.current.clear();
    paths.current.clear();
    setPreviews({});
  }, [previewDetail?.id, thumbnail]);
  useEffect(() => {
    if (!previewDetail) return;
    const ids = new Set(previewDetail.shots.map((shot) => shot.id));
    const removed = [...previewCache.current.keys()].filter((id) => !ids.has(id));
    if (removed.length) {
      for (const id of removed) {
        paths.current.delete(id);
        previewCache.current.delete(id);
      }
      setPreviews(Object.fromEntries(previewCache.current));
    }
    let active = true;
    const restore = async () => {
      for (const shot of previewDetail.shots) {
        if (!active) return;
        if (!shot.imagePath || (!shot.imageDataUrl && paths.current.get(shot.id) === shot.imagePath)) continue;
        const url = shot.imageDataUrl ?? (await getWalkthroughPreview(previewDetail.id, shot.id, thumbnail).catch(() => null))?.imageDataUrl;
        if (!active || !url) continue;
        paths.current.set(shot.id, shot.imagePath);
        if (url !== previewCache.current.get(shot.id)) {
          previewCache.current.set(shot.id, url);
          setPreviews((prev) => ({ ...prev, [shot.id]: url }));
        }
      }
    };
    void restore();
    return () => { active = false; };
  }, [previewDetail, thumbnail]);

  return { previews, setPreviews, previewCache };
}
