import type { ReactNode } from "react";

export type BadgeTone = "neutral" | "accent" | "success" | "warning" | "danger" | "purple";

export interface BadgeProps {
  tone?: BadgeTone;
  size?: "sm" | "md";
  dot?: boolean;
  pulse?: boolean;
  children: ReactNode;
}

export function Badge({
  tone = "neutral",
  size = "md",
  dot = false,
  pulse = false,
  children,
}: BadgeProps) {
  return (
    <span className={`ow-badge ow-badge--${tone} ${size === "sm" ? "ow-badge--sm" : ""}`.trim()}>
      {dot && <span className={`ow-badge__dot ${pulse ? "ow-badge__dot--pulse" : ""}`} />}
      {children}
    </span>
  );
}
