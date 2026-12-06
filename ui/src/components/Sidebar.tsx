import fileopsIcon from "../assets/fileops-icon.svg";
import { t } from "../i18n";
import type { Language } from "../types/ipc";
import { IconHistory, IconQueue, IconSettings } from "./Icons";

interface Props {
  activeTab: "queue" | "history" | "settings";
  queueCount: number;
  lang: Language;
  onSelectTab: (tab: "queue" | "history" | "settings") => void;
}

export function Sidebar({ activeTab, queueCount, lang, onSelectTab }: Props) {
  const dict = t(lang);
  return (
    <nav className="side" aria-label="Navigasi">
      <div className="r" style={{ gap: 10, padding: "0 14px 20px" }}>
        <img
          src={fileopsIcon}
          alt=""
          width={32}
          height={32}
          style={{ display: "block" }}
        />
        <span className="t">{dict.appTitle}</span>
      </div>
      <button
        type="button"
        className={`nav ${activeTab === "queue" ? "on" : ""}`}
        aria-current={activeTab === "queue" ? "page" : undefined}
        onClick={() => onSelectTab("queue")}
      >
        <span className="nav-label">
          <IconQueue size={17} />
          <span>{dict.navQueue}</span>
        </span>
        {queueCount > 0 ? <em>{queueCount}</em> : null}
      </button>
      <button
        type="button"
        className={`nav ${activeTab === "history" ? "on" : ""}`}
        aria-current={activeTab === "history" ? "page" : undefined}
        onClick={() => onSelectTab("history")}
      >
        <span className="nav-label">
          <IconHistory size={17} />
          <span>{dict.navHistory}</span>
        </span>
      </button>
      <button
        type="button"
        className={`nav ${activeTab === "settings" ? "on" : ""}`}
        aria-current={activeTab === "settings" ? "page" : undefined}
        onClick={() => onSelectTab("settings")}
      >
        <span className="nav-label">
          <IconSettings size={17} />
          <span>{dict.navSettings}</span>
        </span>
      </button>
    </nav>
  );
}
