import { useEffect, useState } from "react";
import {
  getMicState,
  listenMicState,
  setMicMuted,
  type MicState,
} from "../lib/backend";

/**
 * Microphone chip for the header: idle, in use, or muted — with a text label so
 * it never relies on colour alone. Clicking it flips the device's mute switch.
 */
export function MicChip() {
  const [state, setState] = useState<MicState | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;

    void getMicState()
      .then((next) => {
        if (!cancelled) setState(next);
      })
      .catch(() => {});

    void listenMicState((next) => setState(next)).then((off) => {
      if (cancelled) off();
      else unlisten = off;
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  const muted = state?.muted ?? false;
  const inUse = state?.inUse ?? false;

  const label = muted ? "Mic muted" : inUse ? "Mic in use" : "Mic idle";
  const tone = muted
    ? "var(--color-danger)"
    : inUse
      ? "var(--color-success)"
      : "var(--color-text-muted)";

  const tooltip = [
    muted
      ? "The microphone is muted. Click to unmute."
      : "Click to mute the microphone.",
    inUse ? `In use by ${state?.app ?? "a program"}.` : "Nothing is recording.",
  ].join(" ");

  const toggle = () => {
    if (busy) return;
    setBusy(true);
    void setMicMuted(!muted)
      .then(setState)
      .catch(() => {})
      .finally(() => setBusy(false));
  };

  return (
    <button
      type="button"
      onClick={toggle}
      className="header-pill cursor-pointer disabled:opacity-60"
      style={{ opacity: state ? 1 : 0.5 }}
      title={tooltip}
      disabled={busy || !state}
      aria-label={label}
    >
      <span className="status-dot" style={{ background: tone }} />
      <span className="truncate max-w-[90px]">{label}</span>
    </button>
  );
}
