import { useState } from "react";
import { formatBytes, t } from "../i18n";
import type { HistoryEntry, Language, OperationProgress } from "../types/ipc";
import {
  IconHistory,
  IconPause,
  IconPlay,
  IconQueue,
  IconRedo,
  IconSearch,
  IconTrash,
  IconUndo,
  IconX,
  OpKindBadge,
} from "./Icons";
import { Sidebar } from "./Sidebar";

interface Props {
  activeTab: "queue" | "history";
  onSelectTab: (tab: "queue" | "history" | "settings") => void;
  queue: OperationProgress[];
  history: HistoryEntry[];
  lang: Language;
  onTogglePause: (op: OperationProgress) => void;
  onCancel: (opId: string) => void;
  onUndo: (historyId: string) => void;
  onRedo: (historyId: string) => void;
  onSearchHistory: (query: string) => void;
  onClearHistory: () => void;
}

export function QueueHistoryView({
  activeTab,
  onSelectTab,
  queue,
  history,
  lang,
  onTogglePause,
  onCancel,
  onUndo,
  onRedo,
  onSearchHistory,
  onClearHistory,
}: Props) {
  const dict = t(lang);
  const [search, setSearch] = useState("");
  const locale = lang === "id" ? "id-ID" : "en-US";

  const opVerb = (kind: OperationProgress["kind"]) =>
    kind === "copy" ? dict.copying : kind === "move" ? dict.moving : dict.deleting;

  return (
    <div
      style={{
        width: "100%",
        height: "100vh",
        overflow: "hidden",
        background: "var(--bg)",
        display: "flex",
      }}
      data-testid="queue-history-view"
    >
      <Sidebar
        activeTab={activeTab}
        queueCount={queue.length}
        lang={lang}
        onSelectTab={onSelectTab}
      />

      <main
        key={activeTab}
        className="view-enter"
        style={{
          flex: 1,
          padding: "32px 40px",
          display: "flex",
          flexDirection: "column",
          gap: 14,
          overflowY: "auto",
        }}
      >
        {activeTab === "queue" ? (
          <>
            <h1 style={{ margin: "0 0 6px", fontSize: 22, fontWeight: 600 }}>
              {dict.queueHeading}{" "}
              <span className="m" style={{ fontSize: 16 }}>
                {queue.length} {dict.opsUnit}
              </span>
            </h1>

            {queue.length === 0 ? (
              <div className="empty-state" data-testid="empty-queue">
                <span className="empty-icon" aria-hidden="true">
                  <IconQueue size={24} />
                </span>
                <div className="t">{dict.emptyQueue}</div>
                <div className="m">{dict.emptyQueueSub}</div>
              </div>
            ) : (
              queue.map((op) => {
                const pct =
                  op.bytes_total > 0
                    ? Math.min(100, Math.round((op.bytes_done / op.bytes_total) * 100))
                    : 0;
                return (
                  <div key={op.op_id} className="card">
                    <div className="r" style={{ justifyContent: "space-between", gap: 16 }}>
                      <div className="r" style={{ gap: 12, minWidth: 0 }}>
                        <OpKindBadge kind={op.kind} />
                        <div style={{ minWidth: 0 }}>
                          <div className="t">
                            {opVerb(op.kind)} {op.items_total.toLocaleString(locale)} {dict.items}
                          </div>
                          <div className="m" style={{ marginTop: 2 }}>
                            {op.source_summary}
                            {op.destination ? ` → ${op.destination}` : ""}
                          </div>
                        </div>
                      </div>
                      <div className="r" style={{ gap: 8 }}>
                        <button type="button" className="b" onClick={() => onTogglePause(op)}>
                          {op.phase === "paused" ? <IconPlay /> : <IconPause />}
                          {op.phase === "paused" ? dict.resume : dict.pause}
                        </button>
                        <button type="button" className="b" onClick={() => onCancel(op.op_id)}>
                          <IconX />
                          {dict.cancel}
                        </button>
                      </div>
                    </div>
                    <div
                      className="bar"
                      role="progressbar"
                      aria-label="Kemajuan"
                      aria-valuenow={pct}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      style={{ margin: "14px 0 8px" }}
                    >
                      <i style={{ width: `${pct}%` }} />
                    </div>
                    <div className="r m" style={{ justifyContent: "space-between" }}>
                      <span>{pct}%</span>
                      <span>
                        {op.speed_bps > 0 ? `${formatBytes(op.speed_bps)}/dtk` : dict.running}
                      </span>
                    </div>
                  </div>
                );
              })
            )}

            <div className="sec" style={{ marginTop: 18 }}>
              {dict.recentDone}
            </div>
            <div>
              {history.slice(0, 5).map((entry) => (
                <div key={entry.id} className="row" style={{ cursor: "default", minHeight: 68 }}>
                  <div className="r" style={{ gap: 12, minWidth: 0 }}>
                    <OpKindBadge kind={entry.kind} />
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>
                        {opVerb(entry.kind)} {entry.total_items.toLocaleString(locale)} {dict.items}
                      </div>
                      <div className="m">
                        {entry.source_summary} ·{" "}
                        {new Date(entry.completed_unix_ms).toLocaleTimeString(locale, {
                          hour: "2-digit",
                          minute: "2-digit",
                        })}
                      </div>
                    </div>
                  </div>
                  {entry.can_undo ? (
                    <button
                      type="button"
                      className="b"
                      onClick={() => (entry.is_undone ? onRedo(entry.id) : onUndo(entry.id))}
                    >
                      {entry.is_undone ? <IconRedo /> : <IconUndo />}
                      {entry.is_undone ? dict.redo : dict.undo}
                    </button>
                  ) : null}
                </div>
              ))}
            </div>
          </>
        ) : (
          <>
            <div className="r" style={{ justifyContent: "space-between", gap: 12 }}>
              <h1 style={{ margin: 0, fontSize: 22, fontWeight: 600 }}>{dict.navHistory}</h1>
              <div className="r" style={{ gap: 8 }}>
                <div className="search-wrap">
                  <IconSearch size={16} />
                  <input
                    type="search"
                    className="sel"
                    placeholder={dict.searchHistory}
                    aria-label={dict.searchHistory}
                    value={search}
                    onChange={(e) => {
                      setSearch(e.target.value);
                      onSearchHistory(e.target.value);
                    }}
                  />
                </div>
                <button
                  type="button"
                  className="b"
                  onClick={() => {
                    setSearch("");
                    onClearHistory();
                  }}
                >
                  <IconTrash size={15} />
                  {dict.clearHistory}
                </button>
              </div>
            </div>

            <div>
              {history.length === 0 ? (
                <div className="empty-state" data-testid="empty-history">
                  <span className="empty-icon" aria-hidden="true">
                    <IconHistory size={24} />
                  </span>
                  <div className="t">{dict.emptyHistory}</div>
                  <div className="m">{dict.emptyHistorySub}</div>
                </div>
              ) : (
                history.map((entry) => (
                  <div key={entry.id} className="row" style={{ cursor: "default", minHeight: 68 }}>
                    <div className="r" style={{ gap: 12, minWidth: 0 }}>
                      <OpKindBadge kind={entry.kind} />
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 14, fontWeight: 500 }}>
                          {opVerb(entry.kind)} {entry.total_items.toLocaleString(locale)} {dict.items}
                        </div>
                        <div className="m">
                          {entry.source_summary}
                          {entry.destination ? ` → ${entry.destination}` : ""} ·{" "}
                          {new Date(entry.completed_unix_ms).toLocaleString(locale)}
                        </div>
                      </div>
                    </div>
                    {entry.can_undo ? (
                      <button
                        type="button"
                        className="b"
                        onClick={() => (entry.is_undone ? onRedo(entry.id) : onUndo(entry.id))}
                      >
                        {entry.is_undone ? <IconRedo /> : <IconUndo />}
                        {entry.is_undone ? dict.redo : dict.undo}
                      </button>
                    ) : null}
                  </div>
                ))
              )}
            </div>
          </>
        )}
      </main>
    </div>
  );
}
