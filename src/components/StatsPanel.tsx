import { useEffect, useState } from "react";
import {
  getDownloads,
  getMicState,
  getNotifications,
  getStatsArt,
  getStatsState,
  listenDownloads,
  listenMicState,
  listenNotifications,
  listenStatsState,
  type DownloadsState,
  type MicState,
  type NotificationsState,
  type StatsState,
} from "../lib/backend";
import { useAppStore } from "../store";
import "../stats.css";

const num = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);
const pct = (v: unknown) => (num(v) ? Math.round(v) + "%" : "—");
const gb = (v: unknown) => (num(v) ? (v >= 10 ? v.toFixed(1) : v.toFixed(2)) + " GB" : "—");
const pctOf = (used: unknown, total: unknown) => (num(used) && num(total) && total > 0 ? (used / total) * 100 : null);
const bps = (v: unknown) => {
  if (!num(v) || v < 0) return "—";
  if (v >= 1024 * 1024) return (v / (1024 * 1024)).toFixed(1) + " MB/s";
  if (v >= 1024) return (v / 1024).toFixed(0) + " KB/s";
  return Math.round(v) + " B/s";
};
const sizeGb = (v: unknown) => {
  if (!num(v) || v <= 0) return "0 GB";
  const g = v / (1024 * 1024 * 1024);
  return g >= 10 ? g.toFixed(1) + " GB" : g.toFixed(2) + " GB";
};
const etaText = (sec: unknown) => {
  if (!num(sec) || sec <= 0 || !Number.isFinite(sec)) return "—";
  const s = Math.round(sec);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  const rs = s % 60;
  if (m < 60) return `${m}m ${rs}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${m % 60}m`;
};
function mmss(ms: number) {
  if (!num(ms) || ms < 0) return "–:––";
  const total = Math.round(ms / 1000);
  const m = Math.floor(total / 60);
  const s = total % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}
