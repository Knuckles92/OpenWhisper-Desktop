import type { ReactNode } from "react";

export interface EmptyStateProps {
  icon: ReactNode;
  title: string;
  hint?: string;
  action?: ReactNode;
}

export function EmptyState({ icon, title, hint, action }: EmptyStateProps) {
  return (
    <div className="ow-empty">
      <div className="ow-empty__icon">{icon}</div>
      <h3 className="ow-empty__title">{title}</h3>
      {hint && <p className="ow-empty__hint">{hint}</p>}
      {action && <div style={{ marginTop: "0.35rem" }}>{action}</div>}
    </div>
  );
}
