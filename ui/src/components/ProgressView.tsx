import { useRef } from "react";
import fileopsIcon from "../assets/fileops-icon.svg";
import { formatBytes, t } from "../i18n";
import type { Language, OperationProgress } from "../types/ipc";
import { IconPause, IconPlay, IconX, OpKindBadge } from "./Icons";

interface Props {
  op: OperationProgress;
  lang: Language;
  onBackground: () => void;
  onCancel: (opId: string) => void;
  onTogglePause: (op: OperationProgress) => void;
}

export function ProgressView({ op, lang, onBackground, onCancel, onTogglePause }: Props) {
  const dict = t(lang);
  const highWaterRef = useRef<{ opId: string; pct: number }>({ opId: op.op_id, pct: 0 });
  if (highWaterRef.current.opId !== op.op_id) {
    highWaterRef.current = { opId: op.op_id, pct: 0 };
  }

  const verb =
    op.kind === "copy" ? dict.copying : op.kind === "move" ? dict.moving : dict.deleting;
  let rawPct =
    op.phase === "completed"
      ? 100
      : op.bytes_total > 0
        ? Math.min(100, Math.round((op.bytes_done / op.bytes_total) * 100))
        : op.items_total > 0
          ? Math.min(100, Math.round((op.items_done / op.items_total) * 100))
          : 0;
  if (!op.enumeration_complete && op.phase !== "completed") {
    rawPct = Math.min(95, rawPct);
  }
  const pct = Math.max(highWaterRef.current.pct, rawPct);
  highWaterRef.current.pct = pct;
  const itemPct =
    op.current_item_total_bytes > 0
      ? Math.min(100, Math.round((op.current_item_bytes / op.current_item_total_bytes) * 100))
      : 0;
  const isPaused = op.phase === "paused";

  const destText = `${op.source_summary}${op.destination ? ` → ${op.destination}` : ""}`;

  return (
    <div
      className="view-enter"
      style={{
        width: "100%",
        height: "100vh",
        minHeight: 440,
        background: "var(--bg)",
        overflow: "hidden",
      }}
      data-testid="progress-view"
    >
      <div
        style={{
          height: "100%",
          padding: "24px 28px 28px",
          display: "flex",
          flexDirection: "column",
          gap: 16,
        }}
      >
        <div
          style={{
            flex: 1,
            minHeight: 0,
            display: "flex",
            flexDirection: "column",
            gap: 16,
          }}
        >
          <div className="r" style={{ justifyContent: "space-between" }}>
            <div className="r" style={{ gap: 10 }}>
              <OpKindBadge kind={op.kind} />
              <div className="t">
                {verb} {op.items_total.toLocaleString("id-ID")} {dict.items}
              </div>
            </div>
            <div className="r m" style={{ gap: 8 }}>
              <img
                src={fileopsIcon}
                alt=""
                width={22}
                height={22}
                style={{ display: "block" }}
              />
              {dict.appTitle}
            </div>
          </div>

          <div
            className="m"
            title={destText}
            style={{
              marginTop: -6,
              whiteSpace: "nowrap",
              overflow: "hidden",
              textOverflow: "ellipsis",
            }}
          >
            {destText}
          </div>

        <div>
          <div
            className="r"
            style={{ justifyContent: "space-between", alignItems: "flex-end" }}
          >
            <div
              style={{
                fontSize: 56,
                fontWeight: 600,
                letterSpacing: -2,
                lineHeight: 1,
              }}
            >
              {pct}%
            </div>
            <div className="m">
              {op.eta_seconds !== null
                ? `${dict.remainingAbout} ${op.eta_seconds} ${dict.sec}`
                : ""}
            </div>
          </div>
          <div
            className="bar"
            role="progressbar"
            aria-label="Kemajuan total"
            aria-valuenow={pct}
            aria-valuemin={0}
            aria-valuemax={100}
            style={{ marginTop: 14 }}
          >
            <i style={{ width: `${pct}%` }} />
          </div>
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "1fr 1.35fr 1fr", gap: 14 }}>
          <div style={{ minWidth: 0 }}>
            <div className="m">{dict.speed}</div>
            <div
              className="t"
              style={{
                marginTop: 4,
                fontSize: 14,
                whiteSpace: "nowrap",
                overflow: "hidden",
                textOverflow: "ellipsis",
              }}
            >
              {formatBytes(op.speed_bps)}/dtk
            </div>
          </div>
          <div style={{ minWidth: 0 }}>
            <div className="m">{dict.copied}</div>
            <div
              className="t"
              style={{
                marginTop: 4,
                fontSize: 14,
                whiteSpace: "nowrap",
                overflow: "hidden",
                textOverflow: "ellipsis",
              }}
            >
              {formatBytes(op.bytes_done)} {dict.of} {formatBytes(op.bytes_total)}
            </div>
          </div>
          <div style={{ minWidth: 0 }}>
            <div className="m">{dict.items}</div>
            <div
              className="t"
              style={{
                marginTop: 4,
                fontSize: 14,
                whiteSpace: "nowrap",
                overflow: "hidden",
                textOverflow: "ellipsis",
              }}
            >
              {op.items_done.toLocaleString("id-ID")} {dict.of}{" "}
              {op.items_total.toLocaleString("id-ID")}
            </div>
          </div>
        </div>

        <div
          className="card"
          style={{
            background: "var(--bg-soft)",
            borderColor: "var(--border-soft)",
            padding: "14px 16px",
          }}
        >
          <div className="m">{dict.currentlyProcessing}</div>
          <div
            className="mono"
            title={op.current_item || "..."}
            style={{
              marginTop: 4,
              whiteSpace: "nowrap",
              overflow: "hidden",
              textOverflow: "ellipsis",
            }}
          >
            {op.current_item || "..."}
          </div>
          <div
            className="bar"
            role="progressbar"
            aria-label="Kemajuan berkas"
            aria-valuenow={itemPct}
            aria-valuemin={0}
            aria-valuemax={100}
            style={{ height: 4, marginTop: 10 }}
          >
            <i style={{ width: `${itemPct}%` }} />
          </div>
        </div>
        </div>

        <div className="r" style={{ flexShrink: 0, paddingTop: 4, gap: 10 }}>
          <button type="button" className="bgb" onClick={onBackground}>
            <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
              <rect
                x="2"
                y="3"
                width="14"
                height="12"
                rx="3"
                fill="none"
                stroke="currentColor"
                strokeWidth="1.6"
              />
              <rect x="9" y="9" width="5" height="4" rx="1.2" fill="currentColor" />
            </svg>
            {dict.background}
          </button>
          <button type="button" className="b" onClick={() => onCancel(op.op_id)}>
            <IconX />
            {dict.cancel}
          </button>
          <button type="button" className="b p" onClick={() => onTogglePause(op)}>
            {isPaused ? <IconPlay /> : <IconPause />}
            {isPaused ? dict.resume : dict.pause}
          </button>
        </div>
      </div>
    </div>
  );
}
