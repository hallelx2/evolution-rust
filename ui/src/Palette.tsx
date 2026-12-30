import { useState } from "react";
import { NAV, type View } from "./nav";

export function Palette({ onClose, onGo }: { onClose: () => void; onGo: (view: View) => void }) {
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const items = NAV.flatMap((group) => group.items).filter((item) =>
    item.label.toLowerCase().includes(query.toLowerCase()),
  );
  return (
    <div className="fixed inset-0 z-30 flex items-start justify-center bg-black/40 pt-24">
      <button className="absolute inset-0" onClick={onClose} aria-label="Close palette" />
      <div className="card relative z-10 w-full max-w-lg p-3">
        <input
          autoFocus
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setActive(0);
          }}
          onKeyDown={(event) => {
            if (event.key === "ArrowDown") {
              event.preventDefault();
              setActive((value) => Math.min(items.length - 1, value + 1));
            } else if (event.key === "ArrowUp") {
              event.preventDefault();
              setActive((value) => Math.max(0, value - 1));
            } else if (event.key === "Enter" && items[active]) {
              event.preventDefault();
              onGo(items[active].id);
            }
          }}
          className="input w-full border border-[var(--line)] bg-[var(--bg)] px-3 py-2 text-sm"
          placeholder="Jump to view"
        />
        <div className="mt-2">
          {items.map((item, index) => (
            <button
              key={item.id}
              onClick={() => onGo(item.id)}
              className={`block w-full rounded-[8px] px-3 py-2 text-left text-sm ${
                index === active ? "bg-[var(--elevated)]" : "hover:bg-[var(--hover)]"
              }`}
            >
              {item.label}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}
