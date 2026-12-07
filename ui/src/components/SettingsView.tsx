import { useEffect, useRef, useState, type CSSProperties } from "react";
import { t } from "../i18n";
import type {
  ConflictPolicy,
  Language,
  PerformanceMode,
  ServiceStatusInfo,
  ThemePreference,
  UserSettings,
} from "../types/ipc";
import {
  IconCpu,
  IconDownload,
  IconGauge,
  IconGitCompare,
  IconGlobe,
  IconPalette,
  IconPause,
  IconPlay,
  IconPower,
  IconShieldCheck,
  IconTrash,
  IconUpload,
} from "./Icons";
import { Sidebar } from "./Sidebar";

interface Props {
  settings: UserSettings;
  queueCount: number;
  status: ServiceStatusInfo | null;
  onSelectTab: (tab: "queue" | "history" | "settings") => void;
  onUpdateSettings: (next: UserSettings) => void;
  onToggleIntegration: (paused: boolean) => void;
}

const CONFLICT_ORDER: ConflictPolicy[] = [
  "ask",
  "overwrite",
  "skip",
  "keep_both",
  "overwrite_if_newer",
  "overwrite_if_size_differs",
];

export function SettingsView({
  settings,
  queueCount,
  status,
  onSelectTab,
  onUpdateSettings,
  onToggleIntegration,
}: Props) {
  const dict = t(settings.language);
  const paused = settings.integration_paused;
  const appVersion = status?.version ?? __APP_VERSION__;
  const [dropdownOpen, setDropdownOpen] = useState(false);
  const [langDropdownOpen, setLangDropdownOpen] = useState(false);
  const dropdownRef = useRef<HTMLDivElement | null>(null);
  const langDropdownRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!dropdownOpen && !langDropdownOpen) return;
    const handlePointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (dropdownOpen && dropdownRef.current && !dropdownRef.current.contains(target)) {
        setDropdownOpen(false);
      }
      if (
        langDropdownOpen &&
        langDropdownRef.current &&
        !langDropdownRef.current.contains(target)
      ) {
        setLangDropdownOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setDropdownOpen(false);
        setLangDropdownOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [dropdownOpen, langDropdownOpen]);

  const sliderThreads = settings.thread_override ?? 16;
  const sliderPct = Math.round(((sliderThreads - 1) / 63) * 100);
  const sliderStyle = { "--v": `${sliderPct}%` } as CSSProperties;

  const exportJson = () => {
    const blob = new Blob([JSON.stringify(settings, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "fileops-settings.json";
    a.click();
    URL.revokeObjectURL(url);
  };

  const importJson = (file: File | undefined) => {
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        try {
          const parsed = JSON.parse(reader.result) as Partial<UserSettings>;
          onUpdateSettings({ ...settings, ...parsed });
        } catch {
          // Ignore malformed JSON file.
        }
      }
    };
    reader.readAsText(file);
  };

  return (
    <div
      style={{
        width: "100%",
        height: "100vh",
        overflow: "hidden",
        background: "var(--bg)",
        display: "flex",
      }}
      data-testid="settings-view"
    >
      <Sidebar
        activeTab="settings"
        queueCount={queueCount}
        lang={settings.language}
        onSelectTab={onSelectTab}
      />

      <main
        className="view-enter"
        style={{
          flex: 1,
          padding: "32px 40px",
          position: "relative",
          overflowY: "auto",
        }}
      >
        <h1 style={{ margin: 0, fontSize: 22, fontWeight: 600 }}>{dict.settingsHeading}</h1>

        <div className="sec">{dict.general}</div>
        <div className="row" ref={langDropdownRef} style={{ cursor: "default", position: "relative" }}>
          <span className="row-label">
            <span className="row-icon"><IconGlobe /></span>
            <span>{dict.language}</span>
          </span>
          <button
            type="button"
            className="sel"
            role="combobox"
            aria-expanded={langDropdownOpen}
            aria-haspopup="listbox"
            aria-label={dict.language}
            onClick={() => setLangDropdownOpen((o) => !o)}
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              width: 240,
              borderColor: langDropdownOpen ? "var(--accent)" : "var(--border)",
              boxShadow: langDropdownOpen ? "0 0 0 3px rgba(79,70,229,.15)" : undefined,
              cursor: "pointer",
            }}
          >
            <span>{settings.language === "id" ? "Indonesia" : "English"}</span>
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
              <path
                d={langDropdownOpen ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"}
                fill="none"
                stroke={langDropdownOpen ? "var(--accent)" : "var(--muted)"}
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>

          {langDropdownOpen ? (
            <div
              role="listbox"
              className="pop-in"
              aria-label={dict.language}
              style={{
                position: "absolute",
                top: 52,
                right: 0,
                width: 240,
                background: "var(--bg)",
                border: "1px solid var(--border)",
                borderRadius: 14,
                padding: 6,
                boxShadow:
                  "0 12px 32px rgba(15,23,42,.14), 0 2px 6px rgba(15,23,42,.06)",
                zIndex: 10,
              }}
            >
              {(
                [
                  ["id", "Indonesia", "Bahasa Indonesia"],
                  ["en", "English", "English (US)"],
                ] as [Language, string, string][]
              ).map(([code, title, sub]) => {
                const selected = settings.language === code;
                return (
                  <div
                    key={code}
                    role="option"
                    aria-selected={selected}
                    className={`mi ${selected ? "on" : ""}`}
                    onClick={() => {
                      onUpdateSettings({ ...settings, language: code });
                      setLangDropdownOpen(false);
                    }}
                  >
                    <span>
                      <b>{title}</b>
                      <small>{sub}</small>
                    </span>
                    {selected ? (
                      <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
                        <path
                          d="M4 9.5l3.2 3.2L14 5.8"
                          fill="none"
                          stroke="var(--accent)"
                          strokeWidth="2"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </svg>
                    ) : null}
                  </div>
                );
              })}
            </div>
          ) : null}
        </div>

        <div className="row" style={{ cursor: "default" }}>
          <span className="row-label">
            <span className="row-icon"><IconPalette /></span>
            <span>{dict.theme}</span>
          </span>
          <div className="seg" role="group" aria-label={dict.theme}>
            {(
              [
                ["system", dict.themeSystem],
                ["light", dict.themeLight],
                ["dark", dict.themeDark],
              ] as [ThemePreference, string][]
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                className={settings.theme === val ? "on" : ""}
                onClick={() => onUpdateSettings({ ...settings, theme: val })}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <label className="row">
          <span className="row-label">
            <span className="row-icon"><IconPower /></span>
            <span>{dict.autoStart}</span>
          </span>
          <input
            className="sw"
            type="checkbox"
            checked={settings.auto_start}
            onChange={(e) => onUpdateSettings({ ...settings, auto_start: e.target.checked })}
          />
        </label>

        <div className="sec">{dict.behavior}</div>
        <div className="row" ref={dropdownRef} style={{ cursor: "default", position: "relative" }}>
          <span className="row-label">
            <span className="row-icon"><IconGitCompare /></span>
            <span>{dict.onConflict}</span>
          </span>
          <button
            type="button"
            className="sel"
            role="combobox"
            aria-expanded={dropdownOpen}
            aria-haspopup="listbox"
            aria-label={dict.onConflict}
            onClick={() => setDropdownOpen((o) => !o)}
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              width: 240,
              borderColor: dropdownOpen ? "var(--accent)" : "var(--border)",
              boxShadow: dropdownOpen ? "0 0 0 3px rgba(79,70,229,.15)" : undefined,
              cursor: "pointer",
            }}
          >
            <span>{dict.conflictPolicies[settings.default_conflict_policy].title}</span>
            <svg width="16" height="16" viewBox="0 0 16 16" aria-hidden="true">
              <path
                d={dropdownOpen ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"}
                fill="none"
                stroke={dropdownOpen ? "var(--accent)" : "var(--muted)"}
                strokeWidth="1.8"
                strokeLinecap="round"
                strokeLinejoin="round"
              />
            </svg>
          </button>

          {dropdownOpen ? (
            <div
              role="listbox"
              className="pop-in"
              aria-label={dict.onConflict}
              style={{
                position: "absolute",
                top: 52,
                right: 0,
                width: 320,
                background: "var(--bg)",
                border: "1px solid var(--border)",
                borderRadius: 14,
                padding: 6,
                boxShadow:
                  "0 12px 32px rgba(15,23,42,.14), 0 2px 6px rgba(15,23,42,.06)",
                zIndex: 10,
              }}
            >
              {CONFLICT_ORDER.map((pol) => {
                const selected = settings.default_conflict_policy === pol;
                const copy = dict.conflictPolicies[pol];
                return (
                  <div
                    key={pol}
                    role="option"
                    aria-selected={selected}
                    className={`mi ${selected ? "on" : ""}`}
                    onClick={() => {
                      onUpdateSettings({ ...settings, default_conflict_policy: pol });
                      setDropdownOpen(false);
                    }}
                  >
                    <span>
                      <b>{copy.title}</b>
                      <small>{copy.sub}</small>
                    </span>
                    {selected ? (
                      <svg width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
                        <path
                          d="M4 9.5l3.2 3.2L14 5.8"
                          fill="none"
                          stroke="var(--accent)"
                          strokeWidth="2"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        />
                      </svg>
                    ) : null}
                  </div>
                );
              })}
            </div>
          ) : null}
        </div>

        <label className="row">
          <span className="row-label">
            <span className="row-icon"><IconShieldCheck /></span>
            <span>
              {dict.verifyIntegrity}
              <small>{dict.verifyIntegritySub}</small>
            </span>
          </span>
          <input
            className="sw"
            type="checkbox"
            checked={settings.default_verification === "blake3"}
            onChange={(e) =>
              onUpdateSettings({
                ...settings,
                default_verification: e.target.checked ? "blake3" : "none",
              })
            }
          />
        </label>

        <div className="row" style={{ cursor: "default" }}>
          <span className="row-label">
            <span className="row-icon"><IconGauge /></span>
            <span>{dict.perfMode}</span>
          </span>
          <div className="seg" role="group" aria-label={dict.perfMode}>
            {(
              [
                ["auto", dict.perfAuto],
                ["eco", dict.perfEco],
                ["maximum", dict.perfMax],
              ] as [PerformanceMode, string][]
            ).map(([val, label]) => (
              <button
                key={val}
                type="button"
                className={settings.performance_mode === val ? "on" : ""}
                onClick={() =>
                  onUpdateSettings({ ...settings, performance_mode: val, thread_override: null })
                }
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <div className="row" style={{ cursor: "default", padding: "12px 0" }}>
          <span className="row-label">
            <span className="row-icon"><IconCpu /></span>
            <span>
              {dict.parallelThreads}
              <small>{dict.parallelThreadsSub}</small>
            </span>
          </span>
          <div style={{ width: 230 }}>
            <div className="r" style={{ justifyContent: "flex-end", marginBottom: 4 }}>
              <span className="bd" style={{ margin: 0 }}>
                {settings.thread_override === null ? dict.perfAuto : `${settings.thread_override}`}
              </span>
            </div>
            <input
              className="rg"
              type="range"
              min={1}
              max={64}
              value={sliderThreads}
              aria-label={dict.parallelThreads}
              style={sliderStyle}
              onChange={(e) =>
                onUpdateSettings({ ...settings, thread_override: Number(e.target.value) })
              }
            />
            <div
              className="r m"
              style={{ justifyContent: "space-between", fontSize: 12, marginTop: 2 }}
            >
              <span>{dict.few}</span>
              <span>{dict.many}</span>
            </div>
          </div>
        </div>

        <label className="row">
          <span className="row-label">
            <span className="row-icon"><IconTrash /></span>
            <span>{dict.confirmPermDelete}</span>
          </span>
          <input
            className="sw"
            type="checkbox"
            checked={settings.confirm_permanent_delete}
            onChange={(e) =>
              onUpdateSettings({ ...settings, confirm_permanent_delete: e.target.checked })
            }
          />
        </label>

        <div className="sec">{dict.explorerIntegration}</div>
        <div className="card r" style={{ justifyContent: "space-between", gap: 16 }}>
          <div className="r" style={{ gap: 12 }}>
            <span
              style={{
                width: 10,
                height: 10,
                borderRadius: "50%",
                background: paused ? "#DC2626" : "var(--success-dot)",
                flex: "none",
              }}
            />
            <div>
              <div
                className="t"
                style={{ color: paused ? "var(--danger-text)" : "var(--success-text)" }}
              >
                {paused ? dict.pausedState : dict.active}
              </div>
              <div className="m">{paused ? dict.pausedDesc : dict.activeDesc}</div>
              {status ? (
                <div className="m" style={{ fontSize: 12, marginTop: 2 }}>
                  v{status.version} · PID {status.service_pid} · IoRing:{" "}
                  {status.ioring_supported ? "Supported" : "IOCP"}
                  {status.is_elevated ? ` · ${dict.adminBadge}` : ""}
                </div>
              ) : null}
            </div>
          </div>
          <button
            type="button"
            className="b"
            onClick={() => onToggleIntegration(!paused)}
          >
            {paused ? <IconPlay /> : <IconPause />}
            {paused ? dict.resumeIntegration : dict.pauseIntegration}
          </button>
        </div>

        <div className="r" style={{ gap: 10, marginTop: 16 }}>
          <button type="button" className="b" onClick={exportJson}>
            <IconDownload />
            {dict.exportConfig}
          </button>
          <label className="b r" style={{ justifyContent: "center" }}>
            <IconUpload />
            {dict.importConfig}
            <input
              type="file"
              accept=".json"
              style={{ display: "none" }}
              onChange={(e) => importJson(e.target.files?.[0])}
            />
          </label>
        </div>

        <div className="sec">{dict.about}</div>
        <div className="card r" style={{ justifyContent: "space-between", gap: 16 }}>
          <div>
            <div className="t">{dict.appVersion}</div>
            <div className="m">{dict.appVersionSub}</div>
          </div>
          <span className="bd" data-testid="settings-version" style={{ margin: 0 }}>
            v{appVersion}
          </span>
        </div>
      </main>
    </div>
  );
}