function uptimeText(sec: unknown) {
  if (!num(sec) || sec < 0) return "—";
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  return h > 0 ? `${h}h ${m}m` : `${m}m`;
}
function ago(ts: number) {
  if (!ts) return "";
  const s = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

export function StatsPanel({ windowMode = false }: { windowMode?: boolean }) {
  const [stats, setStats] = useState<StatsState | null>(null);
  const [notifications, setNotifications] = useState<NotificationsState | null>(null);
  const [downloads, setDownloads] = useState<DownloadsState | null>(null);
  const [mic, setMic] = useState<MicState | null>(null);
  const [art, setArt] = useState<string | null>(null);
  const [clock, setClock] = useState(() => new Date());
  const profileName = useAppStore((s) => s.config.profiles.find((p) => p.id === s.config.activeProfileId)?.name ?? "");
  const loadConfig = useAppStore((s) => s.loadConfig);

  useEffect(() => { const t = setInterval(() => setClock(new Date()), 1000); return () => clearInterval(t); }, []);

  useEffect(() => {
    if (!windowMode) return;
    import("@tauri-apps/api/core").then(({ invoke }) => {
      invoke<string>("load_config").then((raw) => { try { loadConfig(JSON.parse(raw)); } catch {} }).catch(() => {});
    }).catch(() => {});
  }, [windowMode, loadConfig]);

  useEffect(() => {
    let cancelled = false;
    let offStats: (() => void) | undefined;
    let offNotifs: (() => void) | undefined;
    let offDownloads: (() => void) | undefined;
    let offMic: (() => void) | undefined;
    void getStatsState().then((s) => { if (!cancelled) setStats(s); }).catch(() => {});
    void getNotifications().then((s) => { if (!cancelled) setNotifications(s); }).catch(() => {});
    void getDownloads().then((s) => { if (!cancelled) setDownloads(s); }).catch(() => {});
    void getMicState().then((s) => { if (!cancelled) setMic(s); }).catch(() => {});
    void listenStatsState((s) => setStats(s)).then((off) => { if (cancelled) off(); else offStats = off; });
    void listenNotifications((s) => setNotifications(s)).then((off) => { if (cancelled) off(); else offNotifs = off; });
    void listenDownloads((s) => setDownloads(s)).then((off) => { if (cancelled) off(); else offDownloads = off; });
    void listenMicState((s) => setMic(s)).then((off) => { if (cancelled) off(); else offMic = off; });
    return () => { cancelled = true; offStats?.(); offNotifs?.(); offDownloads?.(); offMic?.(); };
  }, []);

  const artId = stats?.media?.artId ?? null;
  useEffect(() => {
    let cancelled = false;
    if (!artId) { setArt(null); return; }
    void getStatsArt(artId).then((a) => { if (!cancelled) setArt(a); }).catch(() => { if (!cancelled) setArt(null); });
    return () => { cancelled = true; };
  }, [artId]);

  const time = clock.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  const date = clock.toLocaleDateString([], { weekday: "short", month: "short", day: "numeric" });
  const ramUsed = pctOf(stats?.ramUsedGb, stats?.ramTotalGb);
  const dlItems = (downloads?.items ?? []).slice(0, 4);
  const dlDone = dlItems.reduce((n, d) => n + (num(d.downloadedBytes) ? d.downloadedBytes : 0), 0);
  const dlTotal = dlItems.reduce((n, d) => n + (num(d.totalBytes) ? d.totalBytes : 0), 0);
  const dlSpeed = dlItems.reduce((n, d) => n + (num(d.speedBps) ? d.speedBps : 0), 0);
  const dlRemaining = Math.max(0, dlTotal - dlDone);
  const dlSummary: string[] = [];
  if (dlTotal > 0) dlSummary.push(`${sizeGb(dlDone)} / ${sizeGb(dlTotal)}`);
  if (dlSpeed > 0) dlSummary.push(`${bps(dlSpeed)} · ETA ${etaText(dlRemaining / dlSpeed)}`);
  const notifs = (notifications?.items ?? []).slice(0, 1);

  return (
    <div className={`stats-panel ${windowMode ? "is-window" : ""}`}>
      <div className="stats-strip">
        <div className="stats-clock-row">
          <div>
            <div className="stats-clock">{time}</div>
            <div className="stats-date">{date}</div>
          </div>
          <div className={`stats-live ${stats?.online ? "is-live" : "is-off"}`}><span className="stats-dot" />{stats?.online ? "LIVE" : "OFFLINE"}</div>
        </div>

        <div className="card cpu">
          <div className="head"><span className="label">CPU</span><span className="value">{pct(stats?.cpuPct)}</span></div>
          <div className="bar"><i style={{ width: `${Math.max(0, Math.min(100, stats?.cpuPct ?? 0))}%` }} /></div>
        </div>

        <div className="card gpu">
          <div className="head"><span className="label">GPU</span><span className="value">{pct(stats?.gpuPct)}</span></div>
          <div className="bar"><i style={{ width: `${Math.max(0, Math.min(100, stats?.gpuPct ?? 0))}%` }} /></div>
          <div className="sub">{[num(stats?.gpuTemp) ? `${Math.round(stats!.gpuTemp!)}°` : null, num(stats?.vramUsedGb) && num(stats?.vramTotalGb) ? `${stats!.vramUsedGb!.toFixed(1)}/${Math.round(stats!.vramTotalGb!)}G` : null, num(stats?.gpuFanRpm) ? `${Math.round(stats!.gpuFanRpm!)}rpm` : null].filter(Boolean).join(" · ") || "—"}</div>
        </div>

        <div className="card ram">
          <div className="head"><span className="label">RAM</span><span className="value">{pct(ramUsed)}</span></div>
          <div className="bar"><i style={{ width: `${Math.max(0, Math.min(100, ramUsed ?? 0))}%` }} /></div>
          <div className="sub">{gb(stats?.ramUsedGb)} / {gb(stats?.ramTotalGb)}</div>
        </div>

        <div className="card notifs">
          <div className="head"><span className="label">NOTIFICATIONS</span><span className="value small">{notifications?.enabled ? (notifications.error ? "ERR" : String(notifications.items.length)) : "OFF"}</span></div>
          <div className="notes">
            {!notifications?.enabled && <div className="note muted"><span className="nbody">Turn on Windows notifications in Settings.</span></div>}
            {notifications?.enabled && notifications.error && <div className="note muted"><span className="nbody">{notifications.error}</span></div>}
            {notifications?.enabled && !notifications.error && notifs.length === 0 && <div className="note muted"><span className="nbody">No recent notifications</span></div>}
            {notifs.map((n, i) => (
              <div key={`${n.app}-${n.time}-${i}`} className="note">
                <div className="ntop"><span className="napp">{n.app || "App"}</span><span className="ntime">{ago(n.time)}</span></div>
                <div className="ntitle">{n.title || n.body || "Notification"}</div>
                {n.body && n.title && <div className="nbody">{n.body}</div>}
              </div>
            ))}
          </div>
        </div>

        <div className="card media">
          <div className="head"><span className="label">NOW PLAYING</span><span className="value small">{stats?.media?.playing ? "▶" : stats?.media ? "⏸" : "—"}</span></div>
          {art && <img className="art" src={art} alt="" />}
          <div className="ntitle">{stats?.media?.title || "Nothing playing"}</div>
          <div className="sub">{stats?.media?.artist || (stats?.online ? "—" : "Agent offline")}</div>
          {num(stats?.media?.durMs) && stats!.media!.durMs > 0 && (
            <>
              <div className="bar" style={{ marginTop: 6 }}><i style={{ width: `${Math.max(0, Math.min(100, ((stats!.media!.posMs || 0) / stats!.media!.durMs) * 100))}%` }} /></div>
              <div className="sub">{mmss(stats!.media!.posMs || 0)} / {mmss(stats!.media!.durMs)}</div>
            </>
          )}
        </div>

        <div className="card deck">
          <div className="head"><span className="label">MACRO</span><span className="value small">{profileName || "—"}</span></div>
          <div className="sub">Active profile</div>
        </div>

        <div className="card">
          <div className="head"><span className="label">UPTIME</span><span className="value small">{uptimeText(stats?.uptimeSec)}</span></div>
          <div className="sub">{stats?.online ? "Agent online" : (stats?.error ?? "Agent offline")}</div>
        </div>

        <div className="card downloads">
          <div className="head"><span className="label">DOWNLOADS</span><span className="value small">{dlItems.length ? String(dlItems.length) : "—"}</span></div>
          <div className="sub">{dlSummary.join(" · ") || "No active downloads"}</div>
          <div className="notes">
            {dlItems.length === 0 && <div className="note muted"><span className="nbody">No active downloads</span></div>}
            {dlItems.map((d) => (
              <div key={`${d.store}:${d.id}`} className="note dlrow">
                <div className="ntop">
                  <span className="napp"><span className={`dlstore dlstore-${String(d.store || "").toLowerCase()}`}>{String(d.store || "").toUpperCase()}</span> {d.name || "—"}</span>
                  <span className="ntime">{pct(d.progress)}</span>
                </div>
                <div className="bar"><i style={{ width: `${Math.max(0, Math.min(100, d.progress || 0))}%` }} /></div>
                <div className="dlsub">
                  <span>{sizeGb(d.downloadedBytes)}/{sizeGb(d.totalBytes)}</span>
                  <span>{num(d.speedBps) && d.speedBps > 0 ? bps(d.speedBps) : "—"}</span>
                  <span>{d.etaSec != null ? `ETA ${etaText(d.etaSec)}` : "—"}</span>
                </div>
              </div>
            ))}
          </div>
        </div>
      </div>
    </div>
  );
}
