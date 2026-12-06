import { useState } from "react";
import { formatBytes, t } from "../i18n";
import type { ConflictInfo, ConflictResolution, Language } from "../types/ipc";
import { IconAlertTriangle, IconCheck, IconFile, IconX } from "./Icons";

interface Props {
  conflict: ConflictInfo;
  lang: Language;
  onResolve: (
    opId: string,
    conflictId: string,
    resolution: ConflictResolution,
    applyToAll: boolean
  ) => void;
  onCancelOp: (opId: string) => void;
}

function buildRenamePreview(fileName: string): string {
  const dot = fileName.lastIndexOf(".");
  if (dot > 0) {
    return `${fileName.slice(0, dot)} (2)${fileName.slice(dot)}`;
  }
  return `${fileName} (2)`;
}

export function ConflictDialog({ conflict, lang, onResolve, onCancelOp }: Props) {
  const dict = t(lang);
  const [choice, setChoice] = useState<ConflictResolution>("overwrite");
  const [applyAll, setApplyAll] = useState(false);

  const srcName = conflict.source.path.split(/[\\/]/).pop() ?? conflict.source.path;
  const dstName = conflict.destination.path.split(/[\\/]/).pop() ?? conflict.destination.path;
  const srcNewer = conflict.source.modified_unix_ms > conflict.destination.modified_unix_ms;
  const locale = lang === "id" ? "id-ID" : "en-US";
  const fmtDate = (ms: number) =>
    new Date(ms).toLocaleString(locale, {
      day: "numeric",
      month: "short",
      year: "numeric",
      hour: "2-digit",
      minute: "2-digit",
    });

  return (
    <div
      style={{
        width: "100%",
        height: "100vh",
        minHeight: 580,
        background: "var(--bg)",
        overflow: "hidden",
      }}
      data-testid="conflict-dialog"
    >
      <div
        style={{
          height: "100%",
          padding: 28,
          display: "flex",
          flexDirection: "column",
          gap: 16,
        }}
      >
        <div className="r" style={{ gap: 10 }}>
          <span
            style={{
              width: 32,
              height: 32,
              borderRadius: 10,
              background: "var(--warn-bg)",
              color: "var(--warn-text)",
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
            aria-hidden="true"
          >
            <IconAlertTriangle size={18} />
          </span>
          <div className="t" style={{ fontSize: 17 }}>
            {dict.conflictTitle}
          </div>
        </div>

        <div className="r" style={{ gap: 12, alignItems: "stretch" }}>
          <div
            className="card"
            style={{
              flex: 1,
              borderColor: srcNewer ? "var(--accent-border)" : "var(--border)",
            }}
          >
            <div className="r m" style={{ gap: 6 }}>
              <IconFile size={14} />
              <span>{dict.sourceLabel}</span>
              {srcNewer ? <span className="bd">{dict.newerBadge}</span> : null}
            </div>
            <div className="t" style={{ margin: "6px 0 4px" }}>
              {srcName}
            </div>
            <div className="m">
              {formatBytes(conflict.source.size_bytes)} · {fmtDate(conflict.source.modified_unix_ms)}
            </div>
          </div>

          <div className="card" style={{ flex: 1 }}>
            <div className="r m" style={{ gap: 6 }}>
              <IconFile size={14} />
              <span>{dict.destLabel}</span>
            </div>
            <div className="t" style={{ margin: "6px 0 4px" }}>
              {dstName}
            </div>
            <div className="m">
              {formatBytes(conflict.destination.size_bytes)} ·{" "}
              {fmtDate(conflict.destination.modified_unix_ms)}
            </div>
          </div>
        </div>

        <div
          role="radiogroup"
          aria-label={dict.action}
          style={{ display: "flex", flexDirection: "column", gap: 8 }}
        >
          <label className="opt">
            <input
              type="radio"
              name="conflictAction"
              checked={choice === "overwrite"}
              onChange={() => setChoice("overwrite")}
            />
            <span>
              <b>{dict.overwriteDest}</b>
              <small>{dict.overwriteDestSub}</small>
            </span>
          </label>
          <label className="opt">
            <input
              type="radio"
              name="conflictAction"
              checked={choice === "skip"}
              onChange={() => setChoice("skip")}
            />
            <span>
              <b>{dict.skipFile}</b>
              <small>{dict.skipFileSub}</small>
            </span>
          </label>
          <label className="opt">
            <input
              type="radio"
              name="conflictAction"
              checked={choice === "keep_both"}
              onChange={() => setChoice("keep_both")}
            />
            <span>
              <b>{dict.keepBoth}</b>
              <small>
                {dict.keepBothSubPrefix} {buildRenamePreview(srcName)}
              </small>
            </span>
          </label>
        </div>

        <label className="ckrow">
          <input
            className="ck"
            type="checkbox"
            checked={applyAll}
            onChange={(e) => setApplyAll(e.target.checked)}
          />
          <span>
            <b>{dict.applyNextConflicts}</b>
            <small>{dict.applyNextConflictsSub}</small>
          </span>
        </label>

        <div className="r" style={{ marginTop: "auto", gap: 10, justifyContent: "flex-end" }}>
          <button type="button" className="b" onClick={() => onCancelOp(conflict.op_id)}>
            <IconX />
            {dict.cancelOp}
          </button>
          <button
            type="button"
            className="b p"
            onClick={() => onResolve(conflict.op_id, conflict.conflict_id, choice, applyAll)}
          >
            <IconCheck />
            {dict.continueBtn}
          </button>
        </div>
      </div>
    </div>
  );
}
