import { Target } from "lucide-react";
import "./teamObjective.css";

export function TeamObjective({ objective }: { objective?: string | null }) {
  if (!objective?.trim()) return null;
  return <details className="team-objective">
    <summary><Target size={15} aria-hidden="true" /><strong>Objective</strong><span>{objective}</span></summary>
    <p>{objective}</p>
  </details>;
}
