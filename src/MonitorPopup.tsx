import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

/** What the borderless monitor popup shows: a picked game or an action result. */
interface PopupPayload {
  kind: string;
  icon: string;
  title: string;
  text: string;
  footer: string;
  /** Goes up on every show, so the same card replays on each press. */
  seq: number;
}

/** The monitor popup: a small card over the game that clicks pass through. */
export function MonitorPopup() {
  const [payload, setPayload] = useState<PopupPayload | null>(null);
  const [press, setPress] = useState(0);
  const lastShown = useRef("");

  // The popup window is transparent; the main app's solid background is cleared
  // for this window only, so the card floats over the game.
  useEffect(() => {
    document.documentElement.style.backgroundColor = "transparent";
    document.body.style.backgroundColor = "transparent";
    const root = document.getElementById("root");
    if (root) root.style.backgroundColor = "transparent";
  }, []);

  useEffect(() => {
    let disposed = false;
    let off: (() => void) | undefined;

    const apply = (info: PopupPayload | null | undefined) => {
      if (disposed || !info || !info.text) return;
      // A new seq means a new press, even when the text is the same.
      const key = info.seq ? `seq:${info.seq}` : JSON.stringify(info);
      if (key === lastShown.current) return;
      lastShown.current = key;
      setPayload(info);
      setPress((count) => count + 1);
    };

    void listen<PopupPayload>("monitor-popup", (event) => {
      apply(event.payload);
    })
      .then((unlisten) => {
        if (disposed) unlisten();
        else off = unlisten;
      })
      .catch(() => {});

    // First card: read the current one when the window loads.
    invoke<PopupPayload>("monitor_popup_info")
      .then(apply)
      .catch(() => {});

    return () => {
      disposed = true;
      off?.();
    };
  }, []);

  const isRandom = payload?.kind === "random";

  return (
    <div
      className="w-full h-full flex items-start justify-start p-1"
      style={{ background: "transparent" }}
    >
      <div
        key={press}
        className="random-popup-in flex items-center gap-2 max-w-full rounded-md border border-white/30 bg-black px-2.5 py-1.5 text-left"
        style={{ boxShadow: "0 2px 10px rgba(0, 0, 0, 0.6)" }}
      >
        <span className="text-sm leading-none shrink-0" style={{ filter: "grayscale(1)" }}>
          {payload?.icon || "🎲"}
        </span>
        <div className="min-w-0">
          <div className="text-[8px] font-semibold tracking-[0.18em] text-white/55 uppercase leading-none">
            {payload?.title || "ACTION"}
          </div>
          <div
            className={`${
              isRandom ? "text-base" : "text-xs"
            } font-semibold text-white leading-tight break-words mt-0.5`}
          >
            {payload?.text || "…"}
          </div>
          {payload?.footer && (
            <div className="text-[9px] text-white/50 leading-tight mt-0.5">
              {payload.footer}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
