import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";
import { ConflictDialog } from "./components/ConflictDialog";
import { DeleteChoiceDialog } from "./components/DeleteChoiceDialog";
import { ErrorDialog } from "./components/ErrorDialog";
import { ProgressView } from "./components/ProgressView";
import { QueueHistoryView } from "./components/QueueHistoryView";
import { SettingsView } from "./components/SettingsView";
import type {
  ConflictInfo,
  ConflictResolution,
  DeleteChoice,
  DeletePromptInfo,
  ErrorInfo,
  ErrorResolution,
  HistoryEntry,
  OperationProgress,
  ServerMessage,
  ServiceStatusInfo,
  UserSettings,
} from "./types/ipc";

const DEFAULT_SETTINGS: UserSettings = {
  default_conflict_policy: "ask",
  default_verification: "none",
  performance_mode: "auto",
  thread_override: null,
  throttle_bps: null,
  confirm_recycle_delete: false,
  confirm_permanent_delete: true,
  language: "id",
  theme: "system",
  auto_start: true,
  integration_paused: false,
};

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function App() {
  const [tab, setTab] = useState<"queue" | "history" | "settings">("queue");
  const [queue, setQueue] = useState<OperationProgress[]>([]);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [conflict, setConflict] = useState<ConflictInfo | null>(null);
  const [deletePrompt, setDeletePrompt] = useState<DeletePromptInfo | null>(null);
  const [errorPrompt, setErrorPrompt] = useState<ErrorInfo | null>(null);
  const [settings, setSettings] = useState<UserSettings>(DEFAULT_SETTINGS);
  const [status, setStatus] = useState<ServiceStatusInfo | null>(null);
  const autoRevealedRef = useRef(false);
  const prevQueueLenRef = useRef(0);

  useEffect(() => {
    const prevLen = prevQueueLenRef.current;
    prevQueueLenRef.current = queue.length;
    if (
      prevLen > 0 &&
      queue.length === 0 &&
      autoRevealedRef.current &&
      !conflict &&
      !deletePrompt &&
      !errorPrompt &&
      isTauriRuntime()
    ) {
      autoRevealedRef.current = false;
      void invoke("hide_main_window");
    }
  }, [queue.length, conflict, deletePrompt, errorPrompt]);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", settings.theme);
    if (isTauriRuntime()) {
      void invoke("set_window_theme", { theme: settings.theme }).catch(() => {});
    }
  }, [settings.theme]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    if (queue.length === 0 && autoRevealedRef.current && !conflict && !deletePrompt && !errorPrompt) {
      return;
    }
    let w = 880;
    let h = 660;
    if (conflict) {
      w = 560;
      h = 580;
    } else if (deletePrompt) {
      w = 560;
      h = 460;
    } else if (errorPrompt) {
      w = 600;
      h = 360;
    } else if (queue.length === 1 && tab === "queue") {
      w = 560;
      h = 472;
    }
    let cancelled = false;
    const syncWindowSize = async () => {
      try {
        const win = getCurrentWindow();
        const [maximized, fullscreen] = await Promise.all([
          win.isMaximized(),
          win.isFullscreen(),
        ]);
        if (cancelled || maximized || fullscreen) return;
        await win.setSize(new LogicalSize(w, h));
      } catch {
        // Ignore outside native Tauri webview host.
      }
    };
    void syncWindowSize();
    return () => {
      cancelled = true;
    };
  }, [conflict, deletePrompt, errorPrompt, queue.length, tab]);

  useEffect(() => {
    const params = new URLSearchParams(window.location.search);
    const viewParam = params.get("view");
    if (viewParam === "settings") setTab("settings");
    else if (viewParam === "history") setTab("history");

    if (!isTauriRuntime()) {
      return;
    }

    let unlisten: (() => void) | undefined;
    let unlistenReveal: (() => void) | undefined;
    void listen<boolean>("fileops://auto-revealed", (event) => {
      autoRevealedRef.current = Boolean(event.payload);
    }).then((fn) => {
      unlistenReveal = fn;
    });

    void listen<ServerMessage>("fileops://server-event", (event) => {
      const msg = event.payload;
      switch (msg.type) {
        case "progress": {
          const p = msg.payload;
          setQueue((prev) => {
            const idx = prev.findIndex((item) => item.op_id === p.op_id);
            if (idx >= 0) {
              const copy = [...prev];
              copy[idx] = p;
              return copy;
            }
            return [p, ...prev];
          });
          break;
        }
        case "operation_completed":
          setQueue((prev) => prev.filter((item) => item.op_id !== msg.payload.op_id));
          void invoke("query_history", { search: null, limit: 50, offset: 0 });
          break;
        case "conflict_prompt":
          setConflict(msg.payload);
          break;
        case "delete_prompt":
          setDeletePrompt(msg.payload);
          break;
        case "error_prompt":
          setErrorPrompt(msg.payload);
          break;
        case "queue_snapshot":
          setQueue(msg.payload.operations);
          break;
        case "history_list":
          setHistory(msg.payload.entries);
          break;
        case "settings_snapshot":
          setSettings(msg.payload.settings);
          break;
        case "service_status":
          setStatus(msg.payload);
          break;
        case "undo_result":
          void invoke("query_history", { search: null, limit: 50, offset: 0 });
          break;
      }
    }).then((fn) => {
      unlisten = fn;
    });

    void invoke("query_queue");
    void invoke("query_history", { search: null, limit: 50, offset: 0 });

    return () => {
      if (unlisten) unlisten();
      if (unlistenReveal) unlistenReveal();
    };
  }, []);

  const callIpc = (cmd: string, args?: Record<string, unknown>) => {
    if (isTauriRuntime()) {
      void invoke(cmd, args);
    }
  };

  if (conflict) {
    return (
      <ConflictDialog
        conflict={conflict}
        lang={settings.language}
        onResolve={(opId, conflictId, resolution: ConflictResolution, applyToAll) => {
          callIpc("resolve_conflict", { opId, conflictId, resolution, applyToAll });
          setConflict(null);
        }}
        onCancelOp={(opId) => {
          callIpc("cancel_operation", { opId });
          setConflict(null);
        }}
      />
    );
  }

  if (deletePrompt) {
    return (
      <DeleteChoiceDialog
        prompt={deletePrompt}
        lang={settings.language}
        onResolve={(opId, promptId, choice: DeleteChoice) => {
          callIpc("resolve_delete", { opId, promptId, choice });
          setDeletePrompt(null);
        }}
      />
    );
  }

  if (errorPrompt) {
    return (
      <ErrorDialog
        error={errorPrompt}
        lang={settings.language}
        onResolve={(opId, errorId, resolution: ErrorResolution) => {
          callIpc("resolve_error", { opId, errorId, resolution });
          setErrorPrompt(null);
        }}
      />
    );
  }

  const activeSingleOp = queue[0];
  if (activeSingleOp && queue.length === 1 && tab === "queue") {
    return (
      <ProgressView
        op={activeSingleOp}
        lang={settings.language}
        onBackground={() => callIpc("hide_main_window")}
        onCancel={(opId) => callIpc("cancel_operation", { opId })}
        onTogglePause={(op) =>
          callIpc(op.phase === "paused" ? "resume_operation" : "pause_operation", {
            opId: op.op_id,
          })
        }
      />
    );
  }

  if (tab === "settings") {
    return (
      <SettingsView
        settings={settings}
        queueCount={queue.length}
        status={status}
        onSelectTab={setTab}
        onUpdateSettings={(next) => {
          setSettings(next);
          callIpc("update_settings", { settings: next });
        }}
        onToggleIntegration={(paused) => {
          setSettings((prev) => ({ ...prev, integration_paused: paused }));
          callIpc("set_integration_paused", { paused });
        }}
      />
    );
  }

  return (
    <QueueHistoryView
      activeTab={tab}
      onSelectTab={setTab}
      queue={queue}
      history={history}
      lang={settings.language}
      onTogglePause={(op) =>
        callIpc(op.phase === "paused" ? "resume_operation" : "pause_operation", {
          opId: op.op_id,
        })
      }
      onCancel={(opId) => callIpc("cancel_operation", { opId })}
      onUndo={(historyId) => callIpc("undo_operation", { historyId })}
      onRedo={(historyId) => callIpc("redo_operation", { historyId })}
      onSearchHistory={(search) =>
        callIpc("query_history", { search: search || null, limit: 50, offset: 0 })
      }
      onClearHistory={() => {
        setHistory([]);
        callIpc("clear_history");
      }}
    />
  );
}
