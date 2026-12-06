import { t } from "../i18n";
import type { ErrorInfo, ErrorResolution, Language } from "../types/ipc";

interface Props {
  error: ErrorInfo;
  lang: Language;
  onResolve: (opId: string, errorId: string, resolution: ErrorResolution) => void;
}

export function ErrorDialog({ error, lang, onResolve }: Props) {
  const dict = t(lang);
  const badgeText =
    error.win32_code !== null
      ? `Win32 #${error.win32_code}${error.win32_code === 5 ? ` · ${dict.accessDenied}` : ""}`
      : dict.errorTitle;

  return (
    <div
      style={{
        width: "100%",
        height: "100vh",
        minHeight: 360,
        background: "var(--bg)",
        overflow: "hidden",
      }}
      data-testid="error-dialog"
    >
      <div
        style={{
          height: "100%",
          padding: 28,
          display: "flex",
          flexDirection: "column",
          gap: 14,
        }}
      >
        <div className="r" style={{ gap: 12 }}>
          <svg width="36" height="36" viewBox="0 0 36 36" aria-hidden="true">
            <circle cx="18" cy="18" r="18" fill="var(--danger-bg)" />
            <path
              d="M18 10v9M18 24v.5"
              stroke="#DC2626"
              strokeWidth="2.4"
              strokeLinecap="round"
            />
          </svg>
          <div className="t" style={{ fontSize: 17 }}>
            {dict.errorTitle}
          </div>
        </div>

        <div>
          <span
            style={{
              background: "var(--danger-bg)",
              color: "var(--danger-text)",
              borderRadius: 99,
              padding: "4px 10px",
              fontSize: 12,
              fontWeight: 600,
            }}
          >
            {badgeText}
          </span>
        </div>

        <div
          className="mono"
          style={{
            background: "var(--bg-soft)",
            border: "1px solid var(--border)",
            borderRadius: 12,
            padding: "12px 14px",
          }}
        >
          {error.path}
        </div>

        <div
          className="r"
          style={{
            gap: 12,
            background: "var(--warn-bg)",
            border: "1px solid var(--warn-border)",
            borderRadius: 14,
            padding: "12px 14px",
          }}
        >
          <svg
            width="22"
            height="22"
            viewBox="0 0 18 18"
            aria-hidden="true"
            style={{ flex: "none", color: "#B45309" }}
          >
            <path
              d="M9 1.5l6 2.2v4.6c0 3.6-2.4 6.2-6 7.7-3.6-1.5-6-4.1-6-7.7V3.7z"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinejoin="round"
            />
            <path
              d="M6.2 9l2 2 3.6-3.8"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
          <div style={{ flex: 1, fontSize: 13, lineHeight: 1.45, color: "var(--warn-text)" }}>
            {error.message}
          </div>
          {error.can_elevate ? (
            <button
              type="button"
              className="adm"
              onClick={() => onResolve(error.op_id, error.error_id, "elevate")}
            >
              {dict.runAsAdmin}
            </button>
          ) : null}
        </div>

        <div className="r" style={{ marginTop: "auto", gap: 8, justifyContent: "flex-end" }}>
          <button
            type="button"
            className="b"
            onClick={() => onResolve(error.op_id, error.error_id, "skip_all")}
          >
            {dict.skipAll}
          </button>
          <button
            type="button"
            className="b"
            onClick={() => onResolve(error.op_id, error.error_id, "skip")}
          >
            {dict.skip}
          </button>
          <button
            type="button"
            className="b p"
            onClick={() => onResolve(error.op_id, error.error_id, "retry")}
          >
            {dict.retry}
          </button>
        </div>
      </div>
    </div>
  );
}
