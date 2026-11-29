import { StatsPanel } from "./components/StatsPanel";
import "./stats.css";

/** What the borderless monitor window shows: the strip and nothing else. */
export function StripApp() {
  return (
    <div className="strip-window">
      <StatsPanel windowMode />
    </div>
  );
}
