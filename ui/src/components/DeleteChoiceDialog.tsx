import { useState } from "react";
import { t } from "../i18n";
import type { DeleteChoice, DeletePromptInfo, Language } from "../types/ipc";
import { IconCheck, IconTrash, IconX } from "./Icons";

interface Props {
  prompt: DeletePromptInfo;
  lang: Language;
  onResolve: (opId: string, promptId: string, choice: DeleteChoice) => void;
}

export function DeleteChoiceDialog({ prompt, lang, onResolve }: Props) {
  const dict = t(lang);
  const [choice, setChoice] = useState<"recycle_bin" | "permanent">("recycle_bin");

  const firstPath = prompt.sources[0] ?? "";
  const firstName = firstPath.split(/[\\/]/).pop() ?? firstPath;
  const remaining = Math.max(0, prompt.item_count - 1);

  return (
    <div
      style={{
        width: "100%",
        height: "100vh",
        minHeight: 440,
        background: "var(--bg)",
        overflow: "hidden",
      }}
      data-testid="delete-choice-dialog"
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
              background: "var(--danger-bg)",
              color: "var(--danger-text)",
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
            aria-hidden="true"
          >
            <IconTrash size={18} />
          </span>
          <div className="t" style={{ fontSize: 17 }}>
            {dict.deleteTitle}
          </div>
        </div>

        <div className="card">
          <div className="m" style={{ marginBottom: 4 }}>
            {dict.deleteTargetLabel} ({prompt.item_count} {dict.items})
          </div>
          <div
            className="t"
            style={{
              fontSize: 14,
              wordBreak: "break-all",
              fontFamily: 'ui-monospace, "Cascadia Mono", Consolas, monospace',
            }}
          >
            {firstName || firstPath}
          </div>
          {remaining > 0 ? (
            <div className="m" style={{ marginTop: 4 }}>
              {dict.deleteMorePrefix} {remaining} {dict.deleteMoreSuffix}
            </div>
          ) : null}
        </div>

        <div
          role="radiogroup"
          aria-label={dict.deleteTitle}
          style={{ display: "flex", flexDirection: "column", gap: 8 }}
        >
          <label className="opt">
            <input
              type="radio"
              name="deleteMethod"
              checked={choice === "recycle_bin"}
              onChange={() => setChoice("recycle_bin")}
            />
            <span>
              <b>{dict.deleteRecycleTitle}</b>
              <small>{dict.deleteRecycleSub}</small>
            </span>
          </label>

          <label className="opt">
            <input
              type="radio"
              name="deleteMethod"
              checked={choice === "permanent"}
              onChange={() => setChoice("permanent")}
            />
            <span>
              <b style={{ color: "var(--danger-text)" }}>{dict.deletePermanentTitle}</b>
              <small>{dict.deletePermanentSub}</small>
            </span>
          </label>
        </div>

        <div className="r" style={{ marginTop: "auto", gap: 10, justifyContent: "flex-end" }}>
          <button
            type="button"
            className="b"
            onClick={() => onResolve(prompt.op_id, prompt.prompt_id, "cancel")}
          >
            <IconX />
            {dict.cancel}
          </button>
          <button
            type="button"
            className="b p"
            onClick={() => onResolve(prompt.op_id, prompt.prompt_id, choice)}
          >
            <IconCheck />
            {dict.deleteConfirmBtn}
          </button>
        </div>
      </div>
    </div>
  );
}
