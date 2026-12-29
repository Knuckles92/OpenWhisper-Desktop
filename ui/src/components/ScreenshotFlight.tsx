import { useLayoutEffect, useRef } from "react";
import type { ShotFlight, LiveCanvas } from "../lib/ipc";

// One physical path shared by all the displays the shot crosses. Nothing in
// this animation can receive input or request another screen capture.
export function ScreenshotFlight({ flight, canvas }: { flight: ShotFlight; canvas: LiveCanvas }) {
  const image = useRef<HTMLImageElement>(null);
  const first = useRef(flight);
  useLayoutEffect(() => {
    const node = image.current!;
    const { source, target, durationMs, elapsedMs } = first.current;
    // Size the layer once. The WebView interpolates the transforms without
    // laying out a full desktop image or asking React for a frame every tick.
    const sx = window.innerWidth / canvas.width;
    const sy = window.innerHeight / canvas.height;
    const width = Math.min(540, Math.max(source.width, target.width) * sx);
    const height = Math.min(540, Math.max(source.height, target.height) * sy);
    node.style.width = width + "px";
    node.style.height = height + "px";
    const steps = Math.ceil(durationMs * 60 / 1000);
    const frames = Array.from({ length: steps + 1 }, (_, i) => {
      const t = i / steps;
      const eased = 1 - (1 - t) ** 3;
      const lift = Math.sin(Math.PI * t);
      const mix = (a: number, b: number) => a + (b - a) * eased;
      const w = mix(source.width, target.width) * sx;
      const h = mix(source.height, target.height) * sy;
      const x = mix(source.x, target.x) * sx + (w - width) / 2;
      const y = (mix(source.y, target.y) - 64 * Math.sin(Math.PI * eased)) * sy + (h - height) / 2;
      const radius = 6 + 6 * lift;
      return {
        transform: `translate3d(${x}px,${y}px,0) rotate(${-3.5 * lift}deg) scale(${w / width},${h / height})`,
        borderRadius: `${radius * width / w}px / ${radius * height / h}px`,
        outlineColor: `rgba(75,166,255,${.75 * lift})`,
      };
    });
    const animation = node.animate(frames, { duration: durationMs, delay: -elapsedMs, fill: "both" });
    animation.onfinish = () => { node.hidden = true; };
    return () => animation.cancel();
  }, [canvas.width, canvas.height]);
  return <img className="ink-flight" src={flight.image} alt="" draggable={false} ref={image}/>;
}
